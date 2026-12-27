//! Exact-auth owner endpoint for bounded HDHomeRun readiness/lineup snapshots.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

use super::peer_transport::exact_auth_from_headers;
use crate::live_tv::{
    LiveTvActivateRequest, LiveTvResourceRequest, LiveTvResumeRequest, LiveTvRetireRequest,
    LiveTvStartRequest, LiveTvStartRequestV2, LiveTvStartStateRequest, LiveTvStopRequest,
    SnapshotRequest, ACTIVATE_PATH, GUIDE_PATH, RESOURCE_PATH, RESUME_PATH, RETIRE_PATH,
    SNAPSHOT_PATH, START_PATH, START_SPLIT_PATH, START_STATE_PATH, START_V2_PATH, STOP_PATH,
};
use crate::state::AppState;

pub(crate) async fn snapshot(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    // This is a process-local atomic read and `/readyz` already exposes the
    // same fact. Put it before signature work so a fenced owner cannot reach
    // configuration, network, or FFmpeg code under any authentication shape.
    if !state.cluster.authority().state().ready {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    authorize(&state, &headers, &body, SNAPSHOT_PATH).await?;
    let request =
        serde_json::from_slice::<SnapshotRequest>(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let config = state
        .live_tv
        .config()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if config.generation != request.generation {
        return Err(StatusCode::CONFLICT);
    }
    let snapshot = state
        .live_tv
        .local_snapshot(&config, request.force, request.probe_graph)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    signed_json_response(&state, &headers, SNAPSHOT_PATH, StatusCode::OK, &snapshot)
}

/// The owner's guide, relayed to an ingress node verbatim.
///
/// Two deliberate differences from `snapshot`. It is **not** gated on the
/// Live TV protocol capability: a mixed fleet mid-rollout must keep playing,
/// and an old owner that 404s this path is rendered as "no guide yet" rather
/// than taking Live TV down across the cluster. And it never fetches — it
/// answers from the owner's cache, so an ingress cannot make the owner talk to
/// a guide host by asking often.
pub(crate) async fn guide(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    if !state.cluster.authority().state().ready {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    authorize(&state, &headers, &body, GUIDE_PATH).await?;
    let request =
        serde_json::from_slice::<SnapshotRequest>(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let config = state
        .live_tv
        .config()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if config.generation != request.generation {
        return Err(StatusCode::CONFLICT);
    }
    // The owner's own full window: the ingress clips it to whatever its caller
    // asked for, so one relayed body serves every window a page can request.
    let window = crate::live_tv::guide::refresh_window(config.guide_hours);
    let guide = state.live_tv.local_guide(&config, window).await;
    signed_json_response(&state, &headers, GUIDE_PATH, StatusCode::OK, &guide)
}

pub(crate) async fn start(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(status) = require_start_authority(&state).await {
        return status.into_response();
    }
    let request = match serde_json::from_slice::<LiveTvStartRequest>(&body) {
        Ok(request) => request,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    if let Err(status) = authorize_voter(
        &state,
        &headers,
        &body,
        START_PATH,
        Some(&request.source_node_id),
    )
    .await
    {
        return status.into_response();
    }
    let Some(_restart_admission) = state.cluster.try_restart_admission().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match state.live_tv.start_local(request).await {
        Ok(response) => {
            signed_json_response(&state, &headers, START_PATH, StatusCode::OK, &response)
                .unwrap_or_else(IntoResponse::into_response)
        }
        Err(error) => signed_wire_error(&state, &headers, START_PATH, error),
    }
}

pub(crate) async fn start_v2(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    start_with_playback(state, headers, body, START_V2_PATH).await
}

pub(crate) async fn start_split(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    start_with_playback(state, headers, body, START_SPLIT_PATH).await
}

async fn start_with_playback(
    state: AppState,
    headers: HeaderMap,
    body: Bytes,
    path: &'static str,
) -> Response {
    if let Err(status) = require_start_authority(&state).await {
        return status.into_response();
    }
    let request = match serde_json::from_slice::<LiveTvStartRequestV2>(&body) {
        Ok(request) => request,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    if request.playback.validate().is_err() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if let Err(status) =
        authorize_voter(&state, &headers, &body, path, Some(&request.source_node_id)).await
    {
        return status.into_response();
    }
    let Some(_restart_admission) = state.cluster.try_restart_admission().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let mut request = LiveTvStartRequest::from(request);
    request.split_ingress = path == START_SPLIT_PATH;
    match state.live_tv.start_local(request).await {
        Ok(response) => signed_json_response(&state, &headers, path, StatusCode::OK, &response)
            .unwrap_or_else(IntoResponse::into_response),
        Err(error) => signed_wire_error(&state, &headers, path, error),
    }
}

pub(crate) async fn activate(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(status) = require_start_authority(&state).await {
        return status.into_response();
    }
    let request = match serde_json::from_slice::<LiveTvActivateRequest>(&body) {
        Ok(request) => request,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let signer = match authorize_voter(&state, &headers, &body, ACTIVATE_PATH, None).await {
        Ok(signer) => signer,
        Err(status) => return status.into_response(),
    };
    let Some(_restart_admission) = state.cluster.try_restart_admission().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match state.live_tv.activate_local(&request, &signer).await {
        Ok(response) => {
            signed_json_response(&state, &headers, ACTIVATE_PATH, StatusCode::OK, &response)
                .unwrap_or_else(IntoResponse::into_response)
        }
        Err(error) => signed_wire_error(&state, &headers, ACTIVATE_PATH, error),
    }
}

pub(crate) async fn resource(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    // Two halves around the hold. The sender's proof needs no quorum, and
    // comes first so that only a peer can wait here. That the peer is still a
    // member is a quorum read, which this node cannot make until it is back.
    let auth = exact_auth_from_headers(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let authentication = state.cluster.authentication();
    let peer = authentication
        .admit_read_request(&auth, "POST", RESOURCE_PATH, &body)
        .await
        .ok()
        .flatten()
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let request = serde_json::from_slice::<LiveTvResourceRequest>(&body)
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    hold_resource(&state, &request).await?;
    require_member(authentication.confirm_read_peer(peer).await)?;
    resource_authorized(&state, &headers, request).await
}

/// A sender that is not a member is refused for good. A membership read that
/// failed says nothing about the sender: held requests make theirs the moment
/// quorum is back, when it can still fail, and a player retries a 503 but not
/// a 401.
pub(super) fn require_member<E>(confirmed: Result<bool, E>) -> Result<(), StatusCode> {
    match confirmed {
        Ok(true) => Ok(()),
        Ok(false) => Err(StatusCode::UNAUTHORIZED),
        Err(_) => Err(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// The owner's own loss of authority is waited out here: the ingress that
/// relayed this request may hold quorum throughout, so its hold says nothing
/// about this node. The ingress allows the exchange longer than one grace.
async fn hold_resource(
    state: &AppState,
    request: &LiveTvResourceRequest,
) -> Result<(), StatusCode> {
    state
        .live_tv
        .hold_session_request(request.capability())
        .await;
    if state.cluster.authority().state().ready {
        Ok(())
    } else {
        Err(StatusCode::SERVICE_UNAVAILABLE)
    }
}

async fn resource_authorized(
    state: &AppState,
    headers: &HeaderMap,
    request: LiveTvResourceRequest,
) -> Result<Response, StatusCode> {
    let content_type = match &request {
        LiveTvResourceRequest::Segment { .. }
        | LiveTvResourceRequest::Fragment { .. }
        | LiveTvResourceRequest::Init { .. }
        | LiveTvResourceRequest::SplitInit { .. }
        | LiveTvResourceRequest::SplitFragment { .. } => None,
        LiveTvResourceRequest::Playlist { .. } | LiveTvResourceRequest::SplitPlaylist { .. } => {
            Some("application/vnd.apple.mpegurl")
        }
        _ => Some("application/json"),
    };
    let restart = content_type
        .is_none()
        .then(super::retain_relay_restart_admission)
        .flatten();
    let response = state
        .live_tv
        .resource_local_with_restart(request, restart)
        .await;
    let response = match response {
        Ok(response) => response,
        Err(error) => return Ok(signed_wire_error(state, headers, RESOURCE_PATH, error)),
    };
    if let Some(content_type) = content_type {
        let status = response.status();
        let bytes = axum::body::to_bytes(
            response.into_body(),
            crate::live_tv::MAX_PLAYLIST_BYTES as usize,
        )
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        signed_bytes_response(
            state,
            headers,
            RESOURCE_PATH,
            status,
            content_type,
            bytes.to_vec(),
        )
    } else {
        Ok(response)
    }
}

pub(crate) async fn stop(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    authorize(&state, &headers, &body, STOP_PATH).await?;
    let request =
        serde_json::from_slice::<LiveTvStopRequest>(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    if request.expected_owner_node_id != state.node_id {
        return Err(StatusCode::CONFLICT);
    }
    if let Err(error) = state.live_tv.stop_local(&request.capability).await {
        return Ok(signed_wire_error(&state, &headers, STOP_PATH, error));
    }
    signed_bytes_response(
        &state,
        &headers,
        STOP_PATH,
        StatusCode::NO_CONTENT,
        "application/json",
        Vec::new(),
    )
}

/// Retire a viewer's public request id on the owner: stop whatever it
/// produced, and fence it so nothing can be produced from it later. Modelled
/// on `stop` — a new path with a new body rather than a field on a signed one,
/// because an older owner must answer 404 here and not 400 to a start.
pub(crate) async fn retire(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    authorize(&state, &headers, &body, RETIRE_PATH).await?;
    let request = serde_json::from_slice::<LiveTvRetireRequest>(&body)
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    if request.expected_owner_node_id != state.node_id {
        return Err(StatusCode::CONFLICT);
    }
    if let Err(error) = state
        .live_tv
        .resource_retire(request.user_id, &request.request_id)
        .await
    {
        return Ok(signed_wire_error(&state, &headers, RETIRE_PATH, error));
    }
    let outcome = state
        .live_tv
        .retire_local(request.user_id, &request.request_id)
        .await;
    signed_json_response(&state, &headers, RETIRE_PATH, StatusCode::OK, &outcome)
}

/// Hand back the session a viewer's request id still owns, if there is one.
pub(crate) async fn resume(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    authorize(&state, &headers, &body, RESUME_PATH).await?;
    let request = serde_json::from_slice::<LiveTvResumeRequest>(&body)
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    if request.expected_owner_node_id != state.node_id {
        return Err(StatusCode::CONFLICT);
    }
    let answer = state
        .live_tv
        .resume_local(request.user_id, &request.request_id)
        .await;
    signed_json_response(&state, &headers, RESUME_PATH, StatusCode::OK, &answer)
}

/// A read: what became of a viewer's start id. Deliberately separate from
/// `resume`, which selects a session, cancels the others and fences an id it
/// has never seen — none of which a status read may do.
pub(crate) async fn start_state(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    authorize(&state, &headers, &body, START_STATE_PATH).await?;
    let request = serde_json::from_slice::<LiveTvStartStateRequest>(&body)
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    if request.expected_owner_node_id != state.node_id {
        return Err(StatusCode::CONFLICT);
    }
    let answer = state
        .live_tv
        .start_state_local(request.user_id, &request.request_id);
    signed_json_response(&state, &headers, START_STATE_PATH, StatusCode::OK, &answer)
}

async fn require_start_authority(state: &AppState) -> Result<(), StatusCode> {
    if !state.cluster.authority().state().ready {
        Err(StatusCode::SERVICE_UNAVAILABLE)
    } else {
        Ok(())
    }
}

fn error_status(error: crate::live_tv::LiveTvError) -> StatusCode {
    use crate::live_tv::LiveTvError;
    match error {
        LiveTvError::InvalidConfig(_)
        | LiveTvError::InvalidResponse(_)
        | LiveTvError::ChannelNotFound(_)
        | LiveTvError::DrmUnsupported(_) => StatusCode::BAD_REQUEST,
        LiveTvError::Conflict(_) | LiveTvError::SourceFormatChanged(_) => StatusCode::CONFLICT,
        LiveTvError::CapabilityExpired(_) => StatusCode::GONE,
        LiveTvError::StartupTimeout(_) => StatusCode::REQUEST_TIMEOUT,
        LiveTvError::Disabled(_)
        | LiveTvError::Capacity(_)
        | LiveTvError::EncoderCapacity(_)
        | LiveTvError::TunerUnavailable(_)
        | LiveTvError::CodecUnsupported(_)
        | LiveTvError::ClientRouteUnsupported(_)
        | LiveTvError::StreamFailed(_)
        | LiveTvError::DeviceUnavailable(_)
        | LiveTvError::SettingsUnavailable(_)
        | LiveTvError::OwnerUnavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

fn signed_wire_error(
    state: &AppState,
    headers: &HeaderMap,
    path: &str,
    error: crate::live_tv::LiveTvError,
) -> Response {
    let status = error_status(error.clone());
    signed_json_response(
        state,
        headers,
        path,
        status,
        &serde_json::json!({
            "code": error.code(),
            "message": error.to_string(),
        }),
    )
    .unwrap_or_else(IntoResponse::into_response)
}

fn signed_json_response<T: serde::Serialize>(
    state: &AppState,
    headers: &HeaderMap,
    path: &str,
    status: StatusCode,
    value: &T,
) -> Result<Response, StatusCode> {
    let body = serde_json::to_vec(value).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    signed_bytes_response(state, headers, path, status, "application/json", body)
}

fn signed_bytes_response(
    state: &AppState,
    headers: &HeaderMap,
    path: &str,
    status: StatusCode,
    content_type: &'static str,
    body: Vec<u8>,
) -> Result<Response, StatusCode> {
    let auth = exact_auth_from_headers(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let payload = super::peer_transport::signed_response_payload(status.as_u16(), &body);
    let signature = state
        .cluster
        .authentication()
        .sign_exact_response(&auth.node_id, &auth.nonce, path, &payload)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(super::peer_transport::RESPONSE_SIGNATURE_HEADER, signature)
        .body(axum::body::Body::from(body))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    body: &[u8],
    path: &str,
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

async fn authorize_voter(
    state: &AppState,
    headers: &HeaderMap,
    body: &[u8],
    path: &str,
    expected_signer: Option<&str>,
) -> Result<String, StatusCode> {
    let auth = exact_auth_from_headers(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    if expected_signer.is_some_and(|expected| expected != auth.node_id) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if state
        .cluster
        .authentication()
        .authorize_voter_request(&auth, "POST", path, body)
        .await
        .unwrap_or(false)
    {
        Ok(auth.node_id)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A fenced owner cannot prove membership, so asking before the hold
    /// refuses the very request the hold is for.
    #[test]
    fn a_relayed_read_proves_membership_only_after_the_hold() {
        let source = include_str!("internal_live_tv.rs");
        let handler = source
            .split_once("pub(crate) async fn resource(")
            .expect("resource handler")
            .1
            .split_once("\n}\n")
            .expect("resource handler end")
            .0;
        let at = |call: &str| {
            handler
                .find(call)
                .unwrap_or_else(|| panic!("{call} is gone"))
        };
        assert!(at(".admit_read_request(") < at("hold_resource("));
        assert!(at("hold_resource(") < at(".confirm_read_peer("));
        assert!(at(".confirm_read_peer(") < at("resource_authorized("));
        assert!(!handler.contains("authorize("));
    }

    /// Quorum can falter again right after the hold. The sender did nothing
    /// wrong, so it gets the answer a player retries.
    #[test]
    fn a_membership_read_that_fails_is_retryable_and_a_non_member_is_not() {
        assert_eq!(require_member(Ok::<_, ()>(true)), Ok(()));
        assert_eq!(
            require_member(Ok::<_, ()>(false)),
            Err(StatusCode::UNAUTHORIZED)
        );
        assert_eq!(
            require_member(Err(())),
            Err(StatusCode::SERVICE_UNAVAILABLE)
        );
    }

    /// An ingress that holds quorum relays to an owner that has lost it: the
    /// owner waits out its own loss, and refuses when it outlasts the grace.
    #[tokio::test]
    async fn a_relayed_live_tv_read_waits_for_the_owners_own_recovery() {
        let (_app, state) = crate::http::tests::test_app_with_state();
        let capability = state.live_tv.publish_session_for_test(b"transport-stream");
        tokio::spawn(
            state
                .live_tv
                .authority()
                .serving_fence_loop(state.cluster.test_fence().subscribe()),
        );
        tokio::time::pause();
        tokio::time::sleep(Duration::from_millis(1)).await;
        let read = || {
            let state = state.clone();
            let request = LiveTvResourceRequest::Segment {
                capability: capability.clone(),
                sequence: 1,
            };
            tokio::spawn(async move {
                hold_resource(&state, &request).await?;
                resource_authorized(&state, &HeaderMap::new(), request).await
            })
        };

        state.cluster.test_fence().validation_set_ready(false).await;
        let held = read();
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!held.is_finished(), "the owner waits while it is fenced");
        state.cluster.test_fence().validation_set_ready(true).await;
        let response = held.await.expect("relayed read").expect("served");
        assert_eq!(response.status(), StatusCode::OK);

        tokio::time::sleep(crate::serving_fence::SERVING_FENCE_SESSION_GRACE).await;
        state.cluster.test_fence().validation_set_ready(false).await;
        assert_eq!(
            read().await.expect("relayed read").err(),
            Some(StatusCode::SERVICE_UNAVAILABLE)
        );
    }
}
