use super::*;

pub(super) async fn relay_if_remote(
    state: &AppState,
    session_id: &str,
    resource: RelayResource,
    headers: RelayHeaders,
    request_deadline: Instant,
) -> Result<Option<Response>, ApiError> {
    let media_resource = resource.is_read();
    let resolution = if media_resource {
        state
            .media_sessions
            .media_route_resolution_before(session_id, &state.node_id, request_deadline)
            .await?
    } else {
        state
            .media_sessions
            .route_resolution_before(session_id, &state.node_id, request_deadline)
            .await?
    };
    // The cached lookup reads this node's applied view (E1c, §4.4), which
    // may trail a peer's activation, release or takeover by up to its proof's
    // bound. Only an active answer admits; every other verdict is confirmed
    // by a quorum read before it decides the request, `Absent` included, so a
    // session activated elsewhere a moment ago is relayed, not answered from
    // the local path.
    let mut route = match resolution {
        DurableRouteResolution::ActiveLocal(_) => return Ok(None),
        DurableRouteResolution::ActiveRemote(route) => route,
        // An absence the cache holds as a fact (this node's quorum read or
        // its own release, within the fact's lease) is already confirmed.
        DurableRouteResolution::Absent
            if state
                .media_sessions
                .cached_route_is_a_fact(session_id)
                .await =>
        {
            return Ok(None)
        }
        cached => {
            let resolution = if media_resource {
                state
                    .media_sessions
                    .authoritative_media_route_resolution_before(
                        session_id,
                        &state.node_id,
                        request_deadline,
                    )
                    .await?
            } else {
                state
                    .media_sessions
                    .authoritative_route_resolution_before(
                        session_id,
                        &state.node_id,
                        request_deadline,
                    )
                    .await?
            };
            state
                .media_sessions
                .adopt_authoritative_route(session_id, durable_route(&resolution))
                .await;
            match resolution {
                // Confirmed absent: the local path answers, as before E1c.
                DurableRouteResolution::Absent
                    if matches!(cached, DurableRouteResolution::Absent) =>
                {
                    return Ok(None)
                }
                DurableRouteResolution::Absent => return Err(ApiError::NotFound("hls session")),
                DurableRouteResolution::ActiveLocal(_) => return Ok(None),
                DurableRouteResolution::ActiveRemote(route) => route,
                DurableRouteResolution::OwnerTransition(lost) => {
                    return Err(owner_transition_answer(&lost))
                }
                DurableRouteResolution::Terminal(_) => return Err(media_session_ended()),
            }
        }
    };
    #[cfg(target_os = "linux")]
    let protection = protect_relay(state, &resource, request_deadline).await?;
    for attempt in 0..2 {
        let deadline_unix_ms =
            resource_deadline_unix_ms(request_deadline).ok_or_else(response_publication_timeout)?;
        let acquisition_requested = matches!(
            &resource,
            RelayResource::Playlist {
                acquisition_start_ms: Some(_),
                ..
            }
        );
        let acquisition_supported = if acquisition_requested {
            // This local lookup spends the original ingress budget. Missing,
            // stale or unavailable proof preserves the legacy envelope; it
            // never adds an HTTP negotiation request or a fresh deadline.
            let proof_deadline = request_deadline.min(Instant::now() + Duration::from_millis(100));
            tokio::time::timeout_at(
                tokio::time::Instant::from_std(proof_deadline),
                state.cluster.relay_supported_by(&route.owner_node_id),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false)
        } else {
            false
        };
        if !acquisition_supported
            && matches!(
                &resource,
                RelayResource::Playlist {
                    native: Some(crate::media_sessions::PREPARED_VOD_NATIVE_MODE),
                    acquisition_start_ms: Some(_),
                    ..
                }
            )
            && serde_json::from_str::<serde_json::Value>(&route.response_json).is_ok_and(
                |response| {
                    response
                        .get(PREPARED_PLAYLIST_SHAPE_FIELD)
                        .and_then(serde_json::Value::as_str)
                        == Some(PREPARED_SUBTITLE_SHAPE)
                },
            )
        {
            return Err(ApiError::ServiceUnavailable(
                "prepared acquisition relay unavailable".into(),
            ));
        }
        let response = state
            .media_sessions
            .relay(
                &route.owner_node_id,
                &RelayRequest {
                    session_id: session_id.to_owned(),
                    resource: resource.for_acquisition_peer(acquisition_supported),
                    deadline_unix_ms,
                    // The relay envelope has no peer capability version.
                    // Until both ends negotiate validator-aware Range, every
                    // relayed request downgrades to a complete representation.
                    headers: headers.for_unversioned_peer(),
                },
                #[cfg(target_os = "linux")]
                protection.clone(),
            )
            .await
            .map_err(|error| {
                ApiError::ServiceUnavailable(format!("media worker relay unavailable: {error:?}"))
            })?;
        fence::note_relay(&route.owner_node_id);
        let peer_status = response.status();
        if !relay_status_requires_reclassification(peer_status) {
            return Ok(Some(response));
        }
        let resolution = if media_resource {
            state
                .media_sessions
                .authoritative_media_route_resolution_before(
                    session_id,
                    &state.node_id,
                    request_deadline,
                )
                .await?
        } else {
            state
                .media_sessions
                .authoritative_route_resolution_before(session_id, &state.node_id, request_deadline)
                .await?
        };
        state
            .media_sessions
            .adopt_authoritative_route(session_id, durable_route(&resolution))
            .await;
        match resolution {
            DurableRouteResolution::Absent if peer_status == StatusCode::NOT_FOUND => {
                return Ok(Some(response));
            }
            DurableRouteResolution::Absent => return Err(ApiError::NotFound("hls session")),
            DurableRouteResolution::ActiveLocal(_) => return Ok(None),
            DurableRouteResolution::OwnerTransition(lost) => {
                return Err(owner_transition_answer(&lost))
            }
            DurableRouteResolution::Terminal(_) if peer_status == StatusCode::GONE => {
                return Ok(Some(response));
            }
            DurableRouteResolution::Terminal(_) => return Err(media_session_ended()),
            DurableRouteResolution::ActiveRemote(next_route) if attempt == 0 => {
                drop(response);
                route = next_route;
            }
            DurableRouteResolution::ActiveRemote(_) => return Err(media_owner_transition()),
        }
    }
    unreachable!("bounded relay reclassification returns on every branch")
}

