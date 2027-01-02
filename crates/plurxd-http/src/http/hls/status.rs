use super::*;

pub(super) async fn status_local_before(
    state: &AppState,
    session: &str,
    request_deadline: Instant,
) -> Result<Response, ApiError> {
    status_local_before_with_relay(state, session, request_deadline, true).await
}

/// `info` as the session's viewer may read it. The recorded producer failure is
/// the operator's sentence, logged whole when it was recorded.
pub(super) fn viewer_status(
    mut info: crate::transcode::HlsSessionInfo,
) -> crate::transcode::HlsSessionInfo {
    if let crate::transcode::HlsSessionInfo::Vod(vod) = &mut info {
        if let Some(cause) = &mut vod.producer_failed {
            *cause =
                super::create::public_failure_text(cause, super::segment::PRODUCER_FAILED_WITHHELD)
                    .to_owned();
        }
    }
    info
}

/// Boxed for the same reason as `segment_local_before`: the status answer's
/// state machine is held on the heap for every caller, as a spawned request is.
pub(super) async fn status_local_before_with_relay(
    state: &AppState,
    session: &str,
    request_deadline: Instant,
    relay_new_owner: bool,
) -> Result<Response, ApiError> {
    Box::pin(status_local_answer(
        state,
        session,
        request_deadline,
        relay_new_owner,
    ))
    .await
}

