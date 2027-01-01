use super::*;

/// GET /api/v1/hls/:session/:segment — capability auth (see module docs).
pub async fn segment(
    State(state): State<AppState>,
    AxPath((session, seg)): AxPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    // Only the public prepared-video handler may encode a relayed playlist.
    if seg.starts_with(crate::media_sessions::PREPARED_VIDEO_RELAY_PREFIX) {
        return Err(ApiError::NotFound("segment"));
    }
    let request_deadline = segment_request_deadline();
    if let Some(response) = relay_if_remote(
        &state,
        &session,
        RelayResource::Segment {
            segment: seg.clone(),
        },
        RelayHeaders::from_http(&headers),
        request_deadline,
    )
    .await?
    {
        return Ok(slow_delivery::mark(response, &session, &seg));
    }
    segment_local_before(
        &state,
        &session,
        &seg,
        &RelayHeaders::from_http(&headers),
        request_deadline,
    )
    .await
    .map(|response| slow_delivery::mark(response, &session, &seg))
}

/// Independently versioned family metadata; legacy start/control JSON is unchanged.
pub async fn continuous_family(
    State(state): State<AppState>,
    AxPath(session): AxPath<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (_, deadline) = playlist_request_deadlines(&state);
    if let Some(response) = relay_if_remote(
        &state,
        &session,
        RelayResource::ContinuousFamily,
        RelayHeaders::from_http(&headers),
        deadline,
    )
    .await?
    {
        return Ok(response);
    }
    continuous_family_local_before(&state, &session, deadline).await
}

pub(super) async fn continuous_family_local_before(
    state: &AppState,
    session: &str,
    deadline: Instant,
) -> Result<Response, ApiError> {
    let (media_deadline, _) = playlist_request_deadlines_before(state, deadline);
    let answer = tokio::time::timeout_at(
        tokio::time::Instant::from_std(media_deadline),
        state
            .transcode
            .vod_continuous_family_description_before(session, media_deadline),
    )
    .await
    .map_err(|_| response_publication_timeout())?;
    let Some(answer) = answer else {
        return Err(
            match vod_resurrected_before(state, session, media_deadline).await {
                VodResurrection::Absent => ApiError::NotFound("session"),
                VodResurrection::Ended => media_session_ended(),
                VodResurrection::OwnerLost(resume) => media_owner_lost(resume),
                VodResurrection::Unavailable | VodResurrection::Resurrected => {
                    vod_resurrection_unavailable()
                }
            },
        );
    };
    let publication_deadline = response_publication_deadline_before(deadline);
    let (bytes, owner) = admitted_vod_publication(
        state,
        session,
        answer,
        "continuous-family",
        Some("quality-family"),
        publication_deadline,
    )
    .await?;
    let Some(bytes) = bytes else {
        authorize_attempt_status(
            state,
            session,
            &owner,
            "continuous-family",
            Some("quality-family"),
            publication_deadline,
        )
        .await?;
        return Err(ApiError::NotFound("continuous family"));
    };
    let response = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(bytes))
        .map_err(|_| ApiError::NotFound("continuous family"))?;
    complete_buffered_response_before(
        state,
        session,
        &owner,
        crate::transcode::MediaResponsePublication::attempt_media(
            "continuous-family",
            Some("quality-family"),
        ),
        true,
        response,
        publication_deadline,
    )
    .await
}

pub async fn child_playlist(
    State(state): State<AppState>,
    AxPath((session, role, rendition)): AxPath<(String, String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !crate::vodserve::ChildMediaRequest::valid_identity(&role, &rendition) {
        return Err(ApiError::NotFound("playlist"));
    }
    let (_, deadline) = playlist_request_deadlines(&state);
    if let Some(response) = relay_if_remote(
        &state,
        &session,
        RelayResource::ChildPlaylist {
            role: role.clone(),
            rendition: rendition.clone(),
        },
        RelayHeaders::from_http(&headers),
        deadline,
    )
    .await?
    {
        return Ok(response);
    }
    child_playlist_local_before(&state, &session, &role, &rendition, deadline).await
}

pub(super) async fn child_playlist_local_before(
    state: &AppState,
    session: &str,
    role: &str,
    rendition: &str,
    deadline: Instant,
) -> Result<Response, ApiError> {
    let (media_deadline, _) = playlist_request_deadlines_before(state, deadline);
    if let Some((bytes, owner)) = state
        .transcode
        .native_split_child_playlist(session, role, rendition)
        .await
    {
        let publication_deadline = response_publication_deadline_before(deadline);
        let object = format!("{role}/{rendition}/index.m3u8");
        return complete_buffered_response_before(
            state,
            session,
            &owner,
            crate::transcode::MediaResponsePublication::attempt_media("playlist", Some(&object)),
            true,
            playlist_response(bytes),
            publication_deadline,
        )
        .await;
    }
    let answer = tokio::time::timeout_at(
        tokio::time::Instant::from_std(media_deadline),
        state
            .transcode
            .vod_child_playlist_before(session, role, rendition, media_deadline),
    )
    .await
    .map_err(|_| response_publication_timeout())?;
    let Some(answer) = answer else {
        return Err(
            match vod_resurrected_before(state, session, media_deadline).await {
                VodResurrection::Absent => ApiError::NotFound("session"),
                VodResurrection::Ended => media_session_ended(),
                VodResurrection::OwnerLost(resume) => media_owner_lost(resume),
                VodResurrection::Unavailable | VodResurrection::Resurrected => {
                    vod_resurrection_unavailable()
                }
            },
        );
    };
    let publication_deadline = response_publication_deadline_before(deadline);
    let object = format!("{role}/{rendition}/index.m3u8");
    let (bytes, owner) = admitted_vod_publication(
        state,
        session,
        answer,
        "continuous-child-playlist",
        Some(&object),
        publication_deadline,
    )
    .await?;
    let Some(bytes) = bytes else {
        authorize_attempt_status(
            state,
            session,
            &owner,
            "continuous-child-playlist",
            Some(&object),
            publication_deadline,
        )
        .await?;
        return Err(ApiError::NotFound("playlist"));
    };
    complete_buffered_response_before(
        state,
        session,
        &owner,
        crate::transcode::MediaResponsePublication::attempt_media(
            "continuous-child-playlist",
            Some(&object),
        ),
        true,
        playlist_response(bytes),
        publication_deadline,
    )
    .await
}

/// Child media retains the public parent's capability and response fences.
pub async fn child_segment(
    State(state): State<AppState>,
    AxPath((session, role, rendition, kind, object)): AxPath<(
        String,
        String,
        String,
        String,
        String,
    )>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let child = crate::vodserve::ChildMediaRequest {
        role,
        rendition,
        kind,
        object,
    };
    if !child.is_valid() {
        return Err(ApiError::NotFound("segment"));
    }
    let deadline = segment_request_deadline();
    let headers = RelayHeaders::from_http(&headers);
    let name = format!("{}/{}/{}", child.role, child.kind, child.object);
    if let Some(response) = relay_if_remote(
        &state,
        &session,
        RelayResource::ChildSegment {
            child: child.clone(),
        },
        headers.clone(),
        deadline,
    )
    .await?
    {
        return Ok(slow_delivery::mark(response, &session, &name));
    }
    child_segment_local_before(&state, &session, &child, &headers, deadline)
        .await
        .map(|response| slow_delivery::mark(response, &session, &name))
}

pub(super) async fn child_segment_local_before(
    state: &AppState,
    session: &str,
    child: &crate::vodserve::ChildMediaRequest,
    headers: &RelayHeaders,
    deadline: Instant,
) -> Result<Response, ApiError> {
    let name = child.media_name().ok_or(ApiError::NotFound("segment"))?;
    if state
        .transcode
        .native_split_matches_child(session, child, deadline)
        .await
        .map_err(|_| response_publication_timeout())?
    {
        return Box::pin(segment_local_answer(
            state,
            session,
            &name,
            headers,
            deadline,
            Some(child),
        ))
        .await;
    }
    let answer = tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        state
            .transcode
            .vod_child_segment_before(session, child, deadline),
    )
    .await
    .map_err(|_| response_publication_timeout())?;
    let Some(answer) = answer else {
        return Err(
            match vod_resurrected_before(state, session, deadline).await {
                VodResurrection::Absent => ApiError::NotFound("session"),
                VodResurrection::Ended => media_session_ended(),
                VodResurrection::OwnerLost(resume) => media_owner_lost(resume),
                VodResurrection::Unavailable | VodResurrection::Resurrected => {
                    vod_resurrection_unavailable()
                }
            },
        );
    };
    resolved_vod_segment_response(state, session, &name, headers, answer, deadline).await
}

