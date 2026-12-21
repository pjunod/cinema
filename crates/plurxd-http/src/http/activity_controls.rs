//! Activity controls (activity redesign): stop any row the Activity page
//! lists on whichever node runs it, change a node's intake, and stop the
//! pre-transcode pass or skip the title it is on.
//!
//! Every control names the node it acts on. A control for this node runs
//! here; one for another node is forwarded, signed, to that node, which runs
//! the same local code. Nothing here decides on another node's behalf: in
//! particular a node enters and leaves maintenance itself, as
//! `maintenance must be prepared by the process being fenced` requires.

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Json;
use plurx_core::cluster::membership_types::InternalPeerAuth;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::error::ApiError;
use super::extract::AdminUser;
use super::peer_transport::{deadline_after, PeerAuthMode, PeerTransportError};
use crate::cluster::Purpose;
use crate::state::AppState;

/// One signed path for every stop and skip a peer forwards here.
pub(crate) const CONTROL_PATH: &str = "/_internal/v1/activity-control";
/// The forwarded intake change: the named node enters or leaves maintenance.
pub(crate) const INTAKE_PATH: &str = "/_internal/v1/activity-intake";

const MAX_CONTROL_BODY: usize = 1_024;
/// A forwarded answer is a status, a sentence and at most a membership
/// roster (intake); the roster is the largest by far.
const MAX_ANSWER_BYTES: usize = 256 * 1024;
/// A receiver's Source End may take up to 40 s to settle; leave room.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(45);
/// Entering maintenance settles admissions and commits a replicated lease.
const INTAKE_TIMEOUT: Duration = Duration::from_secs(120);

/// Which registry an Activity row's stop handle belongs to.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum StreamKind {
    /// An HLS or VOD session, by capability or one-way `session_log_id`.
    Session,
    /// A direct play (`direct-…`) or progressive remux (`remux-…`).
    Direct,
    /// A live-TV viewer, by its row's one-way `stop_id` (`live-…`).
    Live,
    /// Shared-library processed work (`source-s-…`, `receiver-s-…`).
    Shared,
}

/// What a forwarded control asks the named node to do to itself.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum Control {
    StopStream {
        kind: StreamKind,
        id: String,
    },
    StopProcess {
        pid: u32,
    },
    ReleaseRetained {
        nonce: String,
    },
    StopOffline {
        id: String,
    },
    SkipProducer,
    StopProducer,
    /// Read a disk again now: lifts the node's back-off after a starved read.
    RetryDisk {
        disk: String,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ControlRequest {
    node_id: String,
    control: Control,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct IntakeRequest {
    node_id: String,
    accepting: bool,
}

/// The named node's answer, carried in a signed 200 so a refusal's own
/// status, code and sentence reach the admin unchanged.
#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct ControlAnswer {
    status: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body: Option<Value>,
}

/// Where a control runs. `None`, an empty id and this node's own id all mean
/// here: an unclustered page sends no node id at all.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Route {
    Local,
    Remote(String),
}

pub(crate) fn route(local_node_id: &str, requested: Option<&str>) -> Route {
    match requested.map(str::trim).filter(|node| !node.is_empty()) {
        None => Route::Local,
        Some(node) if node == local_node_id => Route::Local,
        Some(node) => Route::Remote(node.to_owned()),
    }
}