async fn status_local_answer(
    state: &AppState,
    session: &str,
    request_deadline: Instant,
    relay_new_owner: bool,
) -> Result<Response, ApiError> {
    // Durable authority is classified before touching process-local
    // telemetry. Random/ended/remote capabilities therefore cannot make a
    // lingering actor do work or leak whether it still exists.
    //
    // View first (playback-start E1c, §6.1, §12-5): the cached route lookup
    // admits an active route; any other verdict ends the request, so a
    // quorum read confirms it first, as `relay_if_remote` reclassifies. The
    // view never answers alone for a local actor either: the post-publication
    // read below (`StatusBracket`) is the quorum half of that bracket.
    let resolution = match state
        .media_sessions
        .status_view_media_route_resolution_before(session, &state.node_id, request_deadline)
        .await
        .map_err(|_| response_publication_timeout())?
    {
        active @ (DurableRouteResolution::ActiveLocal(_)
        | DurableRouteResolution::ActiveRemote(_)) => active,
        _ => {
            let confirmed = state
                .media_sessions
                .status_media_route_resolution_before(
                    crate::media_sessions::RouteReadSite::StatusFirst,
                    session,
                    &state.node_id,
                    request_deadline,
                )
                .await
                .map_err(|_| response_publication_timeout())?;
            state
                .media_sessions
                .adopt_authoritative_route(session, super::relay::durable_route(&confirmed))
                .await;
            confirmed
        }
    };
    let mut route = match resolution {
        DurableRouteResolution::Absent => return Err(ApiError::NotFound("hls session")),
        DurableRouteResolution::Terminal(_) => return Err(media_session_ended()),
        DurableRouteResolution::OwnerTransition(lost) => {
            return Err(owner_transition_answer(&lost))
        }
        DurableRouteResolution::ActiveRemote(_) if !relay_new_owner => {
            return Err(ApiError::Conflict(
                "media owner changed during status lookup".to_owned(),
            ))
        }
        DurableRouteResolution::ActiveRemote(route) => route,
        DurableRouteResolution::ActiveLocal(admitted_route) => {
            state.hls_route_hooks.get().status_local_lookup(session);
            let local_publication = tokio::time::timeout_at(
                tokio::time::Instant::from_std(request_deadline),
                state.transcode.hls_session_status_publication(session),
            )
            .await
            .map_err(|_| response_publication_timeout())?;
            match state
                .media_sessions
                .status_media_route_resolution_before(
                    crate::media_sessions::RouteReadSite::StatusBracket,
                    session,
                    &state.node_id,
                    request_deadline,
                )
                .await
                .map_err(|_| response_publication_timeout())?
            {
                DurableRouteResolution::ActiveLocal(current)
                    if same_route_authority(&admitted_route, &current) =>
                {
                    let publication = local_publication.ok_or_else(media_owner_transition)?;
                    authorize_attempt_status(
                        state,
                        session,
                        &publication.owner,
                        "status",
                        None,
                        request_deadline,
                    )
                    .await?;
                    return publication
                        .result
                        .ok()
                        .map(|info| Json(viewer_status(info)).into_response())
                        .ok_or_else(media_owner_transition);
                }
                DurableRouteResolution::ActiveRemote(route) if relay_new_owner => route,
                DurableRouteResolution::ActiveRemote(_) => {
                    return Err(ApiError::Conflict(
                        "media owner changed during status lookup".to_owned(),
                    ));
                }
                DurableRouteResolution::Absent => {
                    return Err(ApiError::NotFound("hls session"));
                }
                DurableRouteResolution::Terminal(_) => return Err(media_session_ended()),
                DurableRouteResolution::OwnerTransition(lost) => {
                    return Err(owner_transition_answer(&lost));
                }
                // Reached from inside the outer `ActiveLocal` branch after
                // `same_route_authority` failed: this node was already the
                // owner and its incarnation or epoch moved under the read.
                // That is a genuine transition and stays retryable.
                DurableRouteResolution::ActiveLocal(_) => {
                    return Err(media_owner_transition());
                }
            }
        }
    };

    for attempt in 0..2 {
        let deadline_unix_ms =
            resource_deadline_unix_ms(request_deadline).ok_or_else(response_publication_timeout)?;
        let response = state
            .media_sessions
            .relay(
                &route.owner_node_id,
                &RelayRequest {
                    session_id: session.to_owned(),
                    resource: RelayResource::Status,
                    deadline_unix_ms,
                    headers: RelayHeaders::default(),
                },
                #[cfg(target_os = "linux")]
                None,
            )
            .await
            .map_err(|error| {
                ApiError::ServiceUnavailable(format!(
                    "media worker status relay unavailable: {error:?}"
                ))
            })?;
        let peer_status = response.status();
        if !relay_status_requires_reclassification(peer_status) {
            return Ok(response);
        }
        let resolution = state
            .media_sessions
            .status_media_route_resolution_before(
                crate::media_sessions::RouteReadSite::StatusReclassify,
                session,
                &state.node_id,
                request_deadline,
            )
            .await
            .map_err(|_| response_publication_timeout())?;
        match resolution {
            DurableRouteResolution::Absent if peer_status == StatusCode::NOT_FOUND => {
                return Ok(response);
            }
            DurableRouteResolution::Absent => return Err(ApiError::NotFound("hls session")),
            DurableRouteResolution::Terminal(_) if peer_status == StatusCode::GONE => {
                return Ok(response);
            }
            DurableRouteResolution::Terminal(_) => return Err(media_session_ended()),
            DurableRouteResolution::OwnerTransition(lost) => {
                return Err(owner_transition_answer(&lost))
            }
            // Reached from `ActiveRemote`: this node took ownership between
            // the relay and its reclassification. Also a genuine transition.
            DurableRouteResolution::ActiveLocal(_) => return Err(media_owner_transition()),
            DurableRouteResolution::ActiveRemote(next_route) if attempt == 0 => {
                drop(response);
                route = next_route;
            }
            DurableRouteResolution::ActiveRemote(_) => return Err(media_owner_transition()),
        }
    }
    unreachable!("bounded status relay reclassification returns on every branch")
}

fn same_route_authority(left: &MediaSessionRoute, right: &MediaSessionRoute) -> bool {
    left.incarnation_id == right.incarnation_id
        && left.owner_node_id == right.owner_node_id
        && left.owner_epoch == right.owner_epoch
}
