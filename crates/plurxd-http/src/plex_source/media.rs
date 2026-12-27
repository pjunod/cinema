//! The Plex media layer (docs/features/PLEX-SOURCE-CONNECTOR-PLAYBACK.md §4
//! "HLS", "Status", "Control", "Routing").
//!
//! `/api/v1/hls/{session}/...` for a Plex session is answered here, before
//! Cinema's receiver actor and never by the Local HLS handlers: the session
//! in the path is the viewer's bearer capability, Plex never sees it.
//!
//! A session this node owns serves its cached master and index, the
//! segments its index lists (streamed from Plex, nothing else is asked for),
//! the Shared status envelope and the control exchange. Every request first
//! checks the viewer is still where the session admitted it, and that the
//! session's last renewal still holds its authority.
//!
//! The control exchange also carries make-before-break successors (§5.2) on
//! Cinema's wire: a qualifying ask stages a successor Plex Start, the answer
//! offers it as `prepare` once it publishes, and the client's acknowledgement
//! commits or withdraws it. Acknowledgement answers are replayed exactly,
//! also after the predecessor settled.
//!
//! A live Plex route another node owns is forwarded to that owner over the
//! authenticated cluster hop (T3b-2b), carrying the viewer address this node
//! computed; the owner serves it here, through `serve`, exactly as if it had
//! arrived directly. An ended route answers as an ended session, with no hop.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use plurx_core::domain::MediaSessionRoute;
use plurx_core::sharing_resources::SharingHlsResourceKind;
use plurx_plex::PmsError;

use crate::http::error::ApiError;
use crate::http::hls::control_error;
use crate::http::shared_receiver_playback::forwarding::{relay_plex, PlexForwardOperation};
use crate::http::shared_receiver_playback::successor::{AckPlan, AckReplay};
use crate::playback_control::{
    self as pc, ControlAction, ControlRelayRequest, ControlRequestV1, ControlResponseV1,
    PlaybackDemand,
};
use crate::sharing_client::SharedVodStatus;
use crate::state::{clock_ms, AppState};

use super::playback::PlexSession;

/// Whether a stored route is a Plex playback.
pub(crate) fn is_plex_route(route: &MediaSessionRoute) -> bool {
    serde_json::from_str::<serde_json::Value>(&route.recipe_json)
        .ok()
        .is_some_and(|recipe| recipe.get("kind").and_then(|k| k.as_str()) == Some("plex_source"))
}

fn plain(status: StatusCode) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")]).into_response()
}

fn retry_later() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::RETRY_AFTER, "1"),
        ],
    )
        .into_response()
}

fn is_delete(suffix: &str, request: &Request) -> bool {
    suffix.is_empty() && request.method() == Method::DELETE && request.uri().query().is_none()
}

fn is_control(suffix: &str, request: &Request) -> bool {
    suffix == "control" && request.method() == Method::POST && request.uri().query().is_none()
}

/// What an ended Plex session answers, as Cinema answers an ended one.
fn ended(
    suffix: &str,
    request: &Request,
    generation: Option<String>,
    epoch: Option<u64>,
) -> Response {
    if is_delete(suffix, request) {
        return plain(StatusCode::NO_CONTENT);
    }
    if is_control(suffix, request) {
        return control_error(
            StatusCode::GONE,
            "session_ended",
            "the shared media session ended",
            generation,
            epoch,
            None,
            None,
        );
    }
    plain(StatusCode::NOT_FOUND)
}

/// The owner could not be asked: 503 with `Retry-After`, or
/// `control_unavailable` for control. The sweep settles a lapsed owner's
/// session.
fn unavailable(route: &MediaSessionRoute, control: bool) -> Response {
    if control {
        return control_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "control_unavailable",
            "the shared media owner could not revalidate control authority",
            Some(route.incarnation_id.clone()),
            u64::try_from(route.owner_epoch).ok(),
            Some(500),
            None,
        );
    }
    retry_later()
}

/// The viewer address of a public request, computed once by the node that
/// received it; `None` when forwarding headers arrive from a peer that is
/// not a trusted proxy, refused as Start refuses them.
fn public_viewer(state: &AppState, request: &Request) -> Option<IpAddr> {
    let peer = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|info| info.0);
    super::address::request_viewer(request.headers(), peer, &state.trusted_proxies).ok()
}