// ---- public routes ---------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StreamStopBody {
    #[serde(default)]
    node_id: Option<String>,
    kind: StreamKind,
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProcessStopBody {
    #[serde(default)]
    node_id: Option<String>,
    pid: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RetainedReleaseBody {
    #[serde(default)]
    node_id: Option<String>,
    nonce: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OfflineStopBody {
    #[serde(default)]
    node_id: Option<String>,
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DiskRetryBody {
    #[serde(default)]
    node_id: Option<String>,
    disk: String,
}

/// POST /api/v1/activity/disks/retry (admin): the named node reads the disk
/// again now instead of waiting out its back-off after a starved read.
pub(crate) async fn retry_disk(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(body): Json<DiskRetryBody>,
) -> Result<Json<Value>, ApiError> {
    if body.disk.is_empty() || body.disk.len() > 512 {
        return Err(ApiError::BadRequest("disk".into()));
    }
    run(
        &state,
        body.node_id.as_deref(),
        Control::RetryDisk { disk: body.disk },
    )
    .await
    .map(Json)
}

/// The optional body of the producer controls (skip, stop).
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProducerBody {
    #[serde(default)]
    node_id: Option<String>,
}

impl ProducerBody {
    /// An empty or blank body names this node.
    fn parse(body: &[u8]) -> Result<Self, ApiError> {
        if body.iter().all(u8::is_ascii_whitespace) {
            return Ok(Self::default());
        }
        serde_json::from_slice(body).map_err(|error| {
            ApiError::typed(
                StatusCode::BAD_REQUEST,
                "bad_request",
                format!("The request body is not valid: {error}."),
            )
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IntakeBody {
    accepting: bool,
}

/// POST /api/v1/activity/streams/stop (admin).
pub(crate) async fn stop_stream(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(body): Json<StreamStopBody>,
) -> Result<Json<Value>, ApiError> {
    run(
        &state,
        body.node_id.as_deref(),
        Control::StopStream {
            kind: body.kind,
            id: body.id,
        },
    )
    .await
    .map(Json)
}

/// POST /api/v1/activity/processes/stop (admin).
pub(crate) async fn stop_process(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(body): Json<ProcessStopBody>,
) -> Result<Json<Value>, ApiError> {
    run(
        &state,
        body.node_id.as_deref(),
        Control::StopProcess { pid: body.pid },
    )
    .await
    .map(Json)
}

/// POST /api/v1/activity/retained/release (admin).
pub(crate) async fn release_retained(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(body): Json<RetainedReleaseBody>,
) -> Result<Json<Value>, ApiError> {
    run(
        &state,
        body.node_id.as_deref(),
        Control::ReleaseRetained { nonce: body.nonce },
    )
    .await
    .map(Json)
}

/// POST /api/v1/activity/offline/stop (admin).
pub(crate) async fn stop_offline(
    _admin: AdminUser,
    State(state): State<AppState>,
    Json(body): Json<OfflineStopBody>,
) -> Result<Json<Value>, ApiError> {
    run(
        &state,
        body.node_id.as_deref(),
        Control::StopOffline { id: body.id },
    )
    .await
    .map(Json)
}

/// POST /api/v1/activity/producer/skip (admin). The body is optional; an
/// empty one skips this node's title.
pub(crate) async fn skip_producer(
    _admin: AdminUser,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let body = ProducerBody::parse(&body)?;
    run(&state, body.node_id.as_deref(), Control::SkipProducer)
        .await
        .map(Json)
}

/// POST /api/v1/activity/producer/stop (admin). `DELETE /activity/producer`
/// on the named node: its pre-transcode pass stops after the current title.
/// The body is optional; an empty one stops this node's pass.
pub(crate) async fn stop_producer(
    _admin: AdminUser,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let body = ProducerBody::parse(&body)?;
    run(&state, body.node_id.as_deref(), Control::StopProducer)
        .await
        .map(Json)
}

/// POST /api/v1/cluster/nodes/{node_id}/intake (admin): `accepting: false`
/// puts the node into maintenance, `true` brings it back. The named node does
/// it itself; this ingress only carries the request there.
pub(crate) async fn set_intake(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    Json(body): Json<IntakeBody>,
) -> Result<Json<Value>, ApiError> {
    // Maintenance hands this node's work to the others; a standalone server
    // has none, and its maintenance fence lives in a replicated store it
    // does not have. Pause all is its way to stop taking work.
    if !super::system::replicated_cluster(&state) {
        return Err(ApiError::Typed {
            status: axum::http::StatusCode::CONFLICT,
            code: "intake_needs_cluster",
            message: "A standalone server has no other node to take its work; use Pause all."
                .into(),
        });
    }
    match route(&state.node_id, Some(&node_id)) {
        Route::Local => intake_here(state, body.accepting).await.map(Json),
        Route::Remote(node_id) => {
            let request = serde_json::to_vec(&IntakeRequest {
                node_id: node_id.clone(),
                accepting: body.accepting,
            })
            .map_err(|error| ApiError::Internal(error.to_string()))?;
            forward(&state, &node_id, INTAKE_PATH, request, INTAKE_TIMEOUT)
                .await
                .map(Json)
        }
    }
}

async fn intake_here(state: AppState, accepting: bool) -> Result<Value, ApiError> {
    let node_id = state.node_id.clone();
    let status = if accepting {
        super::cluster::exit_maintenance_here(state, node_id).await
    } else {
        super::cluster::enter_maintenance_here(state, node_id).await
    }
    .map_err(plain)?;
    serde_json::to_value(status.0).map_err(|error| ApiError::Internal(error.to_string()))
}

async fn run(state: &AppState, node_id: Option<&str>, control: Control) -> Result<Value, ApiError> {
    match route(&state.node_id, node_id) {
        Route::Local => run_here(state, control).await,
        Route::Remote(node_id) => {
            let request = serde_json::to_vec(&ControlRequest {
                node_id: node_id.clone(),
                control,
            })
            .map_err(|error| ApiError::Internal(error.to_string()))?;
            forward(state, &node_id, CONTROL_PATH, request, CONTROL_TIMEOUT).await
        }
    }
}

/// Run one control against this node's own registries.
async fn run_here(state: &AppState, control: Control) -> Result<Value, ApiError> {
    let result = match control {
        Control::StopStream { kind, id } => stop_stream_here(state, kind, &id).await,
        Control::StopProcess { pid } => super::system::stop_process_here(pid),
        Control::ReleaseRetained { nonce } => super::system::release_retained_here(state, &nonce),
        Control::StopOffline { id } => super::system::stop_offline_here(state, &id).await,
        Control::SkipProducer => {
            if state.jobs.skip_producing_title().await {
                Ok(serde_json::json!({
                    "ok": true,
                    "note": "skipped: this title is abandoned and the pass moves on to the next"
                }))
            } else {
                Err(ApiError::NotFound("pre-transcode title"))
            }
        }
        Control::StopProducer => super::system::stop_producer_here(state),
        Control::RetryDisk { disk } => {
            if crate::hdr10plus_generation::release_disk(&disk) {
                Ok(
                    serde_json::json!({ "ok": true, "note": "the disk is read again on the next tick" }),
                )
            } else {
                Err(ApiError::NotFound("disk wait"))
            }
        }
    };
    result.map_err(plain)
}

async fn stop_stream_here(state: &AppState, kind: StreamKind, id: &str) -> Result<Value, ApiError> {
    let stopped = serde_json::json!({ "ok": true });
    match kind {
        StreamKind::Session => super::system::stop_hls_session_here(state.clone(), id).await,
        StreamKind::Direct => {
            let found = if crate::delivery::valid_stop_id(crate::delivery::DIRECT_STOP_PREFIX, id) {
                state.direct_plays.stop(id)
            } else if crate::delivery::valid_stop_id(crate::progressive::REMUX_STOP_PREFIX, id) {
                state.streams.stop(id)
            } else {
                return Err(bad_stop_id());
            };
            found.then_some(stopped).ok_or(ApiError::NotFound("stream"))
        }
        StreamKind::Live => {
            if !crate::delivery::valid_stop_id(crate::live_tv::LIVE_STOP_PREFIX, id) {
                return Err(bad_stop_id());
            }
            match state.live_tv.stop_by_activity_id(id).await {
                Ok(true) => Ok(stopped),
                Ok(false) => Err(ApiError::NotFound("live TV session")),
                Err(error) => Err(ApiError::ServiceUnavailable(format!(
                    "The live TV session did not stop cleanly: {error}"
                ))),
            }
        }
        StreamKind::Shared => {
            if id.starts_with("receiver-s-") {
                match state
                    .sharing
                    .receiver_starts
                    .stop_processed_activity(std::sync::Arc::new(state.clone()), id)
                    .await
                {
                    Ok(true) => Ok(stopped),
                    Ok(false) => Err(ApiError::NotFound("receiver processed session")),
                    Err(()) => Err(ApiError::ServiceUnavailable(
                        "The receiver's Source End is still settling; try again shortly."
                            .to_owned(),
                    )),
                }
            } else if id.starts_with("source-s-") {
                match state.transcode.stop_source_processed_session(id).await {
                    Ok(true) => Ok(stopped),
                    Ok(false) => Err(ApiError::NotFound("Source processed session")),
                    Err(_) => Err(ApiError::ServiceUnavailable(
                        "Source processed work is still settling; try again shortly.".to_owned(),
                    )),
                }
            } else {
                Err(bad_stop_id())
            }
        }
    }
}

fn bad_stop_id() -> ApiError {
    ApiError::typed(
        StatusCode::BAD_REQUEST,
        "bad_request",
        "That stop id does not belong to this kind of stream.",
    )
}

fn node_not_found() -> ApiError {
    ApiError::typed(
        StatusCode::NOT_FOUND,
        "node_not_found",
        "That node is not a member of this cluster.",
    )
}

fn node_unavailable(message: &str) -> ApiError {
    ApiError::typed(StatusCode::SERVICE_UNAVAILABLE, "node_unavailable", message)
}

/// Every error these routes return is `{code, message}` with a sentence an
/// admin can act on, whichever handler it came from.
fn plain(error: ApiError) -> ApiError {
    if error.code().is_some() {
        return error;
    }
    let status = error.http_status();
    let message = match &error {
        ApiError::NotFound(what) => {
            format!("The {what} is no longer running there; the page will catch up.")
        }
        _ => error.refusal_text(),
    };
    ApiError::typed(status, code_for_status(status), message)
}

fn code_for_status(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST => "bad_request",
        StatusCode::NOT_FOUND => "not_found",
        StatusCode::CONFLICT => "conflict",
        StatusCode::GONE => "gone",
        StatusCode::SERVICE_UNAVAILABLE => "unavailable",
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "refused",
        _ => "internal",
    }
}

/// The remote node's typed code, kept when it is one an admin page reacts
/// to; otherwise the status class.
fn known_code(code: &str, status: StatusCode) -> &'static str {
    const KNOWN: &[&str] = &[
        "bad_request",
        "not_found",
        "conflict",
        "gone",
        "unavailable",
        "refused",
        "node_not_found",
        "node_unavailable",
        "playback_stopped",
        "maintenance_node_mismatch",
        "maintenance_preflight_unsafe",
        "maintenance_preparation_expired",
        "maintenance_resume_unsafe",
        "node_maintenance",
    ];
    KNOWN
        .iter()
        .find(|known| **known == code)
        .copied()
        .unwrap_or_else(|| code_for_status(status))
}

fn answer(result: Result<Value, ApiError>) -> ControlAnswer {
    match result {
        Ok(body) => ControlAnswer {
            status: 200,
            code: None,
            message: None,
            body: Some(body),
        },
        Err(error) => {
            let error = plain(error);
            ControlAnswer {
                status: error.http_status().as_u16(),
                code: error.code().map(str::to_owned),
                message: Some(error.refusal_text()),
                body: None,
            }
        }
    }
}

fn from_answer(answer: ControlAnswer) -> Result<Value, ApiError> {
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::BAD_GATEWAY);
    if status.is_success() {
        return Ok(answer
            .body
            .unwrap_or_else(|| serde_json::json!({ "ok": true })));
    }
    let code = known_code(answer.code.as_deref().unwrap_or_default(), status);
    Err(ApiError::typed(
        status,
        code,
        answer
            .message
            .unwrap_or_else(|| "That node refused the request.".to_owned()),
    ))
}

/// Carry one control to the committed member `node_id` and return its own
/// answer. Membership supplies the address; the signed body binds the node.
async fn forward(
    state: &AppState,
    node_id: &str,
    path: &str,
    body: Vec<u8>,
    timeout: Duration,
) -> Result<Value, ApiError> {
    if !state.cluster.role().is_clustered() {
        return Err(node_not_found());
    }
    let peers = state
        .cluster
        .peers(Purpose::Operations)
        .await
        .map_err(|_| node_unavailable("The cluster roster could not be read; try again."))?;
    if !peers.all().iter().any(|peer| peer.node_id == node_id) {
        return Err(node_not_found());
    }
    let Some((node_id, base)) = peers.find(node_id) else {
        return Err(node_unavailable(
            "That node is not reachable right now, so nothing was changed.",
        ));
    };
    let response = state
        .cluster
        .calls()
        .request(
            &node_id,
            &base,
            reqwest::Method::POST,
            path,
            body,
            deadline_after(timeout),
            MAX_ANSWER_BYTES,
            PeerAuthMode::ExactRequestAndMemberResponse,
        )
        .await
        .map_err(|error| {
            node_unavailable(match error {
                PeerTransportError::TimedOut => {
                    "That node did not answer in time; check Activity before trying again."
                }
                PeerTransportError::UnauthenticatedStatus(404) => {
                    "That node runs an older plurx that cannot take this control yet."
                }
                _ => "That node could not be reached, so nothing was changed.",
            })
        })?;
    if !response.status.is_success() {
        return Err(node_unavailable("That node refused the forwarded request."));
    }
    let answer: ControlAnswer = serde_json::from_slice(&response.body)
        .map_err(|_| node_unavailable("That node sent an answer this node cannot read."))?;
    from_answer(answer)
}

// ---- the peer side ---------------------------------------------------------

/// POST /_internal/v1/activity-control — a member forwards an admin's
/// control for this node. Signed both ways, like the Source stop beside it.
pub(crate) async fn control(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let auth = authorize(&state, &headers, CONTROL_PATH, &body).await?;
    let request: ControlRequest =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    if request.node_id != state.node_id {
        return Err(StatusCode::BAD_REQUEST);
    }
    let answer = answer(run_here(&state, request.control).await);
    respond(&state, &auth, CONTROL_PATH, &answer)
}

/// POST /_internal/v1/activity-intake — this node enters or leaves
/// maintenance itself, on an admin's behalf.
pub(crate) async fn intake(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, StatusCode> {
    let auth = authorize(&state, &headers, INTAKE_PATH, &body).await?;
    let request: IntakeRequest =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    if request.node_id != state.node_id {
        return Err(StatusCode::BAD_REQUEST);
    }
    let answer = answer(intake_here(state.clone(), request.accepting).await);
    respond(&state, &auth, INTAKE_PATH, &answer)
}

async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    path: &str,
    body: &[u8],
) -> Result<InternalPeerAuth, StatusCode> {
    if body.len() > MAX_CONTROL_BODY {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let auth =
        super::peer_transport::exact_auth_from_headers(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    if !state
        .cluster
        .authentication()
        .authorize_exact_request(&auth, "POST", path, body)
        .await
        .unwrap_or(false)
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(auth)
}

fn respond(
    state: &AppState,
    auth: &InternalPeerAuth,
    path: &str,
    answer: &ControlAnswer,
) -> Result<Response, StatusCode> {
    let mut body = serde_json::to_vec(answer).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if body.len() > MAX_ANSWER_BYTES {
        // A roster too large to carry still reports the outcome.
        body = serde_json::to_vec(&ControlAnswer {
            status: answer.status,
            code: answer.code.clone(),
            message: answer.message.clone(),
            body: None,
        })
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    }
    super::internal_activity::signed_activity_response(state, auth, path, StatusCode::OK, body)
}

#[cfg(test)]
mod tests;
