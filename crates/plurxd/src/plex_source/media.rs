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
//! session's last renewal still holds its authority. A Plex route this node
//! does not own is never served: another owner answers 503 until cluster
//! forwarding exists (T3b-2b), and an ended one answers as an ended session.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use plurx_core::domain::MediaSessionRoute;
use plurx_core::sharing_resources::SharingHlsResourceKind;
use plurx_plex::PmsError;

use crate::http::hls::control_error;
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

/// A Plex route this node has no session for. It never reaches Local HLS.
pub(crate) fn not_here(route: &MediaSessionRoute, suffix: &str, request: &Request) -> Response {
    let epoch = u64::try_from(route.owner_epoch).ok();
    if route.state != "active" || route.lease_expires_at_ms <= clock_ms() {
        return ended(suffix, request, Some(route.incarnation_id.clone()), epoch);
    }
    if is_control(suffix, request) {
        return control_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "control_unavailable",
            "the shared media owner could not revalidate control authority",
            Some(route.incarnation_id.clone()),
            epoch,
            Some(500),
            None,
        );
    }
    retry_later()
}

/// Serve one request for a Plex session this node owns.
pub(crate) async fn serve(
    state: &AppState,
    session: Arc<PlexSession>,
    suffix: &str,
    request: Request,
) -> Response {
    let generation = Some(session.incarnation.to_string());
    let epoch = u64::try_from(session.owner_epoch).ok();
    let peer = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|info| info.0);
    let viewer = crate::http::client_ip(request.headers(), peer, &state.trusted_proxies);
    if !session.viewer.still_admits(viewer) {
        tracing::warn!(target: "plurx::sharing", incarnation = %session.incarnation,
            reason = "plex_viewer_left_admitted_subnet", "ending a Plex session");
        session.request_end("revoked");
    }
    if is_delete(suffix, &request) {
        session.request_end("deleted");
        return if session.retired(Duration::from_secs(4)).await {
            plain(StatusCode::NO_CONTENT)
        } else {
            retry_later()
        };
    }
    let Some(served) = session.served() else {
        return retry_later();
    };
    if !session.serving(clock_ms()) {
        return ended(suffix, &request, generation, epoch);
    }
    if is_control(suffix, &request) {
        return control(state, &session, request).await;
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
            Some(number) => segment(session, number).await,
            None => plain(StatusCode::NOT_FOUND),
        },
        _ => plain(StatusCode::NOT_FOUND),
    }
}

/// One segment the index lists, streamed from Plex as it arrives.
async fn segment(session: Arc<PlexSession>, number: u32) -> Response {
    let body = match session
        .client
        .segment(&session.token, &session.wire, number)
        .await
    {
        Ok(body) => body,
        Err(PmsError::NotFound) => return plain(StatusCode::NOT_FOUND),
        Err(error) => {
            tracing::warn!(target: "plurx::sharing", incarnation = %session.incarnation,
                segment = number, %error, "Plex segment failed");
            return retry_later();
        }
    };
    let length = body.header("content-length").map(str::to_owned);
    let stream = futures_util::stream::unfold(Some(body), move |body| {
        let session = Arc::clone(&session);
        async move {
            let mut body = body?;
            match body.next_chunk().await {
                Ok(Some(chunk)) => {
                    let bytes = i64::try_from(chunk.len()).unwrap_or(i64::MAX);
                    session.served_segment(number, bytes);
                    Some((Ok::<_, std::io::Error>(chunk), Some(body)))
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
    let Some(served) = session.served() else {
        return retry_later();
    };
    let now = clock_ms();
    let position = session.position_ms();
    let segments = u64::from(served.index.segments());
    let status = SharedVodStatus {
        active_encode_milli_realtime: None,
        active_encode_age_ms: None,
        active_encode_active_ms: None,
        active_encode_segments: None,
        active_encode_candidate_id: None,
        target_height: served.height,
        encoder: "plex".into(),
        tone_map_peak_nits: None,
        tone_map_peak_source: None,
        playlist_shape: "vod".into(),
        producer_state: "vod".into(),
        producer_hold: None,
        producer_decision: None,
        control_demand: None,
        reported_position_ms: Some(position),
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

/// The control exchange: validated as Cinema validates it, answered with
/// `action: none`. Plex never prepares a successor, so every exchange
/// declines one (`preparation: none`) and a selection change makes the
/// client start afresh. `demand: end` ends the session.
async fn control(state: &AppState, session: &PlexSession, request: Request) -> Response {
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
    let Ok(bytes) = axum::body::to_bytes(request.into_body(), pc::MAX_REQUEST_BYTES).await else {
        return control_error(
            StatusCode::BAD_REQUEST,
            "invalid_control",
            "the control body is not a bounded v1 request",
            None,
            None,
            None,
            None,
        );
    };
    let Ok(exchange) = serde_json::from_slice::<ControlRequestV1>(&bytes) else {
        return control_error(
            StatusCode::BAD_REQUEST,
            "invalid_control",
            "the control body is not a bounded v1 request",
            None,
            None,
            None,
            None,
        );
    };
    let Some(served) = session.served() else {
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
    if exchange.acknowledgement.is_some()
        || !session.fence(&exchange.client_instance_id, exchange.sequence)
    {
        return refuse(
            StatusCode::CONFLICT,
            "stale_control",
            "the generation, client instance, or sequence fence is stale",
            None,
        );
    }
    let terminal = exchange.demand == PlaybackDemand::End;
    if terminal {
        session.request_end("deleted");
    }
    let now = clock_ms();
    let lease_expires = if terminal {
        now
    } else {
        session
            .lease_expires_at_ms()
            .clamp(now, now + i64::from(pc::VOD_LEASE_TIMEOUT_MS))
    };
    let position = session.position_ms();
    let anchor = exchange.seek_target_ms.unwrap_or(exchange.position_ms);
    let runway = if exchange.buffered_from_ms.unwrap_or(exchange.position_ms) > anchor {
        0
    } else {
        exchange.buffered_through_ms.saturating_sub(anchor).max(0)
    };
    let response = ControlResponseV1 {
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
        effective_selection: served.effective.clone(),
        action: ControlAction::None,
    };
    let valid = response.is_valid_for(&ControlRelayRequest {
        session_id: session.session_id.to_string(),
        generation: generation.clone(),
        expected_owner_node_id: state.node_id.clone(),
        expected_owner_epoch: session.owner_epoch,
        deadline_unix_ms: 0,
        control: exchange,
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
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        axum::Json(response),
    )
        .into_response()
}