/// The refusal of a public request whose viewer address is unverified.
fn unverified(suffix: &str, request: &Request) -> Response {
    if is_control(suffix, request) {
        return control_error(
            StatusCode::BAD_REQUEST,
            "invalid_control",
            "the request carries forwarding headers from an untrusted peer",
            None,
            None,
            None,
            None,
        );
    }
    ApiError::typed(
        StatusCode::CONFLICT,
        "sharing_plex_viewer_address_unverified",
        "This server cannot confirm where the viewer is",
    )
    .into_response()
}

/// The login a public request presented as its bearer, hashed as the store
/// keeps it. The session id in the path is the capability; a login is what
/// a successor proves its authority with (playback §5.2 "Start").
fn presented_login(request: &Request) -> Option<String> {
    let value = request
        .headers()
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let token = value.strip_prefix("Bearer ")?.trim();
    (!token.is_empty()).then(|| plurx_core::auth::hash_token(token))
}

/// A public request for a Plex session this node owns.
pub(crate) async fn serve_public(
    state: &AppState,
    session: Arc<PlexSession>,
    suffix: &str,
    request: Request,
) -> Response {
    match public_viewer(state, &request) {
        Some(viewer) => {
            let login = presented_login(&request);
            serve(state, session, suffix, viewer, login, request).await
        }
        None => unverified(suffix, &request),
    }
}

/// A public request for a Plex route this node holds no session for. A live
/// route another node owns is forwarded to that exact owner and epoch; an
/// ended one answers as ended. It never reaches Local HLS.
pub(crate) async fn elsewhere(
    state: &AppState,
    route: &MediaSessionRoute,
    suffix: &str,
    mut request: Request,
) -> Response {
    let Some(viewer) = public_viewer(state, &request) else {
        return unverified(suffix, &request);
    };
    let epoch = u64::try_from(route.owner_epoch).ok();
    // A commit retires the session it was sent to: its lost answer still
    // replays from what this node retained when the session left.
    if is_control(suffix, &request) {
        if let Some(session) = uuid::Uuid::parse_str(&route.session_id)
            .ok()
            .filter(|session| state.sharing.plex_sessions.has_settled_replies(*session))
        {
            let (parts, body) = request.into_parts();
            let Ok(bytes) = axum::body::to_bytes(body, pc::MAX_REQUEST_BYTES).await else {
                return invalid_control();
            };
            if let Some(replay) = serde_json::from_slice::<ControlRequestV1>(&bytes)
                .ok()
                .and_then(|exchange| {
                    state
                        .sharing
                        .plex_sessions
                        .settled_replay(session, &exchange)
                        .map(|replay| replay_response(replay, &exchange))
                })
            {
                return replay;
            }
            request = Request::from_parts(parts, Body::from(bytes));
        }
    }
    if route.state != "active" || route.lease_expires_at_ms <= clock_ms() {
        return ended(suffix, &request, Some(route.incarnation_id.clone()), epoch);
    }
    let control = is_control(suffix, &request);
    // This node owns the route but holds no session for it: nothing here
    // can serve it, and it never forwards to itself.
    if route.owner_node_id == state.node_id {
        return unavailable(route, control);
    }
    let operation = match forwarded_operation(suffix, request).await {
        Ok(operation) => operation,
        Err(answer) => return answer,
    };
    match relay_plex(state, route, viewer, operation).await {
        Ok(response) => response,
        Err(_) => unavailable(route, control),
    }
}

/// The operation a public request names, refused here as the owner would
/// refuse it when it names nothing the owner serves.
async fn forwarded_operation(
    suffix: &str,
    request: Request,
) -> Result<PlexForwardOperation, Response> {
    if is_delete(suffix, &request) {
        return Ok(PlexForwardOperation::End);
    }
    if is_control(suffix, &request) {
        let invalid = || {
            control_error(
                StatusCode::BAD_REQUEST,
                "invalid_control",
                "the control body is not a bounded v1 request",
                None,
                None,
                None,
                None,
            )
        };
        let bytes = axum::body::to_bytes(request.into_body(), 64 * 1024)
            .await
            .map_err(|_| invalid())?;
        let canonical_body = String::from_utf8(bytes.to_vec()).map_err(|_| invalid())?;
        if serde_json::from_str::<ControlRequestV1>(&canonical_body).is_err() {
            return Err(invalid());
        }
        return Ok(PlexForwardOperation::Control { canonical_body });
    }
    if request.method() != Method::GET {
        return Err(plain(StatusCode::METHOD_NOT_ALLOWED));
    }
    if suffix == "status" && request.uri().query().is_none() {
        return Ok(PlexForwardOperation::Status);
    }
    // The viewer's login token stays on this node: the mapping drops it.
    crate::http::shared_receiver_playback::receiver_hls_resource(suffix, request.uri().query())
        .map(|resource| PlexForwardOperation::Resource {
            relative: resource.as_str().to_owned(),
        })
        .ok_or_else(|| plain(StatusCode::NOT_FOUND))
}