pub(in crate::http) fn requested_byte_range(
    value: Option<&str>,
    len: u64,
) -> Result<Option<(u64, u64)>, ()> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let raw = raw.strip_prefix("bytes=").ok_or(())?;
    if raw.contains(',') || len == 0 {
        return Err(());
    }
    let (start, end) = raw.split_once('-').ok_or(())?;
    let (start, end) = if start.is_empty() {
        let suffix = end.parse::<u64>().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        (len.saturating_sub(suffix.min(len)), len - 1)
    } else {
        let start = start.parse::<u64>().map_err(|_| ())?;
        if start >= len {
            return Err(());
        }
        let end = if end.is_empty() {
            len - 1
        } else {
            end.parse::<u64>().map_err(|_| ())?.min(len - 1)
        };
        if end < start {
            return Err(());
        }
        (start, end)
    };
    Ok(Some((start, end)))
}

/// RFC 9110 If-Range is deliberately stricter than If-None-Match: only an
/// exact strong entity-tag authorizes a partial representation. Weak tags,
/// dates, malformed values and non-matches all ignore Range and return the
/// current complete representation as 200.
pub(super) fn range_for_current_etag<'a>(headers: &'a RelayHeaders, etag: &str) -> Option<&'a str> {
    let range = headers.range.as_deref()?;
    match headers.if_range.as_deref() {
        None => Some(range),
        Some(candidate)
            if !etag.starts_with("W/")
                && !candidate.trim().starts_with("W/")
                && candidate.trim() == etag =>
        {
            Some(range)
        }
        Some(_) => None,
    }
}

/// Whether the resolved HTTP range carries every byte of the immutable
/// object. Open-ended and suffix ranges can cover the full object just as a
/// range-less 200 does; frontier semantics follow bytes, not status codes.
pub(super) fn range_covers_object(range: Option<(u64, u64)>, len: u64) -> bool {
    match range {
        None => true,
        Some((0, end)) => len > 0 && end == len - 1,
        Some(_) => false,
    }
}