/// The durable row a resolution was classified from (`None` for absence).
pub(super) fn durable_route(resolution: &DurableRouteResolution) -> Option<MediaSessionRoute> {
    match resolution {
        DurableRouteResolution::Absent => None,
        DurableRouteResolution::ActiveLocal(route)
        | DurableRouteResolution::ActiveRemote(route)
        | DurableRouteResolution::OwnerTransition(route)
        | DurableRouteResolution::Terminal(route) => Some(route.clone()),
    }
}

/// Renew one exact passive grant on the session's owner. `true` only when the
/// owner found the live grant for this user, player and reserved request.
pub(crate) async fn passive_presence(
    state: &AppState,
    session_id: &str,
    user: &str,
    player: &str,
    request: &str,
) -> Result<bool, ApiError> {
    let deadline = Instant::now() + PASSIVE_PRESENCE_DEADLINE;
    let resource = RelayResource::PassivePresence {
        user: user.to_owned(),
        player: player.to_owned(),
        request: request.to_owned(),
    };
    match relay_if_remote(
        state,
        session_id,
        resource,
        RelayHeaders::default(),
        deadline,
    )
    .await?
    {
        Some(response) => Ok(response.status() == StatusCode::NO_CONTENT),
        None => Ok(state
            .transcode
            .passive_presence(session_id, user, player, request)
            .await),
    }
}
const PASSIVE_PRESENCE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

pub(super) fn relay_status_requires_reclassification(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::NOT_FOUND | StatusCode::CONFLICT | StatusCode::GONE
    )
}