/// Which session an authenticated hop names: the exact incarnation and
/// owner epoch the forwarding node read from the route.
pub(crate) struct ForwardedTo {
    pub(crate) session_id: uuid::Uuid,
    pub(crate) incarnation: uuid::Uuid,
    pub(crate) owner_epoch: i64,
}

/// A request another node forwarded for a session this node owns. `None`
/// when this node holds no such session, or holds it under another
/// incarnation or owner epoch: the hop is refused.
pub(crate) async fn serve_forwarded(
    state: &AppState,
    to: ForwardedTo,
    viewer: IpAddr,
    suffix: &str,
    request: Request,
) -> Option<Response> {
    let session = state.sharing.plex_sessions.get(to.session_id)?;
    if session.incarnation != to.incarnation || session.owner_epoch != to.owner_epoch {
        tracing::warn!(target: "plurx::sharing", incarnation = %session.incarnation,
            reason = "plex_forward_owner_mismatch", "refusing a forwarded Plex request");
        return None;
    }
    // The hop carries no client header, so no login: a successor staged by a
    // forwarded exchange proves the predecessor's own login afresh.
    Some(serve(state, session, suffix, viewer, None, request).await)
}

/// Serve one request for a Plex session this node owns. `viewer` is the
/// address the receiving node computed: this node's own for a direct
/// request, the edge's for a forwarded one. `login` is the login a direct
/// request presented.
async fn serve(
    state: &AppState,
    session: Arc<PlexSession>,
    suffix: &str,
    viewer: IpAddr,
    login: Option<String>,
    mut request: Request,
) -> Response {
    let generation = Some(session.incarnation.to_string());
    let epoch = u64::try_from(session.owner_epoch).ok();
    if !session.viewer.still_admits(viewer) {
        tracing::warn!(target: "plurx::sharing", incarnation = %session.incarnation,
            reason = "plex_viewer_left_admitted_subnet", "ending a Plex session");
        session.request_end("revoked");
    }
    // A lost acknowledgement answer replays exactly, even after the commit
    // it carried began ending this session; it writes and sends nothing.
    let mut control_body = None;
    if is_control(suffix, &request) {
        let Ok(bytes) =
            axum::body::to_bytes(std::mem::take(request.body_mut()), pc::MAX_REQUEST_BYTES).await
        else {
            return invalid_control();
        };
        if let Some(replay) = serde_json::from_slice::<ControlRequestV1>(&bytes)
            .ok()
            .and_then(|exchange| {
                session
                    .acknowledgement_replay(&exchange)
                    .map(|replay| replay_response(replay, &exchange))
            })
        {
            return replay;
        }
        control_body = Some(bytes);
    }
    if is_delete(suffix, &request) {
        session.request_end("deleted");
        return if session.retired(Duration::from_secs(4)).await {
            plain(StatusCode::NO_CONTENT)
        } else {
            retry_later()
        };
    }
    // A direct play is ended here like any session, but it has no
    // playlist, segment, status or control (Cinema's rule).
    if session.is_direct() {
        return ApiError::typed(
            StatusCode::UNPROCESSABLE_ENTITY,
            "sharing_resource_unsupported",
            "This shared playback is direct play",
        )
        .into_response();
    }
    let Some(served) = session.hls() else {
        return retry_later();
    };
    if !session.serving(clock_ms()) {
        return ended(suffix, &request, generation, epoch);
    }
    // Every request the session serves, local or forwarded, starts its
    // idle clock again (an uncommitted successor's excepted).
    session.touch();
    if let Some(bytes) = control_body {
        return control(state, &session, &bytes, login).await;
    }
    if request.method() != Method::GET {
        return plain(StatusCode::METHOD_NOT_ALLOWED);
    }
    if suffix == "status" && request.uri().query().is_none() {
        return status(&session);
    }
    let Some(resource) =
        crate::http::shared_receiver_playback::receiver_hls_resource(suffix, request.uri().query())
    else {
        return plain(StatusCode::NOT_FOUND);
    };
    let playlist = |body: &str| {
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/vnd.apple.mpegurl"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body.to_owned(),
        )
            .into_response()
    };
    match resource.kind() {
        SharingHlsResourceKind::Master => playlist(&served.master),
        SharingHlsResourceKind::Index => playlist(served.index.body()),
        SharingHlsResourceKind::MediaSegment => match served.index.segment(&resource) {
            Some(number) => segment(state, session, number).await,
            None => plain(StatusCode::NOT_FOUND),
        },
        _ => plain(StatusCode::NOT_FOUND),
    }
}