pub(super) fn etag_matches(request: Option<&str>, etag: &str) -> bool {
    let representation = etag.strip_prefix("W/").unwrap_or(etag);
    request.is_some_and(|request| {
        request.split(',').map(str::trim).any(|candidate| {
            candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == representation
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VodResurrection {
    Absent,
    Ended,
    Resurrected,
    Unavailable,
    /// The durable route's owner is gone and no successor took it over
    /// (plan §10.3). A VOD handle is immutable and film-addressed, so a
    /// reopen on any node serves the same film from the same place — but it
    /// is a reopen, and the client is told so rather than left retrying.
    OwnerLost(crate::media_sessions::OwnerLossResume),
}

pub(super) fn vod_resurrection_unavailable() -> ApiError {
    ApiError::typed(
        StatusCode::SERVICE_UNAVAILABLE,
        "vod_resurrection_unavailable",
        "the durable stream attachment could not be restored within this request; retry shortly",
    )
}

pub(super) fn media_session_ended() -> ApiError {
    ApiError::typed(
        StatusCode::GONE,
        "media_session_ended",
        "this media session is no longer active",
    )
}

pub(super) fn media_owner_transition() -> ApiError {
    ApiError::typed(
        StatusCode::SERVICE_UNAVAILABLE,
        "media_owner_transition",
        "the media owner is changing; retry shortly",
    )
}

/// The answer for a route classified as an owner transition (plan §10.3).
///
/// Both answers carry where a reopen should land, because the thing a viewer
/// loses when an owner dies is not only the stream but the knowledge of where
/// they were. Which of the two it is turns on the route's own recipe rather
/// than on a clock — see `classify_owner_loss` for why a deadline cannot be
/// made correct here.
pub(super) fn owner_transition_answer(route: &MediaSessionRoute) -> ApiError {
    match crate::media_sessions::classify_owner_loss(route, unix_ms()) {
        crate::media_sessions::OwnerLoss::Transitioning(resume) => {
            media_owner_transition_with(resume)
        }
        crate::media_sessions::OwnerLoss::Unrecoverable(resume) => media_owner_lost(resume),
    }
}

/// A successor may still arrive, so this stays the retryable 503 it has always
/// been — but it now says where to reopen if the client stops waiting, and
/// that recovery will not be seamless. A recovered session is renumbered
/// across a `#EXT-X-DISCONTINUITY`, so `continuous: false` is true of the
/// retry path too, not only of the terminal one.
fn media_owner_transition_with(resume: crate::media_sessions::OwnerLossResume) -> ApiError {
    ApiError::typed_detail(
        StatusCode::SERVICE_UNAVAILABLE,
        "media_owner_transition",
        "the media owner is changing; retry shortly, or reopen playback from the position \
         in this response",
        owner_loss_detail(resume, false),
    )
}

/// The route can never be taken over, so no successor is coming and waiting
/// cannot change that.
///
/// 410 rather than another 503 on purpose: a client that understands no code
/// at all still reads "gone" and stops waiting, which is the correct
/// degradation for a session no node will serve again. `continuous: false` and
/// `reopen_required: true` are the machine-readable form of §10.3's "do not
/// guess transparency" — the seam is admitted in the body rather than papered
/// over by a status that invites the client to wait it out.
pub(super) fn media_owner_lost(resume: crate::media_sessions::OwnerLossResume) -> ApiError {
    ApiError::typed_detail(
        StatusCode::GONE,
        "media_owner_lost",
        "the node serving this media session is gone and this session cannot be taken over; \
         reopen playback from the position in this response",
        owner_loss_detail(resume, true),
    )
}

fn owner_loss_detail(
    resume: crate::media_sessions::OwnerLossResume,
    reopen_required: bool,
) -> serde_json::Value {
    serde_json::json!({
        "film_position_ms": resume.film_position_ms,
        "film_frontier_ms": resume.film_frontier_ms,
        "reopen_required": reopen_required,
        "continuous": false,
    })
}

/// Try to resurrect a reaped VOD session from its durable route (plan §2.5)
/// without minting a second HTTP wait budget. Only an active, unexpired route
/// this node owns qualifies; Store/attachment uncertainty remains retryable
/// and must never be relabelled as authoritative absence.
///
/// The future is constructed outside the caller's polling frame. It holds a
/// complete VOD create (catalog, family binding, controlled admission) and
/// runs beneath every segment, playlist, subtitle and continuous child
/// handler on a rare branch; built inline, unoptimized builds lay it out in
/// each caller's stack frame, and a resumed segment overflowed a 2 MiB worker
/// stack. Boxing it here keeps every caller's future, and the stack that polls
/// it, the size of its common path. This is the same pattern as the Jellyfin
/// adapter's `native_segment`.
#[inline(never)]
pub(super) fn vod_resurrected_before<'a>(
    state: &'a AppState,
    session: &'a str,
    deadline: Instant,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = VodResurrection> + Send + 'a>> {
    Box::pin(resurrect_vod_before(state, session, deadline))
}

async fn resurrect_vod_before(
    state: &AppState,
    session: &str,
    deadline: Instant,
) -> VodResurrection {
    if tokio::time::Instant::now().into_std() >= deadline {
        return VodResurrection::Unavailable;
    }
    // Capture the process-local release generation before the durable route
    // read. A DELETE may complete while that read is in flight; retaining the
    // exact token prevents the delayed request from minting a fresh permissive
    // gate and resurrecting a terminal capability.
    let Some(adoption) = state.transcode.session_adoption_token(session) else {
        tracing::warn!(
            target: "plurxd::http::hls",
            session = %crate::transcode::session_log_id(session),
            "public VOD resurrection admission is full"
        );
        return VodResurrection::Unavailable;
    };
    // Lease loss also needs to classify this as VOD before the authoritative
    // route read returns; the marker and token cover the same full window.
    let _vod_preparing = state.transcode.begin_vod_preparation(session);
    let route = match state
        .media_sessions
        .authoritative_route_resolution_before(session, &state.node_id, deadline)
        .await
    {
        Ok(DurableRouteResolution::Absent) => return VodResurrection::Absent,
        Ok(DurableRouteResolution::Terminal(_)) => return VodResurrection::Ended,
        Ok(DurableRouteResolution::OwnerTransition(lost)) => {
            return match crate::media_sessions::classify_owner_loss(&lost, unix_ms()) {
                crate::media_sessions::OwnerLoss::Transitioning(_) => VodResurrection::Unavailable,
                crate::media_sessions::OwnerLoss::Unrecoverable(resume) => {
                    VodResurrection::OwnerLost(resume)
                }
            }
        }
        Ok(DurableRouteResolution::ActiveRemote(_)) => return VodResurrection::Unavailable,
        Ok(DurableRouteResolution::ActiveLocal(route)) => route,
        Err(_) => return VodResurrection::Unavailable,
    };
    // Only a recipe the VOD engine delivered can be rebuilt here. A rolling
    // one (a takeover's live recipe, or a VOD request that fell back to the
    // rolling engine and sealed its layout) never ran on the VOD engine: a
    // VOD rebuild would put a different presentation behind its URL, and each
    // request paid a whole VOD preparation to be refused. Its worker belongs
    // to the rolling registry, and an absent one is the owner lease's to
    // settle: the lease loop ends the route, or holds it for a takeover while
    // the client waits on this retryable answer.
    if rolling_delivery_recipe(&route.recipe_json) {
        return VodResurrection::Unavailable;
    }
    let Some(local_user_id) = route.principal.local_user_id() else {
        return VodResurrection::Unavailable;
    };
    match tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        crate::admission::scope_demand_owner(
            crate::admission::DemandOwner::playback(&route.playback_id),
            state.transcode.vod_resurrect_before(
                &route.recipe_json,
                &route.response_json,
                session,
                local_user_id,
                adoption,
                deadline,
            ),
        ),
    )
    .await
    {
        Ok(true) => VodResurrection::Resurrected,
        Ok(false) | Err(_) => VodResurrection::Unavailable,
    }
}

/// Whether a durable recipe is delivered by the rolling engine. One that does
/// not parse is left to the VOD path, which refuses it.
fn rolling_delivery_recipe(recipe_json: &str) -> bool {
    serde_json::from_str::<crate::media_sessions::RemoteStartRequest>(recipe_json).is_ok_and(
        |recipe| recipe.request.delivery_presentation() != crate::transcode::Presentation::Vod,
    )
}

/// The sentences a client reads when a failure's own words name the server's
/// files. The log line beside each keeps the words.
pub(super) const PRODUCER_FAILED_WITHHELD: &str = "the server could not produce this stream";
const PUBLICATION_FAILED_WITHHELD: &str = "the server could not store part of this stream";
const CAPACITY_WITHHELD: &str = "the server is waiting to produce this stream";

/// Map a VOD serving refusal to its typed response (plan §2.3).
///
/// A producer's cause crosses many layers as plain text: a media tool's log, or
/// an operating system error with the file it stopped on. It is logged whole
/// and answered through [`super::create::public_failure_text`].
pub(super) fn vod_error(session: &str, err: crate::vodserve::VodError) -> ApiError {
    use super::create::public_failure_text;
    use crate::vodserve::VodError;
    let log = |code: &str, message: &str| {
        tracing::warn!(
            target: "plurxd::http::hls",
            session = %crate::transcode::session_log_id(session),
            code,
            "vod request refused: {message}"
        );
    };
    match err {
        // The third outcome: the deadline passed with the segment still
        // unproduced. Retryable by contract, and says so.
        VodError::Pending { retry_after } => {
            let secs = retry_after.as_secs().max(1);
            log("segment_pending", "the segment is not materialized yet");
            ApiError::TypedRetry {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "segment_pending",
                message: format!("the segment is being produced; retry in {secs}s"),
                retry_after_seconds: secs,
            }
        }
        // Two caps, two answers. The client can act on the difference — one
        // says this player is asking for too much at once and should slow its
        // own requests, the other says the node has no parked-request capacity
        // left and retrying harder makes it worse — and an operator reading
        // these refusals needs them apart to tell one seek storm from a
        // ceiling sized for a smaller deployment. They were one code, so
        // neither could.
        VodError::Busy(crate::waitpool::WaitRefused::SessionBusy) => {
            log(
                "segment_wait_busy",
                "this session's blocked-GET cap reached",
            );
            ApiError::typed(
                StatusCode::SERVICE_UNAVAILABLE,
                "segment_wait_busy",
                "too many blocked fetches for this session; retry shortly",
            )
        }
        VodError::Busy(crate::waitpool::WaitRefused::PoolFull) => {
            log("node_wait_capacity", "the node's blocked-GET cap reached");
            ApiError::typed(
                StatusCode::SERVICE_UNAVAILABLE,
                "node_wait_capacity",
                "this server is at its limit for waiting fetches; retry shortly",
            )
        }
        VodError::ProducerFailed(reason) => {
            log("producer_failed", &reason);
            ApiError::typed(
                StatusCode::BAD_GATEWAY,
                "producer_failed",
                public_failure_text(&reason, PRODUCER_FAILED_WITHHELD),
            )
        }
        // The deadline expired while the encoder pool refused the permit: no
        // producer ran, so this is a "not yet", not a 502. On the wire it is
        // `segment_pending`, the segment wait every client already retries
        // on an attached playback (the contract's `segment_503_not_yet`);
        // `transcode_capacity_pending` is a create code there, and no
        // client's segment table reads it. The precise classification — the
        // capacity wait and the pool's refusal — stays in the log, the
        // message and the body's `cause`.
        VodError::CapacityUnavailable {
            reason,
            retry_after,
        } => {
            log("transcode_capacity_pending", &reason);
            let reason = public_failure_text(&reason, CAPACITY_WITHHELD);
            ApiError::typed_detail(
                StatusCode::SERVICE_UNAVAILABLE,
                "segment_pending",
                format!("{reason}; retry in {}s", retry_after.as_secs().max(1)),
                serde_json::json!({ "cause": "transcode_capacity_pending" }),
            )
        }
        VodError::PublicationFailed(reason) => {
            log("segment_publication_failed", &reason);
            ApiError::typed(
                StatusCode::BAD_GATEWAY,
                "segment_publication_failed",
                public_failure_text(&reason, PUBLICATION_FAILED_WITHHELD),
            )
        }
        VodError::FiniteMaterialization(failure) => {
            log(failure.diagnostic_code(), failure.message());
            // Its body is already serialized with the whole message, so one
            // that may not be read is answered with a body of its own.
            match public_finite_failure(
                failure.status(),
                failure.code(),
                failure.diagnostic_code(),
                failure.message(),
            ) {
                Some(answer) => answer,
                None => ApiError::FiniteMaterialization(failure),
            }
        }
        VodError::Gone(cause) => {
            log("media_session_ended", &format!("{cause:?}"));
            ApiError::typed(
                StatusCode::GONE,
                "media_session_ended",
                "this session has ended and will not resume",
            )
        }
        VodError::Io(error) => ApiError::Internal(error.to_string()),
    }
}

/// The answer for a finite failure whose `message` a client may not read whole,
/// with the fields its own body carries, or `None` when that body can be sent.
pub(super) fn public_finite_failure(
    status: StatusCode,
    code: &'static str,
    diagnostic_code: &'static str,
    message: &str,
) -> Option<ApiError> {
    let withheld = match diagnostic_code {
        "transcode_capacity_pending" => CAPACITY_WITHHELD,
        "segment_publication_failed" => PUBLICATION_FAILED_WITHHELD,
        _ => PRODUCER_FAILED_WITHHELD,
    };
    let shown = super::create::public_failure_text(message, withheld);
    if shown == message {
        return None;
    }
    Some(if diagnostic_code == code {
        ApiError::typed(status, code, shown)
    } else {
        ApiError::typed_detail(
            status,
            code,
            format!("{shown}; retry shortly"),
            serde_json::json!({ "cause": diagnostic_code }),
        )
    })
}

async fn resolved_vod_segment_response(
    state: &AppState,
    session: &str,
    seg: &str,
    headers: &RelayHeaders,
    answer: crate::transcode::VodResponsePublication<Option<crate::vodserve::SegmentReady>>,
    request_deadline: Instant,
) -> Result<Response, ApiError> {
    let publication_deadline = response_publication_deadline_before(request_deadline);
    let crate::transcode::VodResponsePublication { result, owner } = answer;
    match result {
        Ok(Some(ready)) => {
            vod_segment_response_before(
                state,
                session,
                seg,
                headers,
                ready,
                owner,
                request_deadline,
            )
            .await
        }
        Ok(None) => {
            authorize_attempt_status(
                state,
                session,
                &owner,
                segment_publication_kind(seg, None),
                Some(seg),
                publication_deadline,
            )
            .await?;
            Err(ApiError::NotFound("segment"))
        }
        Err(error) => {
            authorize_attempt_status(
                state,
                session,
                &owner,
                segment_publication_kind(seg, None),
                Some(seg),
                publication_deadline,
            )
            .await?;
            Err(vod_error(session, error))
        }
    }
}

/// Serve one VOD segment (or the init) with the immutable-cache headers the
/// plan's §2.1 URIs deserve. Range and conditional requests are honoured.
#[cfg(test)]
pub(super) async fn vod_segment_response(
    state: &AppState,
    session: &str,
    seg: &str,
    headers: &RelayHeaders,
    ready: crate::vodserve::SegmentReady,
    owner: crate::transcode::MediaResponseOwner,
) -> Result<Response, ApiError> {
    vod_segment_response_before(
        state,
        session,
        seg,
        headers,
        ready,
        owner,
        segment_request_deadline(),
    )
    .await
}

async fn vod_segment_response_before(
    state: &AppState,
    session: &str,
    seg: &str,
    headers: &RelayHeaders,
    ready: crate::vodserve::SegmentReady,
    owner: crate::transcode::MediaResponseOwner,
    request_deadline: Instant,
) -> Result<Response, ApiError> {
    let publication_deadline = response_publication_deadline_before(request_deadline);
    let mut ready = ready;
    if ready.len == 0 {
        authorize_attempt_status(
            state,
            session,
            &owner,
            segment_publication_kind(seg, None),
            Some(seg),
            publication_deadline,
        )
        .await?;
        return Err(ApiError::NotFound("segment"));
    }
    let content_type = segment_content_type(seg);
    let artifact_etag = format!("\"{}\"", ready.etag);
    let buffered_init =
        crate::transcode::is_init_object(seg) && ready.len <= INIT_INSPECTION_LIMIT_BYTES;
    if !buffered_init && etag_matches(headers.if_none_match.as_deref(), &artifact_etag) {
        let response = (
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, artifact_etag.clone()),
                (header::ACCEPT_RANGES, "bytes".to_owned()),
                (
                    header::CACHE_CONTROL,
                    "private, max-age=3600, immutable".to_owned(),
                ),
            ],
        )
            .into_response();
        return Box::pin(complete_buffered_response_before(
            state,
            session,
            &owner,
            crate::transcode::MediaResponsePublication::attempt_media(
                "segment-not-modified",
                Some(seg),
            ),
            true,
            response,
            publication_deadline,
        ))
        .await;
    }
    let requested_range =
        match requested_byte_range(range_for_current_etag(headers, &artifact_etag), ready.len) {
            Ok(range) => range,
            Err(()) if !buffered_init => {
                let response = (
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [
                        (header::CONTENT_RANGE, format!("bytes */{}", ready.len)),
                        (header::ACCEPT_RANGES, "bytes".to_owned()),
                        (header::ETAG, artifact_etag.clone()),
                    ],
                )
                    .into_response();
                authorize_attempt_status(
                    state,
                    session,
                    &owner,
                    "segment-range-not-satisfiable",
                    Some(seg),
                    publication_deadline,
                )
                .await?;
                return Ok(response);
            }
            // The buffered init answers its own 416 once it has been read.
            Err(()) => None,
        };
    // The init is small and answered whole from memory; segments stream.
    if buffered_init {
        let init = match ready
            .file
            .read_all_bounded(INIT_INSPECTION_LIMIT_BYTES, publication_deadline)
            .await
        {
            Ok(init) => init,
            Err(error) => {
                authorize_attempt_status(
                    state,
                    session,
                    &owner,
                    segment_publication_kind(seg, None),
                    Some(seg),
                    publication_deadline,
                )
                .await?;
                if error.kind() == std::io::ErrorKind::TimedOut {
                    return Err(response_publication_timeout());
                }
                return Err(ApiError::Internal(error.to_string()));
            }
        };
        if init.len() as u64 != ready.len {
            authorize_attempt_status(
                state,
                session,
                &owner,
                segment_publication_kind(seg, None),
                Some(seg),
                publication_deadline,
            )
            .await?;
            return Err(ApiError::Internal(format!(
                "VOD init ended after {} of {} advertised bytes",
                init.len(),
                ready.len
            )));
        }
        let etag = artifact_etag;
        if etag_matches(headers.if_none_match.as_deref(), &etag) {
            let response = (
                StatusCode::NOT_MODIFIED,
                [
                    (header::ETAG, etag),
                    (header::ACCEPT_RANGES, "bytes".to_owned()),
                    (
                        header::CACHE_CONTROL,
                        "private, max-age=3600, immutable".to_owned(),
                    ),
                ],
            )
                .into_response();
            return Box::pin(complete_buffered_response_before(
                state,
                session,
                &owner,
                crate::transcode::MediaResponsePublication::attempt_media(
                    "segment-not-modified",
                    Some(seg),
                ),
                true,
                response,
                publication_deadline,
            ))
            .await;
        }
        let requested_range =
            match requested_byte_range(range_for_current_etag(headers, &etag), ready.len) {
                Ok(range) => range,
                Err(()) => {
                    let response = (
                        StatusCode::RANGE_NOT_SATISFIABLE,
                        [
                            (header::CONTENT_RANGE, format!("bytes */{}", ready.len)),
                            (header::ACCEPT_RANGES, "bytes".to_owned()),
                            (header::ETAG, etag),
                        ],
                    )
                        .into_response();
                    authorize_attempt_status(
                        state,
                        session,
                        &owner,
                        "segment-range-not-satisfiable",
                        Some(seg),
                        publication_deadline,
                    )
                    .await?;
                    return Ok(response);
                }
            };
        let init = init.into_bytes();
        let (status, body, content_range) = match requested_range {
            Some((start, end)) => {
                let start = usize::try_from(start).map_err(|_| ApiError::NotFound("segment"))?;
                let end = usize::try_from(end).map_err(|_| ApiError::NotFound("segment"))?;
                if end >= init.len() {
                    return Err(ApiError::NotFound("segment"));
                }
                (
                    StatusCode::PARTIAL_CONTENT,
                    init.slice(start..=end),
                    Some(format!("bytes {start}-{end}/{}", init.len())),
                )
            }
            None => (StatusCode::OK, init, None),
        };
        let mut response = (StatusCode::OK, body).into_response();
        *response.status_mut() = status;
        let headers_mut = response.headers_mut();
        headers_mut.insert(header::CONTENT_TYPE, content_type.parse().expect("mime"));
        headers_mut.insert(header::ETAG, etag.parse().expect("etag"));
        headers_mut.insert(header::ACCEPT_RANGES, "bytes".parse().expect("ranges"));
        headers_mut.insert(
            header::CACHE_CONTROL,
            "private, max-age=3600, immutable".parse().expect("cache"),
        );
        if let Some(range) = content_range {
            headers_mut.insert(header::CONTENT_RANGE, range.parse().expect("range"));
        }
        return Box::pin(complete_buffered_response_before(
            state,
            session,
            &owner,
            crate::transcode::MediaResponsePublication::attempt_media(
                segment_publication_kind(seg, requested_range),
                Some(seg),
            ),
            range_covers_object(requested_range, ready.len),
            response,
            publication_deadline,
        ))
        .await;
    }
    let etag = artifact_etag;
    let (status, len, content_range) = match requested_range {
        Some((start, end)) => (
            StatusCode::PARTIAL_CONTENT,
            end - start + 1,
            Some(format!("bytes {start}-{end}/{}", ready.len)),
        ),
        None => (StatusCode::OK, ready.len, None),
    };
    let (range_start, range_end_exclusive) = requested_range
        .map(|(start, end)| (start, end.saturating_add(1)))
        .unwrap_or((0, ready.len));
    let body_deadline_std = Instant::now() + MAX_ADMITTED_MEDIA_BODY_LIFETIME;
    let reader = match tokio::time::timeout_at(
        tokio::time::Instant::from_std(publication_deadline),
        ready.file.into_range_stream(
            range_start,
            range_end_exclusive,
            MEDIA_BODY_READ_BUFFER,
            body_deadline_std,
        ),
    )
    .await
    {
        Ok(Ok(reader)) => reader,
        Ok(Err(error)) => {
            authorize_attempt_status(
                state,
                session,
                &owner,
                segment_publication_kind(seg, requested_range),
                Some(seg),
                publication_deadline,
            )
            .await?;
            if error.kind() == std::io::ErrorKind::TimedOut {
                return Err(response_publication_timeout());
            }
            return Err(ApiError::Internal(error.to_string()));
        }
        Err(_) => {
            authorize_attempt_status(
                state,
                session,
                &owner,
                segment_publication_kind(seg, requested_range),
                Some(seg),
                publication_deadline,
            )
            .await?;
            return Err(response_publication_timeout());
        }
    };
    let complete_object = range_covers_object(requested_range, ready.len);
    let completion_permit = match reserve_response_completion(publication_deadline).await {
        Ok(permit) => permit,
        Err(error) => {
            authorize_attempt_status(
                state,
                session,
                &owner,
                segment_publication_kind(seg, requested_range),
                Some(seg),
                publication_deadline,
            )
            .await?;
            return Err(error);
        }
    };
    let authorization = authorize_response_publication(
        state,
        session,
        &owner,
        crate::transcode::MediaResponsePublication::attempt_media(
            segment_publication_kind(seg, requested_range),
            Some(seg),
        ),
        publication_deadline,
    )
    .await?;
    // The selected reader is already prepared before response authorization;
    // only its opaque stream crosses into the body pump.
    let delivery = std::sync::Arc::clone(&ready.delivery);
    let retained_lease = ready.retained_lease;
    let cache_pin = ready.cache_pin;
    let projection_scratch = ready.projection_scratch;
    let observed_media_duration_ms = ready.observed_media_duration_ms;
    let body_deadline = tokio::time::Instant::from_std(body_deadline_std);
    let (sender, receiver) = tokio::sync::mpsc::channel(LOCAL_MEDIA_BODY_CHANNEL_CAPACITY);
    let terminal = StreamedBodyTerminal::new();
    let pump_terminal = terminal.clone();
    let pump_session = session.to_owned();
    let completion: StreamedResponseCompletion = (
        Arc::clone(&state.transcode),
        pump_session.clone(),
        authorization,
        complete_object,
        completion_permit,
    );
    let mut delivered = 0_u64;
    let (link_nonce, link_completion) = match state.link_receipts.mint(
        session,
        seg,
        &etag,
        len,
        observed_media_duration_ms,
        status == StatusCode::OK && complete_object,
    ) {
        Some((nonce, observer)) => (Some(nonce), Some(observer)),
        None => (None, None),
    };
    tokio::spawn(pump_local_media(
        (reader, StorageRead::Ordinary),
        sender,
        pump_terminal,
        body_deadline,
        len,
        move |event| {
            match event {
                LocalDeliveryEvent::Accepted(bytes) => {
                    delivered += bytes;
                    delivery.note(bytes);
                }
                LocalDeliveryEvent::Failed(error, cause) => {
                    tracing::warn!(
                        target: "plurxd::http::hls",
                        session = %crate::transcode::session_log_id(&pump_session),
                        delivered_bytes = delivered,
                        expected_bytes = len,
                        cause,
                        error_kind = ?error.kind(),
                        "VOD response failed before its advertised length"
                    );
                }
                LocalDeliveryEvent::StorageRead(..) | LocalDeliveryEvent::Finished => {}
            }
            true
        },
        move || {
            let _retained_lease = retained_lease;
            let _cache_pin = cache_pin;
            let _projection_scratch = projection_scratch;
            let (manager, session, authorization, complete_object, permit) = completion;
            settle_streamed_response_completion(
                manager,
                session,
                authorization,
                complete_object,
                permit,
                link_completion,
            );
        },
    ));
    let body = resident_local_body(receiver, terminal, body_deadline);
    let mut response = Response::new(body);
    slow_delivery::note_playing_time(
        &mut response,
        observed_media_duration_ms.map(u64::from),
        len,
        ready.len,
    );
    *response.status_mut() = status;
    let headers_mut = response.headers_mut();
    headers_mut.insert(header::CONTENT_TYPE, content_type.parse().expect("mime"));
    headers_mut.insert(header::CONTENT_LENGTH, len.into());
    // The source body is a held complete immutable object; response-body
    // timing excludes the bounded wait before headers were published.
    headers_mut.insert("x-plurx-producer-paced", "0".parse().expect("provenance"));
    if let Some(nonce) = link_nonce {
        headers_mut.insert("x-plurx-link-receipt", nonce.parse().expect("UUID receipt"));
        if let Some(duration) = observed_media_duration_ms {
            headers_mut.insert("x-plurx-link-media-duration-ms", duration.into());
        }
    }
    headers_mut.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        "X-Plurx-Producer-Paced, X-Plurx-Link-Receipt, X-Plurx-Link-Media-Duration-Ms, ETag"
            .parse()
            .expect("expose"),
    );
    headers_mut.insert(header::ETAG, etag.parse().expect("etag"));
    headers_mut.insert(header::ACCEPT_RANGES, "bytes".parse().expect("ranges"));
    headers_mut.insert(
        header::CACHE_CONTROL,
        "private, max-age=3600, immutable".parse().expect("cache"),
    );
    if let Some(range) = content_range {
        headers_mut.insert(header::CONTENT_RANGE, range.parse().expect("range"));
    }
    Ok(response)
}

