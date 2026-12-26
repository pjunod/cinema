//! Direct play from Plex: a range proxy over the part's own bytes
//! (docs/features/PLEX-SOURCE-CONNECTOR-PLAYBACK.md §5.3, T3b-3a).
//!
//! `{file_base}/direct?session=…` for a Plex session is answered here and
//! never by Cinema's receiver actor, relay or Local. The byte answer is
//! Local's own: `plan_file_range` against the length Plex decided, and
//! `file_range_head`'s status and headers plus `no-store`. HEAD and 416 are
//! answered from the plan without asking Plex. A GET is read from Plex as
//! sequential closed sub-ranges of at most `MAX_PART_RANGE_BYTES`, each
//! opened only after the last one drained, and only while the session
//! still serves and still admits the viewer; Plex must answer each with
//! exactly that range (`PmsClient::part_range`). No Plex header is relayed.
//!
//! Plex's answers never reach the viewer as they are, and each ends the
//! session with a recorded reason its later requests answer (a body already
//! started is cut): Plex's remote-pass 403 (F31) is `422
//! sharing_plex_remote_not_allowed`, final; any other 403, and a 503 (a
//! session Plex decided to transcode, F36), is `422
//! sharing_plex_direct_unavailable`, final and never retried. A client reads
//! that code off a byte request only as a media error, whose recovery is a
//! fresh direct Start: the refusal is remembered on this node by player and
//! part for a lease plus Plex's idle reap, and that Start answers
//! `direct_unavailable`, so the client decides again for a transcode. A 401, 404, redirect or size
//! mismatch ends it and answers 503; a 429 or another 5xx is 503 with
//! `Retry-After` and the session goes on. Nothing moves to HLS.
//!
//! The bytes are a live playback's and nothing else (owner ask A-84BF9C50,
//! "follow Plex's decision"): they are served only under a live leased
//! session, with `no-store` and never a `Content-Disposition`, so a Plex
//! part is never offered as a saved or offline copy.
//!
//! A request another node received is forwarded here over the T3b-2b hop
//! with the viewer address that node computed; this node serves it exactly
//! as if it had arrived directly. Every direct Start is still refused in
//! production until the native clients' re-decide release (owner decision
//! 2), so this route only ever answers for sessions that cannot exist yet.

use std::net::IpAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use plurx_core::domain::MediaSessionRoute;
use plurx_core::sharing_file_locators::FileLocatorReference;
use plurx_core::sharing_plex_sessions::PlexSourceRecipe;
use plurx_plex::playback::{PlexBody, MAX_PART_RANGE_BYTES};
use plurx_plex::PmsError;

use crate::http::error::ApiError;
use crate::http::shared_receiver_playback::forwarding::{relay_plex, PlexForwardOperation};
use crate::http::sharing_direct_wire::DirectByteRequest;
use crate::http::stream::{file_range_head, FileRangePlan};
use crate::state::{clock_ms, AppState};

use super::media::ForwardedTo;
use super::playback::{DirectPart, PlexSession};

/// Response bodies one direct session may have open at once (playback
/// §5.5; provisional, revisited at T6).
pub(crate) const MAX_OPEN_BODIES: u32 = 4;

/// Why an ended direct session answers what it answers: recorded when it
/// ended, and answered instead of a bare 404 (amendment 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirectEnd {
    /// Plex refused the part's bytes to this viewer without a pass (its
    /// remote-pass 403, F7, F31).
    RemoteNotAllowed,
    /// Plex will not serve this part directly any more: any other 403, or a
    /// 503 (F36). The client decides again for a transcode.
    DirectUnavailable,
}

impl DirectEnd {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::RemoteNotAllowed => "plex_remote_not_allowed",
            Self::DirectUnavailable => "plex_direct_unavailable",
        }
    }
}