/// One segment the index lists, streamed from Plex as it arrives.
async fn segment(state: &AppState, session: Arc<PlexSession>, number: u32) -> Response {
    let body = match session
        .client
        .segment(&session.token, &session.wire, number)
        .await
    {
        Ok(body) => body,
        Err(PmsError::NotFound) => return plain(StatusCode::NOT_FOUND),
        // The account lost access (T4b): the session ends, and this and
        // every later resource answers as an ended route, never 401/403.
        Err(error) if session.access_refused(state, &error) => return plain(StatusCode::NOT_FOUND),
        Err(error) => {
            tracing::warn!(target: "plurx::sharing", incarnation = %session.incarnation,
                segment = number, %error, "Plex segment failed");
            return retry_later();
        }
    };
    let length = body.header("content-length").map(str::to_owned);
    // The session is not idle while this body is open: the guard travels
    // with the stream and closes when it ends or the viewer goes away.
    let open = session.open_body();
    let stream = futures_util::stream::unfold(Some((body, open)), move |body| {
        let session = Arc::clone(&session);
        async move {
            let (mut body, open) = body?;
            match body.next_chunk().await {
                Ok(Some(chunk)) => {
                    let bytes = i64::try_from(chunk.len()).unwrap_or(i64::MAX);
                    session.served_segment(number, bytes);
                    Some((Ok::<_, std::io::Error>(chunk), Some((body, open))))
                }
                Ok(None) => None,
                Err(error) => Some((Err(std::io::Error::other(error.to_string())), None)),
            }
        }
    })
    .boxed();
    let mut response = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "video/mp2t"),
            (header::CACHE_CONTROL, "private, max-age=600"),
        ],
        Body::from_stream(stream),
    )
        .into_response();
    if let Some(length) = length.and_then(|l| l.parse().ok()) {
        response
            .headers_mut()
            .insert(header::CONTENT_LENGTH, length);
    }
    response
}

/// The Shared status envelope, bound to this session's tuple and Start
/// reference. Plex serves a finished VOD index: it reports vod, final and
/// ready, with progress from the segments served.
fn status(session: &PlexSession) -> Response {
    let (Some(served), Some(hls)) = (session.served(), session.hls()) else {
        return retry_later();
    };
    let now = clock_ms();
    // The viewer's own position; how far it fetched stays the estimate.
    let reported = session
        .plex_position(Instant::now())
        .map(|(_, position)| position);
    let position = session.fetched_ms();
    let segments = u64::from(hls.index.segments());
    let status = SharedVodStatus {
        active_encode_milli_realtime: None,
        active_encode_age_ms: None,
        active_encode_active_ms: None,
        active_encode_segments: None,
        active_encode_candidate_id: None,
        target_height: hls.height,
        encoder: "plex".into(),
        tone_map_peak_nits: None,
        tone_map_peak_source: None,
        playlist_shape: "vod".into(),
        producer_state: "vod".into(),
        producer_hold: None,
        producer_decision: None,
        control_demand: None,
        reported_position_ms: reported,
        client_runway_ms: None,
        render_state: None,
        server_ready_state: "ready".into(),
        server_ready_anchor_ms: Some(0),
        server_ready_end_ms: Some(served.duration_ms),
        server_ready_seconds: None,
        server_next_ready_start_ms: None,
        server_next_ready_end_ms: None,
        published_end_ms: Some(served.duration_ms),
        ready_ahead_end_ms: Some(served.duration_ms),
        fetched_end_ms: position,
        fetched_segment: None,
        ahead_seconds: None,
        materialized_segments: segments,
        planned_segments: segments,
        materialized_bytes: 0,
        planned_bytes: 0,
        working_set_bytes: 0,
        working_set_budget_bytes: 0,
        completed_cache_bytes: 0,
        admitted: true,
        delivered_bytes: session.delivered_bytes(),
        delivered_bps: None,
        delivered_idle_ms: 0,
        http_wait_count: 0,
        http_wait_oldest_ms: None,
        http_wait_segment: None,
        status_generated_unix_ms: now,
        suspended: false,
        final_: true,
    };
    let Some(epoch) = u64::try_from(session.owner_epoch)
        .ok()
        .filter(|_| status.is_valid())
    else {
        return retry_later();
    };
    let recipe = &session.intent().recipe;
    let body = crate::http::shared_receiver_playback::shared_status_envelope(
        &recipe.reference,
        &recipe.file_id,
        &recipe.file_revision,
        recipe.lifecycle_generation,
        session.session_id,
        session.incarnation,
        epoch,
        &status,
    );
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        axum::Json(body),
    )
        .into_response()
}