/// One segment request's whole local answer. Its state machine spans the
/// VOD, rolling, copy and live paths and is far larger than a debug thread's
/// stack can hold inline, so it lives on the heap for every caller, exactly
/// as it does when axum spawns the request. Callers in tests and relays get
/// the same layout as production instead of overflowing.
pub(super) async fn segment_local_before(
    state: &AppState,
    session: &str,
    seg: &str,
    headers: &RelayHeaders,
    request_deadline: Instant,
) -> Result<Response, ApiError> {
    Box::pin(segment_local_answer(
        state,
        session,
        seg,
        headers,
        request_deadline,
        None,
    ))
    .await
}

async fn segment_local_answer(
    state: &AppState,
    session: &str,
    seg: &str,
    headers: &RelayHeaders,
    request_deadline: Instant,
    split_child: Option<&crate::vodserve::ChildMediaRequest>,
) -> Result<Response, ApiError> {
    let media_kind = |range| match (
        split_child.map(|child| child.role.as_str()),
        segment_publication_kind(seg, range),
    ) {
        (Some("audio"), "media-segment") => "audio-media-segment",
        (Some("audio"), "segment-range") => "audio-segment-range",
        (Some("video"), "media-segment") => "split-video-media-segment",
        (Some("video"), "segment-range") => "split-video-segment-range",
        (_, kind) => kind,
    };

    // The VOD presentation's three-outcome contract dispatches first; `None`
    // falls through to the live path untouched. A session neither registry
    // knows may be a reaped VOD handle whose durable route is still live —
    // resurrect it and ask once more before giving up.
    if let Some(answer) = vod_segment_before(state, session, seg, request_deadline).await? {
        return resolved_vod_segment_response(
            state,
            session,
            seg,
            headers,
            answer,
            request_deadline,
        )
        .await;
    }

    let rolling =
        tokio::time::timeout_at(tokio::time::Instant::from_std(request_deadline), async {
            if let Some(child) = split_child {
                state
                    .transcode
                    .segment_for_publication_role_before(
                        session,
                        seg,
                        Some(child),
                        request_deadline,
                    )
                    .await
            } else {
                state.transcode.segment_for_publication(session, seg).await
            }
        })
        .await
        .map_err(|_| response_publication_timeout())?;
    let mut opened = match rolling {
        Ok(crate::transcode::SegmentPublication::Ready(opened)) => *opened,
        Ok(crate::transcode::SegmentPublication::Missing(owner)) => {
            if let Some(owner) = owner.as_ref() {
                authorize_attempt_status(
                    state,
                    session,
                    owner,
                    media_kind(None),
                    Some(seg),
                    response_publication_deadline_before(request_deadline),
                )
                .await?;
            } else if crate::transcode::is_safe_segment(seg) {
                match vod_resurrected_before(state, session, request_deadline).await {
                    VodResurrection::Absent => {}
                    VodResurrection::Ended => return Err(media_session_ended()),
                    VodResurrection::OwnerLost(resume) => return Err(media_owner_lost(resume)),
                    VodResurrection::Unavailable => return Err(vod_resurrection_unavailable()),
                    VodResurrection::Resurrected => {
                        let answer = vod_segment_before(state, session, seg, request_deadline)
                            .await?
                            .ok_or_else(vod_resurrection_unavailable)?;
                        return resolved_vod_segment_response(
                            state,
                            session,
                            seg,
                            headers,
                            answer,
                            request_deadline,
                        )
                        .await;
                    }
                }
            }
            return Err(ApiError::NotFound("segment"));
        }
        Ok(crate::transcode::SegmentPublication::Pending(owner)) => {
            authorize_attempt_status(
                state,
                session,
                &owner,
                media_kind(None),
                Some(seg),
                response_publication_deadline_before(request_deadline),
            )
            .await?;
            return Err(ApiError::typed(
                StatusCode::SERVICE_UNAVAILABLE,
                "segment_pending",
                "the segment is still being produced; retry shortly",
            ));
        }
        Ok(crate::transcode::SegmentPublication::Unavailable(owner)) => {
            authorize_attempt_status(
                state,
                session,
                &owner,
                media_kind(None),
                Some(seg),
                response_publication_deadline_before(request_deadline),
            )
            .await?;
            return Err(ApiError::typed(
                StatusCode::SERVICE_UNAVAILABLE,
                "segment_inspection_unavailable",
                "the segment exists but its storage metadata is temporarily unavailable",
            ));
        }
        Ok(crate::transcode::SegmentPublication::Failed(error)) => {
            return match admitted_playlist_error(
                state,
                session,
                error,
                response_publication_deadline_before(request_deadline),
            )
            .await
            {
                Ok(error) => Err(error),
                Err(()) => Err(response_publication_rejection(
                    crate::transcode::MediaResponsePublicationRejection::StateChanged,
                )),
            };
        }
        Err(crate::transcode::SegmentOpenError::Capacity) => {
            return Err(ApiError::typed(
                StatusCode::SERVICE_UNAVAILABLE,
                "response_snapshot_capacity",
                "authenticated media response capacity is full; retry shortly",
            ));
        }
    };
    let response_owner = opened.response_owner();
    // A live media object is published only after bytes exist. Treat an empty
    // file as an incomplete/corrupt publication instead of advertising the
    // saturating `0..=0` calculation below as one byte and hanging the client.
    if opened.len == 0 {
        authorize_attempt_status(
            state,
            session,
            &response_owner,
            media_kind(None),
            Some(seg),
            response_publication_deadline_before(request_deadline),
        )
        .await?;
        opened.delivery.finish_without_body();
        return Err(ApiError::NotFound("segment"));
    }
    let content_type = segment_content_type(seg);
    let typed_object =
        split_child.map(|child| format!("{}/{}/{}", child.role, child.rendition, seg));
    let etag = response_owner
        .rolling_etag(session, typed_object.as_deref().unwrap_or(seg), opened.len)
        .expect("a live segment carries a rolling response owner");
    if etag_matches(headers.if_none_match.as_deref(), &etag) {
        let response = (
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, etag),
                (header::ACCEPT_RANGES, "bytes".to_owned()),
                (
                    header::CACHE_CONTROL,
                    "private, max-age=3600, immutable".to_owned(),
                ),
            ],
        )
            .into_response();
        let publication_deadline = response_publication_deadline_before(request_deadline);
        // Buffered: nothing is on the wire yet, so a serving outage that the
        // manager resolves in time is waited out and authorized afresh.
        if let Err(error) = authorize_and_commit_buffered(
            state,
            session,
            &response_owner,
            crate::transcode::MediaResponsePublication::attempt_media(
                match split_child {
                    Some(child) if child.role == "audio" => "audio-segment-not-modified",
                    _ => "segment-not-modified",
                },
                Some(seg),
            ),
            true,
            publication_deadline,
        )
        .await
        {
            opened.delivery.finish_without_body();
            return Err(error);
        }
        opened.delivery.finish_without_body();
        return Ok(response);
    }
    let requested_range =
        match requested_byte_range(range_for_current_etag(headers, &etag), opened.len) {
            Ok(range) => range,
            Err(()) => {
                let response = (
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [
                        (header::CONTENT_RANGE, format!("bytes */{}", opened.len)),
                        (header::ACCEPT_RANGES, "bytes".to_owned()),
                        (header::ETAG, etag),
                    ],
                )
                    .into_response();
                if let Err(error) = authorize_attempt_status(
                    state,
                    session,
                    &response_owner,
                    "segment-range-not-satisfiable",
                    Some(seg),
                    response_publication_deadline_before(request_deadline),
                )
                .await
                {
                    opened.delivery.finish_without_body();
                    return Err(error);
                }
                opened.delivery.finish_without_body();
                return Ok(response);
            }
        };
    if split_child.is_none()
        && crate::transcode::is_init_object(seg)
        && opened.len <= INIT_INSPECTION_LIMIT_BYTES
    {
        let publication_deadline = response_publication_deadline_before(request_deadline);
        let mut delivery = opened.delivery;
        let started = Instant::now();
        let mut init = match tokio::time::timeout_at(
            tokio::time::Instant::from_std(publication_deadline),
            opened
                .file
                .read_all_bounded(INIT_INSPECTION_LIMIT_BYTES, publication_deadline),
        )
        .await
        {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(error)) => {
                delivery.fail(&error);
                authorize_attempt_status(
                    state,
                    session,
                    &response_owner,
                    media_kind(None),
                    Some(seg),
                    publication_deadline,
                )
                .await?;
                return Err(ApiError::Internal(error.to_string()));
            }
            Err(_) => {
                delivery.finish_without_body();
                authorize_attempt_status(
                    state,
                    session,
                    &response_owner,
                    media_kind(None),
                    Some(seg),
                    publication_deadline,
                )
                .await?;
                return Err(response_publication_timeout());
            }
        };
        if init.len() as u64 != opened.len {
            let error = std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!(
                    "init ended after {} of {} advertised bytes",
                    init.len(),
                    opened.len
                ),
            );
            delivery.fail(&error);
            authorize_attempt_status(
                state,
                session,
                &response_owner,
                media_kind(None),
                Some(seg),
                publication_deadline,
            )
            .await?;
            return Err(ApiError::Internal(error.to_string()));
        }
        if let Ok((context, _, _)) = session_file(state, session, publication_deadline).await {
            // The admitted rolling-copy parser performs the same Dolby Vision
            // removal before publishing its journaled init. A finite payload
            // remains in its charged allocation here; legacy local output
            // retains the response-time compatibility rewrite.
            if let Some(bytes) = init.as_local_mut() {
                if strip_unadvertised_dolby_vision(&context, bytes) {
                    tracing::info!(
                        target: "plurxd::http::hls",
                        session = %crate::transcode::session_log_id(session),
                        "removed a Dolby Vision record the playlist does not advertise"
                    );
                }
            }
        }
        let complete_init = init.into_bytes();
        let (status, body, content_range) = match requested_range {
            Some((start, end)) => {
                let start = usize::try_from(start).map_err(|_| ApiError::NotFound("segment"))?;
                let end = usize::try_from(end).map_err(|_| ApiError::NotFound("segment"))?;
                (
                    StatusCode::PARTIAL_CONTENT,
                    complete_init.slice(start..end + 1),
                    Some(format!("bytes {start}-{end}/{}", complete_init.len())),
                )
            }
            None => (StatusCode::OK, complete_init, None),
        };
        let mut response = Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, content_type)
            .header(header::CONTENT_LENGTH, body.len())
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::ETAG, etag)
            .header(header::CACHE_CONTROL, "private, max-age=3600, immutable");
        if let Some(content_range) = content_range {
            response = response.header(header::CONTENT_RANGE, content_range);
        }
        let response_bytes = body.len() as u64;
        let response = response
            .body(Body::from(body))
            .map_err(|error| ApiError::Internal(error.to_string()))?;
        // The buffered initialization object: authorized and committed
        // before any byte is sent, so a resolved outage can be waited out.
        if let Err(error) = authorize_and_commit_buffered(
            state,
            session,
            &response_owner,
            crate::transcode::MediaResponsePublication::attempt_media(
                media_kind(requested_range),
                Some(seg),
            ),
            range_covers_object(requested_range, opened.len),
            publication_deadline,
        )
        .await
        {
            delivery.finish_without_body();
            return Err(error);
        }
        // The storage inspection reads the complete init so it can normalize
        // codec metadata, but client-delivery accounting follows only the
        // bytes placed in this response (especially for a Range request).
        delivery.expect_at_most(response_bytes);
        delivery.note_read(response_bytes, started.elapsed());
        delivery.finish();
        return Ok(bound_admitted_media_body(response));
    }
    if crate::transcode::is_init_object(seg) && opened.len > INIT_INSPECTION_LIMIT_BYTES {
        tracing::warn!(
            target: "plurxd::http::hls",
            session = %crate::transcode::session_log_id(session),
            init_bytes = opened.len,
            limit_bytes = INIT_INSPECTION_LIMIT_BYTES,
            "skipped the Dolby Vision record check because init.mp4 exceeds the inspection bound"
        );
    }
    let (status, start, end) = requested_range
        .map(|(start, end)| (StatusCode::PARTIAL_CONTENT, start, end))
        .unwrap_or((StatusCode::OK, 0, opened.len.saturating_sub(1)));
    let publication_deadline = response_publication_deadline_before(request_deadline);
    let opened_len = end.saturating_sub(start).saturating_add(1);
    // Opening the range must finish inside the publication window; reads
    // behind the client run for the body's own lifetime, as for VOD.
    let body_deadline_std = Instant::now() + MAX_ADMITTED_MEDIA_BODY_LIFETIME;
    let storage = StorageRead::for_segment(&opened.file);
    let capacity = storage
        .capacity()
        .min(usize::try_from(opened_len).unwrap_or(usize::MAX));
    let reader = match tokio::time::timeout_at(
        tokio::time::Instant::from_std(publication_deadline),
        opened
            .file
            .into_range_stream(start, end.saturating_add(1), capacity, body_deadline_std),
    )
    .await
    {
        Ok(Ok(reader)) => reader,
        Ok(Err(error)) => {
            opened.delivery.fail(&error);
            authorize_attempt_status(
                state,
                session,
                &response_owner,
                media_kind(requested_range),
                Some(seg),
                publication_deadline,
            )
            .await?;
            return Err(ApiError::Internal(error.to_string()));
        }
        Err(_) => {
            opened.delivery.finish_without_body();
            authorize_attempt_status(
                state,
                session,
                &response_owner,
                media_kind(requested_range),
                Some(seg),
                publication_deadline,
            )
            .await?;
            return Err(response_publication_timeout());
        }
    };
    let total_len = opened.len;
    let complete_object = range_covers_object(requested_range, opened.len);
    let completion_permit = match reserve_response_completion(publication_deadline).await {
        Ok(permit) => permit,
        Err(error) => {
            opened.delivery.finish_without_body();
            authorize_attempt_status(
                state,
                session,
                &response_owner,
                media_kind(requested_range),
                Some(seg),
                publication_deadline,
            )
            .await?;
            return Err(error);
        }
    };
    let authorization = match authorize_response_publication(
        state,
        session,
        &response_owner,
        crate::transcode::MediaResponsePublication::attempt_media(
            media_kind(requested_range),
            Some(seg),
        ),
        publication_deadline,
    )
    .await
    {
        Ok(authorization) => authorization,
        Err(error) => {
            opened.delivery.finish_without_body();
            return Err(error);
        }
    };
    // The object is open and its length is known. Pin it for the body's
    // lifetime: cleanup may unlink the name while these bytes are still going
    // out, and the directory scan that measures scratch cannot see an
    // unlinked-but-open file.
    let mut authorization = authorization;
    authorization.pin_scratch_object(total_len);
    let mut delivery = opened.delivery;
    let segment_duration_ms = delivery.segment_duration_ms();
    delivery.expect_at_most(opened_len);
    let body_deadline = tokio::time::Instant::from_std(body_deadline_std);
    let (sender, receiver) = tokio::sync::mpsc::channel(LOCAL_MEDIA_BODY_CHANNEL_CAPACITY);
    let terminal = StreamedBodyTerminal::new();
    let pump_terminal = terminal.clone();
    let pump_session = session.to_owned();
    let completion: StreamedResponseCompletion = (
        Arc::clone(&state.transcode),
        pump_session.clone(),
        authorization,
        complete_object,
        completion_permit,
    );
    // This producer is the sole owner of the file, delivery tracker, and EOF
    // authorization after headers are exposed. Both deadlines keep advancing
    // even if downstream stops polling; receiver Drop ends it immediately.
    let (link_nonce, link_completion) = match state.link_receipts.mint(
        session,
        seg,
        &etag,
        opened_len,
        None,
        status == StatusCode::OK && complete_object,
    ) {
        Some((nonce, observer)) => (Some(nonce), Some(observer)),
        None => (None, None),
    };
    tokio::spawn(pump_local_media(
        (reader, storage),
        sender,
        pump_terminal,
        body_deadline,
        opened_len,
        move |event| {
            match event {
                LocalDeliveryEvent::Accepted(bytes) => delivery.note_delivered(bytes),
                LocalDeliveryEvent::StorageRead(bytes, elapsed) => {
                    delivery.note_storage_read(bytes, elapsed)
                }
                LocalDeliveryEvent::Failed(error, "body_lifetime_exceeded") => {
                    delivery.fail_transport(&error, "body_lifetime_exceeded")
                }
                LocalDeliveryEvent::Failed(error, "downstream_no_progress") => {
                    delivery.fail_transport(&error, "downstream_no_progress")
                }
                LocalDeliveryEvent::Failed(error, _) => delivery.fail(&error),
                LocalDeliveryEvent::Finished => return delivery.finish(),
            }
            true
        },
        move || {
            let (manager, session, authorization, complete_object, permit) = completion;
            settle_streamed_response_completion(
                manager,
                session,
                authorization,
                complete_object,
                permit,
                link_completion,
            );
        },
    ));
    let mut response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, opened_len)
        .header("x-plurx-producer-paced", "0")
        .header(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            "X-Plurx-Producer-Paced, X-Plurx-Link-Receipt, ETag",
        )
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, etag)
        // A finished segment never changes: ffmpeg writes `.tmp` and
        // renames. The URI carries a capability-scoped session id.
        .header(header::CACHE_CONTROL, "private, max-age=3600, immutable");
    if let Some(nonce) = link_nonce {
        response = response.header("x-plurx-link-receipt", nonce);
    }
    if status == StatusCode::PARTIAL_CONTENT {
        response = response.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end}/{total_len}"),
        );
    }
    response
        // Streamed rather than buffered: a 4K copy segment is ~35 MB, and
        // reading it into memory before the first byte goes out is an
        // allocation and a copy per request for data on its way to a socket.
        .body(resident_local_body(receiver, terminal, body_deadline))
        .map(|mut response| {
            slow_delivery::note_playing_time(
                &mut response,
                segment_duration_ms,
                opened_len,
                total_len,
            );
            response
        })
        .map_err(|error| ApiError::Internal(error.to_string()))
}

/// MIME types from Apple's HLS authoring profile. An initialization section
/// is an MP4 file, while each `.m4s` resource is an ISO BMFF media segment.
/// Labeling both as `video/mp4` makes the bytes decodable in isolation but can
/// cause AVPlayer's multivariant validator to reject the rendition before it
/// ever opens the decoder.
pub(super) fn segment_content_type(name: &str) -> &'static str {
    if name.ends_with(".ts") {
        "video/mp2t"
    } else if name.ends_with(".m4s") {
        "video/iso.segment"
    } else {
        "video/mp4"
    }
}