fn typed(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    let mut response = ApiError::typed(status, code, message).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn delivery_unavailable(status: StatusCode) -> Response {
    typed(
        status,
        "sharing_delivery_unavailable",
        "Shared direct play is unavailable",
    )
}

fn forbidden() -> Response {
    typed(
        StatusCode::FORBIDDEN,
        "sharing_delivery_forbidden",
        "Shared direct play is unavailable",
    )
}

/// 503 with `Retry-After`: the session goes on and the viewer asks again.
fn retry_later() -> Response {
    let mut response = delivery_unavailable(StatusCode::SERVICE_UNAVAILABLE);
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

/// What an ended direct session answers: its recorded reason, else 404.
pub(crate) fn ended(reason: Option<DirectEnd>) -> Response {
    let error = match reason {
        Some(DirectEnd::RemoteNotAllowed) => super::playback::remote_not_allowed(),
        Some(DirectEnd::DirectUnavailable) => super::playback::direct_unavailable(),
        None => return delivery_unavailable(StatusCode::NOT_FOUND),
    };
    let mut response = error.into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Whether a session's recipe plays exactly the file a locator names: its
/// reference, lifecycle generation, file and revision.
fn binds(recipe: &PlexSourceRecipe, reference: &FileLocatorReference) -> bool {
    recipe.reference == reference.item
        && recipe.lifecycle_generation == reference.lifecycle_generation
        && recipe.file_id == reference.file_id
        && recipe.file_revision == reference.revision
}

/// A stored Plex route's recipe binds the locator: an edge refuses another
/// file's locator before any hop.
pub(crate) fn route_binds(route: &MediaSessionRoute, reference: &FileLocatorReference) -> bool {
    serde_json::from_str::<PlexSourceRecipe>(&route.recipe_json)
        .is_ok_and(|recipe| binds(&recipe, reference))
}

/// The viewer address of a public byte request, computed once by the node
/// that received it; `None` when forwarding headers come from a peer that
/// is not a trusted proxy.
pub(crate) fn public_viewer(
    state: &AppState,
    parts: &axum::http::request::Parts,
) -> Option<IpAddr> {
    let peer = parts
        .extensions
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|info| info.0);
    super::address::request_viewer(&parts.headers, peer, &state.trusted_proxies).ok()
}

fn unverified() -> Response {
    super::playback::viewer_address_unverified().into_response()
}

/// A public byte request for a Plex session this node owns.
pub(crate) async fn serve_public(
    state: &AppState,
    session: Arc<PlexSession>,
    parts: &axum::http::request::Parts,
    reference: &FileLocatorReference,
    demand: DirectByteRequest,
) -> Response {
    match public_viewer(state, parts) {
        Some(viewer) => serve(state, session, viewer, reference, demand).await,
        None => unverified(),
    }
}

/// A public byte request for a Plex route this node holds no session for.
/// A live route another node owns is forwarded to it with the viewer
/// address computed here; an ended one answers its recorded reason, asked
/// of the node that owned it when that is another node, else 404.
pub(crate) async fn elsewhere(
    state: &AppState,
    route: &MediaSessionRoute,
    parts: &axum::http::request::Parts,
    reference: &FileLocatorReference,
    demand: DirectByteRequest,
) -> Response {
    if !route_binds(route, reference) {
        return forbidden();
    }
    let Some(viewer) = public_viewer(state, parts) else {
        return unverified();
    };
    let session = uuid::Uuid::parse_str(&route.session_id).ok();
    let live = route.state == "active" && route.lease_expires_at_ms > clock_ms();
    if !live || route.owner_node_id == state.node_id {
        if let Some(reason) = session.and_then(|id| state.sharing.plex_sessions.recorded_end(id)) {
            return ended(Some(reason));
        }
        if route.owner_node_id == state.node_id {
            // Owned here, but no session: ended, or not served by anyone.
            return if live { retry_later() } else { ended(None) };
        }
    }
    let operation = PlexForwardOperation::Direct {
        demand,
        reference:
            crate::http::shared_receiver_playback::forwarding::PlexDirectReference::from_reference(
                reference,
            ),
    };
    match relay_plex(state, route, viewer, operation).await {
        Ok(response) => response,
        // An ended route whose owner cannot be asked has no reason here.
        Err(_) if !live => ended(None),
        Err(_) => retry_later(),
    }
}

/// A byte request another node forwarded for a session this node owns, or
/// owned: an ended session answers its recorded reason. `None` refuses the
/// hop (another incarnation or owner epoch).
pub(crate) async fn serve_forwarded(
    state: &AppState,
    to: ForwardedTo,
    viewer: IpAddr,
    reference: &FileLocatorReference,
    demand: DirectByteRequest,
) -> Option<Response> {
    let Some(session) = state.sharing.plex_sessions.get(to.session_id) else {
        return Some(ended(
            state.sharing.plex_sessions.recorded_end(to.session_id),
        ));
    };
    if session.incarnation != to.incarnation || session.owner_epoch != to.owner_epoch {
        tracing::warn!(target: "plurx::sharing", incarnation = %session.incarnation,
            reason = "plex_forward_owner_mismatch", "refusing a forwarded Plex direct request");
        return None;
    }
    Some(serve(state, session, viewer, reference, demand).await)
}

/// Serve one byte request for a direct session this node owns, local or
/// forwarded alike (amendment 1). `viewer` is the address the receiving
/// node computed.
async fn serve(
    state: &AppState,
    session: Arc<PlexSession>,
    viewer: IpAddr,
    reference: &FileLocatorReference,
    demand: DirectByteRequest,
) -> Response {
    if !binds(&session.intent().recipe, reference) {
        return forbidden();
    }
    if !session.viewer.still_admits(viewer) {
        tracing::warn!(target: "plurx::sharing", incarnation = %session.incarnation,
            reason = "plex_viewer_left_admitted_subnet", "ending a Plex session");
        session.request_end("revoked");
    }
    let Some(served) = session.served() else {
        return retry_later();
    };
    let Some(part) = served.direct().cloned() else {
        // A transcode's session has no direct bytes.
        return delivery_unavailable(StatusCode::NOT_FOUND);
    };
    if !session.serving(clock_ms()) {
        return ended(session.recorded_end());
    }
    session.touch();
    let Ok(plan) = demand.plan(part.length) else {
        return typed(
            StatusCode::BAD_REQUEST,
            "sharing_invalid_request",
            "Shared direct play is unavailable",
        );
    };
    let (status, head) = file_range_head(plan, part.length, part.mime);
    let (start, end) = match plan {
        FileRangePlan::Partial { start, end } => (start, end),
        FileRangePlan::Full => (0, part.length - 1),
        FileRangePlan::Unsatisfiable => return head_only(status, head),
    };
    if demand.method() == Method::HEAD {
        return head_only(status, head);
    }
    let Some(open) = session.try_open_body(MAX_OPEN_BODIES) else {
        return typed(
            StatusCode::TOO_MANY_REQUESTS,
            "sharing_delivery_capacity",
            "Shared direct play is unavailable",
        );
    };
    // The first sub-range is read before the answer is sent: its failure is
    // the answer.
    let first_end = sub_range_end(start, end);
    let body = match read(&session, &part, start, first_end).await {
        Ok(body) => body,
        Err(error) => return failure(state, &session, &error),
    };
    let reader = Chunks {
        state: state.clone(),
        session: Arc::clone(&session),
        part,
        viewer,
        body: Some(body),
        next: first_end + 1,
        end,
        _open: open,
    };
    let stream = futures_util::stream::unfold(reader, |mut reader| async move {
        match reader.next().await {
            Ok(Some(chunk)) => Some((Ok::<_, std::io::Error>(chunk), reader)),
            Ok(None) => None,
            Err(error) => {
                reader.body = None;
                reader.next = reader.end + 1;
                Some((Err(error), reader))
            }
        }
    })
    .boxed();
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = status;
    write_head(&mut response, head);
    response
}

/// The planned answer with no body (HEAD, 416).
fn head_only(status: StatusCode, head: Vec<(header::HeaderName, String)>) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    write_head(&mut response, head);
    response
}

fn write_head(response: &mut Response, head: Vec<(header::HeaderName, String)>) {
    let headers = response.headers_mut();
    for (name, value) in head {
        if let Ok(value) = HeaderValue::from_str(&value) {
            headers.insert(name, value);
        }
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

/// The last byte of the sub-range that starts at `start`.
fn sub_range_end(start: u64, end: u64) -> u64 {
    end.min(start.saturating_add(MAX_PART_RANGE_BYTES - 1))
}

async fn read(
    session: &PlexSession,
    part: &DirectPart,
    start: u64,
    end: u64,
) -> Result<PlexBody, PmsError> {
    session
        .client
        .part_range(
            &session.token,
            &session.wire,
            &part.part_key,
            start,
            end,
            part.length,
        )
        .await
}

/// How a failed part read ends, before any byte was sent.
fn failure(state: &AppState, session: &PlexSession, error: &PmsError) -> Response {
    match settle_failure(state, session, error) {
        Outcome::Recorded(reason) => ended(Some(reason)),
        Outcome::Ended => delivery_unavailable(StatusCode::SERVICE_UNAVAILABLE),
        Outcome::Retry => retry_later(),
    }
}

enum Outcome {
    Recorded(DirectEnd),
    Ended,
    Retry,
}

/// What a failed part read does to the session: Plex's remote-pass 403
/// ends it as `remote_not_allowed`; any other 403 or a 503 (F36) ends it as
/// `direct_unavailable`, final (each recorded); a 401 (which also forgets
/// a viewer's rejected token), a 404, a redirect or a size mismatch ends
/// it; a 429 or another 5xx leaves it playing. Never retried; tokens never
/// reach the log.
fn settle_failure(state: &AppState, session: &PlexSession, error: &PmsError) -> Outcome {
    tracing::warn!(target: "plurx::sharing", incarnation = %session.incarnation, %error,
        "Plex part read failed");
    match error {
        PmsError::Forbidden => {
            session.end_direct(DirectEnd::RemoteNotAllowed);
            Outcome::Recorded(DirectEnd::RemoteNotAllowed)
        }
        PmsError::Status(403 | 503) => {
            // Remembered by player and part: the client's Start recovery
            // answers `direct_unavailable` and decides again for a
            // transcode, never the same refused direct ask again.
            session.refuse_direct_part(state);
            session.end_direct(DirectEnd::DirectUnavailable);
            Outcome::Recorded(DirectEnd::DirectUnavailable)
        }
        PmsError::Unauthorized => {
            session.access_refused(state, error);
            Outcome::Ended
        }
        PmsError::NotFound | PmsError::Protocol(_) => {
            session.request_end("revoked");
            Outcome::Ended
        }
        // A redirect, a whole-file 200 or a 416 for a range inside the
        // decided length: the part is not what Plex decided.
        PmsError::Status(status) if *status != 429 && *status < 500 => {
            session.request_end("revoked");
            Outcome::Ended
        }
        _ => Outcome::Retry,
    }
}

/// A GET's body: the open sub-range, then each next one, read only after
/// the last drained and while the session serves and admits the viewer.
struct Chunks {
    state: AppState,
    session: Arc<PlexSession>,
    part: DirectPart,
    viewer: IpAddr,
    body: Option<PlexBody>,
    /// The first byte not yet asked for.
    next: u64,
    end: u64,
    /// Keeps the session from idling while the body is open.
    _open: super::playback::OpenBody,
}

impl Chunks {
    async fn next(&mut self) -> Result<Option<bytes::Bytes>, std::io::Error> {
        loop {
            if let Some(body) = self.body.as_mut() {
                match body.next_chunk().await {
                    Ok(Some(chunk)) => {
                        // An ended session stops its body at the next
                        // chunk, not only at the next sub-range.
                        if !self.session.serving(clock_ms()) {
                            return Err(std::io::Error::other("the Plex session ended"));
                        }
                        self.session.moved_bytes(chunk.len());
                        return Ok(Some(chunk));
                    }
                    Ok(None) => self.body = None,
                    Err(error) => return Err(self.cut(&error)),
                }
            }
            if self.next > self.end {
                return Ok(None);
            }
            // Revocation is bounded by one renew interval (amendment 1);
            // the viewer's address is re-checked per sub-range.
            if !self.session.viewer.still_admits(self.viewer) {
                self.session.request_end("revoked");
            }
            if !self.session.serving(clock_ms()) {
                return Err(std::io::Error::other("the Plex session ended"));
            }
            let end = sub_range_end(self.next, self.end);
            match read(&self.session, &self.part, self.next, end).await {
                Ok(body) => {
                    self.body = Some(body);
                    self.next = end + 1;
                }
                Err(error) => return Err(self.cut(&error)),
            }
        }
    }

    /// A read failed mid-body: the body is cut, and the session ends or
    /// goes on as before any byte was sent.
    fn cut(&self, error: &PmsError) -> std::io::Error {
        let _ = settle_failure(&self.state, &self.session, error);
        std::io::Error::other("the Plex part read failed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_end_answers_its_own_final_code() {
        for (reason, code) in [
            (
                DirectEnd::RemoteNotAllowed,
                "sharing_plex_remote_not_allowed",
            ),
            (
                DirectEnd::DirectUnavailable,
                "sharing_plex_direct_unavailable",
            ),
        ] {
            let response = ended(Some(reason));
            assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(
                response
                    .extensions()
                    .get::<crate::http::error::ApiErrorCode>()
                    .map(|c| c.code()),
                Some(code)
            );
            assert!(response
                .headers()
                .get(header::CONTENT_DISPOSITION)
                .is_none());
        }
        assert_eq!(ended(None).status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn sub_ranges_are_bounded_and_cover_the_range() {
        let max = MAX_PART_RANGE_BYTES;
        assert_eq!(sub_range_end(0, 10), 10);
        assert_eq!(sub_range_end(0, max), max - 1);
        assert_eq!(sub_range_end(max, 3 * max), 2 * max - 1);
        assert_eq!(sub_range_end(u64::MAX - 1, u64::MAX), u64::MAX);
    }
}