/// The body of a control request is not a bounded v1 request.
fn invalid_control() -> Response {
    control_error(
        StatusCode::BAD_REQUEST,
        "invalid_control",
        "the control body is not a bounded v1 request",
        None,
        None,
        None,
        None,
    )
}

/// An earlier acknowledgement answer, or the refusal of a changed one.
fn replay_response(replay: AckReplay, exchange: &ControlRequestV1) -> Response {
    match replay {
        AckReplay::Exact(body) => (
            StatusCode::OK,
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::CONTENT_TYPE, "application/json"),
            ],
            body,
        )
            .into_response(),
        AckReplay::Changed => control_error(
            StatusCode::CONFLICT,
            "stale_control",
            "the generation, client instance, or sequence fence is stale",
            Some(exchange.generation.clone()),
            Some(exchange.control_epoch),
            None,
            None,
        ),
    }
}

/// Whether the operator allows prepared handoffs: the switch Cinema's
/// prepared successor honours, on by default.
async fn prepared_handoff_enabled(state: &AppState) -> bool {
    match state
        .store
        .get_setting(plurx_core::store::keys::PREPARED_QUALITY_HANDOFF)
        .await
    {
        Ok(value) => plurx_core::store::stored_switch(value.as_deref(), true),
        Err(_) => false,
    }
}