#[cfg(target_os = "linux")]
async fn protect_relay(
    state: &AppState,
    resource: &RelayResource,
    deadline: Instant,
) -> Result<Option<std::sync::Arc<crate::admission::ProtectedPlaybackLane>>, ApiError> {
    if matches!(
        resource,
        RelayResource::Status | RelayResource::Delete | RelayResource::PassivePresence { .. }
    ) {
        return Ok(None);
    }
    state
        .transcode
        .admissions()
        .acquire_protected_playback_lane(deadline)
        .await
        .map(|lane| Some(std::sync::Arc::new(lane)))
        .map_err(|error| ApiError::ServiceUnavailable(error.into()))
}

/// Execute an authenticated relay on the owning worker without performing a
/// second route lookup that could proxy back to the ingress node.
pub(crate) async fn relay_local(
    state: &AppState,
    request: RelayRequest,
    request_deadline: Instant,
) -> Response {
    // Route resolution may use the rest of the authenticated request budget.
    if tokio::time::Instant::now().into_std() >= request_deadline {
        return response_publication_timeout().into_response();
    }
    #[cfg(target_os = "linux")]
    let protection = match protect_relay(state, &request.resource, request_deadline).await {
        Ok(protection) => protection,
        Err(error) => return error.into_response(),
    };
    let restart = (!matches!(
        request.resource,
        RelayResource::Status | RelayResource::Delete | RelayResource::PassivePresence { .. }
    ))
    .then(crate::http::retain_relay_restart_admission)
    .flatten();
    let lifetime = crate::http::stream::RelayLifetime::new(
        restart,
        #[cfg(target_os = "linux")]
        protection,
    );
    let (playlist_deadline, _) = playlist_request_deadlines_before(state, request_deadline);
    // Keep each resource future on the heap. Their combined dispatch frame
    // otherwise overflows a normal Tokio worker stack on a relayed request,
    // before the owner can finish serving its media.
    let result = match request.resource {
        RelayResource::Status => {
            Box::pin(status_local_before_with_relay(
                state,
                &request.session_id,
                request_deadline,
                false,
            ))
            .await
        }
        RelayResource::Playlist {
            native,
            subtitle,
            acquisition_start_ms,
        } => {
            Box::pin(playlist_local_before(
                state,
                &request.session_id,
                PlaylistQuery {
                    native,
                    acquisition_start_ms,
                    subtitle,
                    diagnostic: None,
                },
                playlist_deadline,
                request_deadline,
            ))
            .await
        }
        RelayResource::Master {
            subtitle,
            diagnostic,
        } => {
            Box::pin(master_playlist_response_local_before(
                state,
                &request.session_id,
                PlaylistQuery {
                    native: None,
                    acquisition_start_ms: None,
                    subtitle,
                    diagnostic,
                },
                playlist_deadline,
                request_deadline,
            ))
            .await
        }
        RelayResource::VideoPlaylist => {
            Box::pin(video_playlist_local_before(
                state,
                &request.session_id,
                "video.m3u8",
                playlist_deadline,
                request_deadline,
            ))
            .await
        }
        RelayResource::SubtitlePlaylist { index } => {
            Box::pin(subtitle_playlist_local_before(
                state,
                &request.session_id,
                index,
                playlist_deadline,
                request_deadline,
            ))
            .await
        }
        RelayResource::SubtitleSegment { index, segment } => {
            Box::pin(subtitle_vtt_local_before(
                state,
                &request.session_id,
                index,
                &segment,
                request_deadline,
            ))
            .await
        }
        RelayResource::Segment { segment } => {
            if let Some(ms) = crate::media_sessions::prepared_video_relay_anchor(&segment) {
                Box::pin(prepared_video_playlist_local_before(
                    state,
                    &request.session_id,
                    ms,
                    playlist_deadline,
                    request_deadline,
                ))
                .await
            } else {
                Box::pin(segment_local_before(
                    state,
                    &request.session_id,
                    &segment,
                    &request.headers,
                    request_deadline,
                ))
                .await
            }
        }
        RelayResource::ContinuousFamily => {
            Box::pin(continuous_family_local_before(
                state,
                &request.session_id,
                request_deadline,
            ))
            .await
        }
        RelayResource::ChildPlaylist { role, rendition } => {
            Box::pin(child_playlist_local_before(
                state,
                &request.session_id,
                &role,
                &rendition,
                request_deadline,
            ))
            .await
        }
        RelayResource::ChildSegment { child } => {
            Box::pin(child_segment_local_before(
                state,
                &request.session_id,
                &child,
                &request.headers,
                request_deadline,
            ))
            .await
        }
        RelayResource::SpeakerAtmos {
            track,
            version,
            head,
        } => {
            Box::pin(speaker_atmos_local(
                state,
                &request.session_id,
                track,
                version.as_deref(),
                head,
                &request.headers,
            ))
            .await
        }
        RelayResource::PassivePresence {
            user,
            player,
            request: play_request,
        } => {
            return if state
                .transcode
                .passive_presence(&request.session_id, &user, &player, &play_request)
                .await
            {
                StatusCode::NO_CONTENT.into_response()
            } else {
                media_session_ended().into_response()
            };
        }
        RelayResource::Delete => {
            // Mixed-version peers may still send this compatibility shape.
            // It must join the same durable first-writer transaction as the
            // public endpoint; a process-local 204 would allow the active row
            // to be takeover-claimed later.
            return Box::pin(release_with_slots(
                state.clone(),
                request.session_id.clone(),
                session_release_slots(),
                request_deadline,
                crate::vodserve::Terminal::Deleted,
                "released by client",
            ))
            .await
            .into_response();
        }
    };
    let response = match result {
        Ok(response) => response,
        Err(error) => error.into_response(),
    };
    lifetime.protect(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn relay_dispatch_rejects_passive_presence_after_the_owner_deadline() {
        let (_app, state) = crate::http::tests::test_app_with_state();
        let now_unix_ms = unix_ms();
        let request = RelayRequest {
            session_id: uuid::Uuid::new_v4().to_string(),
            resource: RelayResource::PassivePresence {
                user: "[\"user_id\",1]".into(),
                player: "jellyfin:player".into(),
                request: uuid::Uuid::new_v4().to_string(),
            },
            deadline_unix_ms: now_unix_ms.saturating_add(4_000),
            headers: RelayHeaders::default(),
        };
        assert!(request.is_valid());
        assert!(request.owner_budget_at(now_unix_ms).is_some());

        // The wire deadline has time left, but the derived deadline has elapsed.
        let deadline = tokio::time::Instant::now().into_std();
        let response = relay_local(&state, request, deadline).await;
        let body = axum::body::to_bytes(response.into_body(), 4_096)
            .await
            .expect("read relay error");
        let error: serde_json::Value = serde_json::from_slice(&body).expect("relay error JSON");
        assert_eq!(error["code"], "response_publication_timeout");
    }

    #[test]
    fn relayed_media_dispatch_futures_fit_a_normal_worker_stack() {
        // Infer the actual future types without constructing state or polling
        // the handlers; nested async additions still count in their footprint.
        fn dispatch_size<F: std::future::Future>(
            _: impl FnOnce(&'static AppState, RelayRequest, Instant) -> F,
        ) -> usize {
            std::mem::size_of::<F>()
        }
        fn handler_size<F: std::future::Future>(
            _: impl FnOnce(State<AppState>, HeaderMap, Bytes) -> F,
        ) -> usize {
            std::mem::size_of::<F>()
        }
        let ceiling = 128 * 1024;
        let dispatch = dispatch_size(relay_local);
        let handler = handler_size(crate::http::internal_media_sessions::relay);
        assert!(
            dispatch < ceiling,
            "relay dispatch frame is {dispatch} bytes"
        );
        assert!(
            handler < ceiling,
            "authenticated relay frame is {handler} bytes"
        );
    }
}