/// The control exchange: validated as Cinema validates it, answered with
/// `action: none` and Plex's own preparation answer (playback §5.2). A
/// client that can hold a prepared successor is staged and offered one for
/// a changed ask; any other selection change is declined
/// (`preparation: none`) and the client starts afresh. An acknowledgement
/// commits or withdraws the offered successor. `demand: end` ends the
/// session.
async fn control(
    state: &AppState,
    session: &Arc<PlexSession>,
    bytes: &[u8],
    login: Option<String>,
) -> Response {
    let generation = session.incarnation.to_string();
    let Some(epoch) = u64::try_from(session.owner_epoch).ok() else {
        return retry_later();
    };
    let refuse = |status, code, message, field| {
        control_error(
            status,
            code,
            message,
            Some(generation.clone()),
            Some(epoch),
            None,
            field,
        )
    };
    let Ok(exchange) = serde_json::from_slice::<ControlRequestV1>(bytes) else {
        return invalid_control();
    };
    let (Some(served), Some(hls)) = (session.served(), session.hls()) else {
        return retry_later();
    };
    if let Err(field) = exchange.validate(Some(served.duration_ms), 30_000) {
        return refuse(
            StatusCode::BAD_REQUEST,
            "invalid_control",
            "a control field is outside the bounded v1 contract",
            Some(field),
        );
    }
    if exchange.generation != generation {
        return refuse(
            StatusCode::CONFLICT,
            "stale_control",
            "the control generation is no longer current",
            None,
        );
    }
    if exchange.control_epoch != epoch {
        return refuse(
            StatusCode::CONFLICT,
            "owner_changed",
            "the media session owner epoch changed",
            None,
        );
    }
    // An acknowledgement settles this session's own successor slot.
    let plan = match exchange.acknowledgement.as_ref() {
        None => None,
        Some(_) => match session.plan_acknowledgement(&exchange, Instant::now()) {
            Ok(plan) => Some(plan),
            Err(()) => {
                return refuse(
                    StatusCode::CONFLICT,
                    "stale_control",
                    "the acknowledgement names no current prepared successor",
                    None,
                )
            }
        },
    };
    if !session.fence(&exchange.client_instance_id, exchange.sequence) {
        return refuse(
            StatusCode::CONFLICT,
            "stale_control",
            "the generation, client instance, or sequence fence is stale",
            None,
        );
    }
    // An accepted exchange says where the viewer is: the timeline, the
    // status and End's stopped timeline report it (playback §6 "T4a").
    session.report_position(
        exchange.seek_target_ms.unwrap_or(exchange.position_ms),
        Some(exchange.playback_rate == 0.0 || exchange.demand == PlaybackDemand::Hold),
        Instant::now(),
    );
    let terminal = exchange.demand == PlaybackDemand::End;
    if terminal {
        session.request_end("deleted");
    }
    let now = clock_ms();
    // The control lease is the idle deadline, as Cinema's VOD control
    // answers it: this exchange touched the session, so it is a full
    // timeout away.
    let lease_expires = if terminal {
        now
    } else {
        session
            .idle_deadline_ms(now)
            .clamp(now, now + i64::from(pc::VOD_LEASE_TIMEOUT_MS))
    };
    let position = session.fetched_ms();
    let anchor = exchange.seek_target_ms.unwrap_or(exchange.position_ms);
    let runway = if exchange.buffered_from_ms.unwrap_or(exchange.position_ms) > anchor {
        0
    } else {
        exchange.buffered_through_ms.saturating_sub(anchor).max(0)
    };
    let mut response = ControlResponseV1 {
        protocol: pc::PROTOCOL_V1.to_owned(),
        generation: generation.clone(),
        control_epoch: epoch,
        accepted_sequence: exchange.sequence,
        server_time_unix_ms: now,
        lease: pc::PlaybackLeaseView {
            state: if terminal { "ended" } else { "active" }.to_owned(),
            renew_after_ms: pc::NEXT_EXCHANGE_MS,
            expires_at_unix_ms: lease_expires,
        },
        delivery: pc::DeliveryView {
            presentation: "vod".to_owned(),
            producer_state: "vod".to_owned(),
            produced_through_ms: Some(served.duration_ms),
            fetched_through_ms: position,
            delivered_bps: None,
            delivered_idle_ms: None,
            recent_producer_speed: None,
            client_runway_ms: runway,
            admitted: Some(true),
            hold_reason: None,
            producer_decision: None,
            // A native track asked for here is never delivered as one:
            // the client is told to stop waiting for it.
            subtitle_readiness: pc::subtitle_readiness_value(
                &exchange.selection.subtitle,
                Some(pc::SubtitleTrackCache::Unavailable),
            ),
            subtitle_revision: None,
            preparation: Some("none".to_owned()),
            owner_node_hash: pc::node_hash(&state.node_id),
            owner_epoch: epoch,
        },
        effective_selection: hls.effective.clone(),
        action: ControlAction::None,
    };
    // A commit is applied only once its answer is valid and serialized: its
    // answer is `none` (the committed slot offers nothing further).
    let mut commit = None;
    match plan {
        Some(AckPlan::Commit(action_id)) => commit = Some(action_id),
        Some(AckPlan::Abort(action_id)) => {
            session.abort_successor(&action_id);
        }
        Some(AckPlan::Report) => {}
        None if !terminal => {
            if let Some(digest) =
                session.observe_ask(&exchange, prepared_handoff_enabled(state).await)
            {
                session.stage_successor(state, &exchange, login, digest, Instant::now());
            }
        }
        None => {}
    }
    if !terminal && commit.is_none() {
        session.compose_preparation(&mut response, &exchange, Instant::now());
    }
    let acknowledgement = exchange.acknowledgement.is_some();
    let valid = response.is_valid_for(&ControlRelayRequest {
        session_id: session.session_id.to_string(),
        generation: generation.clone(),
        expected_owner_node_id: state.node_id.clone(),
        expected_owner_epoch: session.owner_epoch,
        deadline_unix_ms: 0,
        control: exchange.clone(),
    });
    if !valid {
        return control_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "control_unavailable",
            "the shared media owner could not revalidate control authority",
            Some(generation),
            Some(epoch),
            Some(500),
            None,
        );
    }
    let Ok(body) = serde_json::to_vec(&response) else {
        return retry_later();
    };
    if let Some(action_id) = &commit {
        if !session.commit_successor(action_id) {
            return refuse(
                StatusCode::CONFLICT,
                "stale_control",
                "the acknowledgement lost its prepared successor",
                None,
            );
        }
    }
    if acknowledgement {
        // The kept bytes are served again later, when the time left would no
        // longer be true, so they go without it. A client that sees no value
        // never lengthens the deadline it already holds.
        response.action = response.action.without_advisory_deadline();
        if let Ok(kept) = serde_json::to_vec(&response) {
            session.retain_acknowledgement_reply(&exchange, &kept);
        }
    }
    // The commit answer is retained first: the predecessor then ends as
    // superseded, and a lost answer still replays.
    if commit.is_some() {
        session.request_end("superseded");
    }
    (
        StatusCode::OK,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_TYPE, "application/json"),
        ],
        body,
    )
        .into_response()
}
