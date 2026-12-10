use super::*;

/// GET /api/v1/hls/:session/index.m3u8 — capability auth (see module docs).
///
/// Existing clients receive the historical media playlist. The `?native=1`
/// form remains as a compatibility bridge for Apple sessions created before
/// the dedicated master-playlist path existed.
pub async fn playlist(
    State(state): State<AppState>,
    AxPath(session): AxPath<String>,
    Query(query): Query<PlaylistQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (playlist_deadline, request_deadline) = playlist_request_deadlines(&state);
    // Relay acquisition metadata only when the selected owner proves the
    // implemented protocol in its current committed heartbeat.
    if let Some(response) = relay_if_remote(
        &state,
        &session,
        RelayResource::Playlist {
            native: query.native,
            subtitle: query.subtitle,
            acquisition_start_ms: query.acquisition_start_ms,
        },
        RelayHeaders::from_http(&headers),
        request_deadline,
    )
    .await?
    {
        return Ok(response);
    }
    playlist_local_before(&state, &session, query, playlist_deadline, request_deadline).await
}

pub(super) async fn playlist_local_before(
    state: &AppState,
    session: &str,
    query: PlaylistQuery,
    playlist_deadline: Instant,
    request_deadline: Instant,
) -> Result<Response, ApiError> {
    if query.native == Some(crate::media_sessions::PREPARED_VOD_NATIVE_MODE) {
        return prepared_master_playlist_response_local_before(
            state,
            session,
            query.acquisition_start_ms,
            playlist_deadline,
            request_deadline,
        )
        .await;
    }
    let initial_vod_deadline = response_publication_deadline_before(request_deadline);
    // A VOD session's child media playlist is the plan's immutable artifact.
    // The dedicated master path wraps it when native subtitles were requested;
    // the legacy `?native=1` bridge still needs that same wrapper.
    if let Some(answer) = vod_playlist_before_with_acquisition_start(
        state,
        session,
        query
            .acquisition_start_ms
            .filter(|_| query.native != Some(1)),
        initial_vod_deadline,
    )
    .await?
    {
        let (bytes, playlist_owner) = admitted_vod_publication(
            state,
            session,
            answer,
            "vod-playlist",
            None,
            initial_vod_deadline,
        )
        .await?;
        if query.native == Some(1) {
            let (context, file, owner) = session_file(state, session, playlist_deadline).await?;
            let context =
                exact_hls_context_before(state, session, context, &owner, playlist_deadline)
                    .await?;
            let deadline = response_publication_deadline_before(request_deadline);
            let response =
                playlist_response(master_playlist(&file, query.subtitle, &context).into_bytes());
            return complete_buffered_response_before(
                state,
                session,
                &owner,
                crate::transcode::MediaResponsePublication::generation_metadata("master-playlist"),
                true,
                response,
                deadline,
            )
            .await;
        }
        let response = playlist_response(bytes);
        return complete_buffered_response_before(
            state,
            session,
            &playlist_owner,
            crate::transcode::MediaResponsePublication::attempt_media(
                "playlist",
                Some("index.m3u8"),
            ),
            true,
            response,
            initial_vod_deadline,
        )
        .await;
    }
    if query.native != Some(1) {
        return video_playlist_local_before(
            state,
            session,
            "index.m3u8",
            playlist_deadline,
            request_deadline,
        )
        .await;
    }
    master_playlist_response_local_before(
        state,
        session,
        query,
        playlist_deadline,
        request_deadline,
    )
    .await
}

/// The multivariant playlist used by Apple clients for native subtitles and
/// HDR variant signaling.
///
/// It has a distinct path from the child media playlist so AVPlayer cannot
/// collapse the two resources when applying URL-query cache normalization.
pub async fn master_playlist_response(
    State(state): State<AppState>,
    AxPath(session): AxPath<String>,
    Query(query): Query<PlaylistQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (playlist_deadline, request_deadline) = playlist_request_deadlines(&state);
    if let Some(response) = relay_if_remote(
        &state,
        &session,
        RelayResource::Master {
            subtitle: query.subtitle,
            diagnostic: query.diagnostic.clone(),
        },
        RelayHeaders::from_http(&headers),
        request_deadline,
    )
    .await?
    {
        return Ok(response);
    }
    master_playlist_response_local_before(
        &state,
        &session,
        query,
        playlist_deadline,
        request_deadline,
    )
    .await
}

pub(super) async fn master_playlist_response_local_before(
    state: &AppState,
    session: &str,
    query: PlaylistQuery,
    playlist_deadline: Instant,
    request_deadline: Instant,
) -> Result<Response, ApiError> {
    native_master_local_before(
        state,
        session,
        query,
        None,
        playlist_deadline,
        request_deadline,
    )
    .await
}

async fn native_master_local_before(
    state: &AppState,
    session: &str,
    query: PlaylistQuery,
    prepared: Option<&PreparedSubtitleCatalog>,
    playlist_deadline: Instant,
    request_deadline: Instant,
) -> Result<Response, ApiError> {
    let split_master = |presentation, file: &MediaFile| match prepared {
        Some(catalog) => {
            let media = catalog
                .media(file)
                .ok_or("prepared subtitle catalog changed")?;
            render_split_master(presentation, media)
        }
        None => split_master_with_subtitles(presentation, file, query.subtitle, None),
    };
    if let Some(answer) = tokio::time::timeout_at(
        tokio::time::Instant::from_std(playlist_deadline),
        state
            .transcode
            .vod_continuous_master_before(session, playlist_deadline),
    )
    .await
    .map_err(|_| response_publication_timeout())?
    {
        let deadline = response_publication_deadline_before(request_deadline);
        let (bytes, owner) = admitted_vod_publication(
            state,
            session,
            answer,
            "continuous-master",
            Some("master.m3u8"),
            deadline,
        )
        .await?;
        let Some(bytes) = bytes else {
            authorize_attempt_status(
                state,
                session,
                &owner,
                "continuous-master",
                Some("master.m3u8"),
                deadline,
            )
            .await?;
            return Err(vod_resurrection_unavailable());
        };
        let mut file = state
            .transcode
            .vod_file_for_owner(&owner)
            .ok_or_else(vod_resurrection_unavailable)?;
        if prepared.is_none() && !owner.has_original_subtitle_catalog() {
            omit_unbound_downloaded_subtitles(&mut file);
        }
        let bytes = split_master(bytes, &file).map_err(ApiError::Internal)?;
        return complete_buffered_response_before(
            state,
            session,
            &owner,
            crate::transcode::MediaResponsePublication::attempt_media(
                "continuous-master",
                Some("master.m3u8"),
            ),
            true,
            playlist_response(bytes),
            deadline,
        )
        .await;
    }
    let (context, mut file, owner) = session_file(state, session, playlist_deadline).await?;
    if prepared.is_none() && !owner.has_original_subtitle_catalog() {
        omit_unbound_downloaded_subtitles(&mut file);
    }
    let native_split = if query.diagnostic.is_none() || !owner.allows_rolling_scalar() {
        state
            .transcode
            .native_split_master(session, playlist_deadline)
            .await
    } else {
        None
    };
    if native_split.is_none() && !owner.allows_rolling_scalar() {
        return Err(response_publication_timeout());
    }
    // The rolling writer attests the projected video init when it seals the
    // split. Its in-band HEVC entry intentionally omits the out-of-band
    // parameter sets required by the scalar copy's hvc1 declaration.
    let context = if !owner.allows_rolling_scalar()
        && native_split
            .as_ref()
            .is_some_and(|(ids, _)| ids.video_facts.is_some())
    {
        context
    } else {
        exact_hls_context_before(state, session, context, &owner, playlist_deadline).await?
    };
    let deadline = response_publication_deadline_before(request_deadline);
    if let Some((ids, audio_index)) = native_split {
        let presentation = native_split_presentation(&file, &context, &ids, audio_index);
        match split_master(presentation, &file) {
            Ok(bytes) => {
                return complete_buffered_response_before(
                    state,
                    session,
                    &owner,
                    crate::transcode::MediaResponsePublication::attempt_media(
                        "master-playlist",
                        Some("master.m3u8"),
                    ),
                    true,
                    playlist_response(bytes),
                    deadline,
                )
                .await
            }
            Err(error) if prepared.is_some() || !owner.allows_rolling_scalar() => {
                return Err(ApiError::Internal(error))
            }
            Err(error) => tracing::warn!(
                target: "plurxd::http::hls",
                session = %crate::transcode::session_log_id(session),
                %error,
                "native split master refused; serving the muxed master"
            ),
        }
    }
    // Apple's multivariant eligibility check rejects UHD Blu-ray-style HEVC
    // High-tier declarations before VideoToolbox sees bytes it can decode.
    // With no native text renditions, the wrapper buys this session nothing:
    // serve the same proven fMP4 media playlist from this capability URL. The
    // initialization-segment response translates the tier declaration into
    // the Apple eligibility envelope without changing the coded picture.
    // Bitmap/styled subtitles already use burn-in, so they do not depend on a
    // multivariant subtitle group.
    if prepared.is_none()
        && query.diagnostic.is_none()
        && should_serve_high_tier_media_playlist(&file, &context)
    {
        tracing::info!(
            target: "plurxd::http::hls",
            session = %crate::transcode::session_log_id(session),
            codecs = %context.codecs,
            "serving high-tier HEVC through the direct media-playlist envelope"
        );
        return video_playlist_local_before(
            state,
            session,
            "master.m3u8",
            playlist_deadline,
            request_deadline,
        )
        .await;
    }
    let master = if let Some(catalog) = prepared {
        let media = catalog
            .media(&file)
            .ok_or(ApiError::NotFound("prepared subtitles"))?;
        prepared_subtitle_master(
            &file,
            &context,
            &media,
            query.acquisition_start_ms.filter(|_| owner.is_scalar_vod()),
        )
    } else {
        master_playlist_diagnostic(&file, query.subtitle, &context, query.diagnostic.as_deref())
    };
    let response = playlist_response(master.into_bytes());
    complete_buffered_response_before(
        state,
        session,
        &owner,
        crate::transcode::MediaResponsePublication::generation_metadata("master-playlist"),
        true,
        response,
        deadline,
    )
    .await
}

fn omit_unbound_downloaded_subtitles(file: &mut MediaFile) {
    // A recovered ordinary master has no witness for its predecessor's
    // downloaded ordinals. Embedded streams still belong to the exact source.
    file.subtitle_streams.truncate(
        file.subtitle_streams
            .len()
            .saturating_sub(file.downloaded_subtitles.len()),
    );
    file.downloaded_subtitles.clear();
}

async fn prepared_master_playlist_response_local_before(
    state: &AppState,
    session: &str,
    acquisition_start_ms: Option<i64>,
    playlist_deadline: Instant,
    request_deadline: Instant,
) -> Result<Response, ApiError> {
    let route = prepared_playlist_route(state, session, playlist_deadline).await?;
    let stored_response = serde_json::from_str::<serde_json::Value>(&route.response_json).ok();
    let shape = stored_response
        .as_ref()
        .and_then(|response| response.get(PREPARED_PLAYLIST_SHAPE_FIELD))
        .and_then(serde_json::Value::as_str);
    if shape == Some(PREPARED_SUBTITLE_SHAPE) {
        // All actions for this shape carry an anchor. An older ingress can
        // erase it during negotiation; refuse before issuing a video child.
        let acquisition_start_ms =
            Some(acquisition_start_ms.filter(|ms| *ms >= 0).ok_or_else(|| {
                ApiError::ServiceUnavailable("prepared acquisition point unavailable".into())
            })?);
        let catalog =
            prepared_subtitle_catalog(stored_response.as_ref().expect("shape read above"))?;
        return native_master_local_before(
            state,
            session,
            PlaylistQuery {
                acquisition_start_ms,
                ..Default::default()
            },
            Some(&catalog),
            playlist_deadline,
            request_deadline,
        )
        .await;
    }
    if shape != Some(PREPARED_SINGLE_VARIANT_SHAPE) {
        return Err(ApiError::NotFound("prepared playlist"));
    }
    let (context, file, owner) = session_file(state, session, playlist_deadline).await?;
    if !owner.is_scalar_vod() {
        return Err(ApiError::NotFound("prepared playlist"));
    }
    let deadline = response_publication_deadline_before(request_deadline);
    let response = playlist_response(
        prepared_single_variant_master(&file, &context, owner.prepared_frame_rate()).into_bytes(),
    );
    complete_buffered_response_before(
        state,
        session,
        &owner,
        crate::transcode::MediaResponsePublication::generation_metadata("master-playlist"),
        true,
        response,
        deadline,
    )
    .await
}

fn prepared_subtitle_catalog(
    response: &serde_json::Value,
) -> Result<PreparedSubtitleCatalog, ApiError> {
    if response
        .get(PREPARED_PLAYLIST_SHAPE_FIELD)
        .and_then(serde_json::Value::as_str)
        != Some(PREPARED_SUBTITLE_SHAPE)
    {
        return Err(ApiError::NotFound("prepared subtitles"));
    }
    response
        .get(PREPARED_SUBTITLE_CATALOG_FIELD)
        .and_then(|catalog| serde_json::from_value(catalog.clone()).ok())
        .ok_or(ApiError::NotFound("prepared subtitles"))
}

pub(super) async fn prepared_catalog_for_subtitle_object(
    state: &AppState,
    session: &str,
    deadline: Instant,
) -> Result<PreparedSubtitleCatalog, ApiError> {
    let route = prepared_playlist_route(state, session, deadline).await?;
    let response = serde_json::from_str(&route.response_json)
        .map_err(|_| ApiError::NotFound("prepared subtitles"))?;
    prepared_subtitle_catalog(&response)
}

async fn prepared_playlist_route(
    state: &AppState,
    session: &str,
    playlist_deadline: Instant,
) -> Result<MediaSessionRoute, ApiError> {
    let route = match state
        .media_sessions
        .media_route_resolution_before(session, &state.node_id, playlist_deadline)
        .await?
    {
        DurableRouteResolution::ActiveLocal(route) => route,
        DurableRouteResolution::Absent => return Err(ApiError::NotFound("prepared playlist")),
        DurableRouteResolution::ActiveRemote(_) => return Err(media_owner_transition()),
        DurableRouteResolution::OwnerTransition(route) => {
            return Err(owner_transition_answer(&route))
        }
        DurableRouteResolution::Terminal(_) => return Err(media_session_ended()),
    };
    Ok(route)
}

/// Older ingress releases do not recognize this path. A relay must carry
/// the offset to an owner that supports this resource or refuse the fetch.
pub async fn prepared_video_playlist(
    State(state): State<AppState>,
    AxPath(session): AxPath<String>,
    Query(query): Query<PlaylistQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let ms = query
        .acquisition_start_ms
        .filter(|ms| *ms >= 0)
        .ok_or(ApiError::NotFound("prepared video"))?;
    let (playlist_deadline, request_deadline) = playlist_request_deadlines(&state);
    if let Some(response) = relay_if_remote(
        &state,
        &session,
        RelayResource::Segment {
            segment: format!(
                "{}{ms}.m3u8",
                crate::media_sessions::PREPARED_VIDEO_RELAY_PREFIX
            ),
        },
        RelayHeaders::from_http(&headers),
        request_deadline,
    )
    .await?
    {
        return Ok(response);
    }
    prepared_video_playlist_local_before(&state, &session, ms, playlist_deadline, request_deadline)
        .await
}

pub(super) async fn prepared_video_playlist_local_before(
    state: &AppState,
    session: &str,
    ms: i64,
    playlist_deadline: Instant,
    request_deadline: Instant,
) -> Result<Response, ApiError> {
    let route = prepared_playlist_route(state, session, playlist_deadline).await?;
    let response: serde_json::Value = serde_json::from_str(&route.response_json)
        .map_err(|_| ApiError::NotFound("prepared video"))?;
    let catalog =
        prepared_subtitle_catalog(&response).map_err(|_| ApiError::NotFound("prepared video"))?;
    let initial_deadline = response_publication_deadline_before(request_deadline);
    let (publication, deadline) = match vod_playlist_before_with_acquisition_start(
        state,
        session,
        Some(ms),
        initial_deadline,
    )
    .await?
    {
        Some(publication) => (publication, initial_deadline),
        None => {
            // AVPlayer may keep the master across idle eviction. Recover this
            // exact durable session just as an ordinary media child would.
            match vod_resurrected_before(state, session, playlist_deadline).await {
                VodResurrection::Absent => return Err(ApiError::NotFound("prepared video")),
                VodResurrection::Ended => return Err(media_session_ended()),
                VodResurrection::OwnerLost(resume) => return Err(media_owner_lost(resume)),
                VodResurrection::Unrestorable(resume) => {
                    return Err(media_session_unrestorable(resume))
                }
                VodResurrection::Unavailable => return Err(vod_resurrection_unavailable()),
                VodResurrection::Resurrected => {}
            }
            let publication = vod_playlist_before_with_acquisition_start(
                state,
                session,
                Some(ms),
                playlist_deadline,
            )
            .await?
            .ok_or_else(vod_resurrection_unavailable)?;
            (
                publication,
                response_publication_deadline_before(request_deadline),
            )
        }
    };
    if !publication.owner.is_scalar_vod()
        || !state
            .transcode
            .vod_file_for_owner(&publication.owner)
            .as_ref()
            .is_some_and(|file| catalog.matches_file(file))
    {
        authorize_attempt_status(
            state,
            session,
            &publication.owner,
            "vod-playlist",
            Some("prepared-video.m3u8"),
            deadline,
        )
        .await?;
        return Err(ApiError::NotFound("prepared video"));
    }
    let (bytes, owner) = admitted_vod_publication(
        state,
        session,
        publication,
        "vod-playlist",
        Some("prepared-video.m3u8"),
        deadline,
    )
    .await?;
    complete_buffered_response_before(
        state,
        session,
        &owner,
        crate::transcode::MediaResponsePublication::attempt_media(
            "playlist",
            Some("prepared-video.m3u8"),
        ),
        true,
        playlist_response(bytes),
        deadline,
    )
    .await
}

/// Translate a session's own verdict into the response the client acts on.
///
/// Every one of these used to be `ApiError::NotFound("transcode session")` — a
/// bare 404 that hls.js escalates to a fatal `levelLoadError` whatever caused
/// it, so a session still inside the server's startup recovery was reported to
/// the viewer as permanently broken and a session that had genuinely failed
/// was reported as nothing at all. The status separates the three cases the
/// client can actually act on differently, and the typed body carries the
/// reason a person can read.
///
/// - 404: the session is gone. Re-open, or accept that it is over.
/// - 503: still starting. **Retryable**, and hls.js's own level-load retry is
///   the right response — the stream is being built right now.
/// - 502: the producer or the session failed. Terminal; report it.
pub(super) fn playlist_error(session: &str, err: PlaylistError) -> ApiError {
    let status = match &err {
        PlaylistError::SessionGone => StatusCode::NOT_FOUND,
        PlaylistError::StartupTimedOut(_) => StatusCode::SERVICE_UNAVAILABLE,
        PlaylistError::ProducerExited(_)
        | PlaylistError::ProducerEnded(_)
        | PlaylistError::SessionFailed(_)
        | PlaylistError::InsufficientCapacity(_) => StatusCode::BAD_GATEWAY,
    };
    tracing::warn!(
        target: "plurxd::http::hls",
        session = %crate::transcode::session_log_id(session),
        code = err.code(),
        retryable = err.retryable(),
        "HLS playlist request refused: {}",
        err.message()
    );
    ApiError::typed(status, err.code(), err.message())
}

pub(super) async fn admitted_playlist_error(
    state: &AppState,
    session: &str,
    err: crate::transcode::PlaylistPublicationError,
    deadline: Instant,
) -> Result<ApiError, ()> {
    if let Some(owner) = err.owner.as_ref() {
        fence::note_response_owner(owner);
        let authorized = with_authority_recovery(state, session, deadline, || async {
            match state
                .transcode
                .authorize_playlist_error_publication(session, owner, &err.error, deadline)
                .await
            {
                Err(
                    rejection
                    @ crate::transcode::MediaResponsePublicationRejection::AuthorityLost {
                        ..
                    },
                ) => Err(RawPublicationError::Rejected(rejection)),
                other => Ok(other),
            }
        })
        .await;
        let authorized = match authorized {
            Ok(authorized) => authorized,
            // Lost authority and did not get it back inside the wait.
            Err(fenced) => return Ok(fenced),
        };
        match authorized {
            Ok(()) => {}
            // `with_authority_recovery` resolves every authority loss itself.
            Err(crate::transcode::MediaResponsePublicationRejection::AuthorityLost { .. }) => {
                return Ok(serving_fenced_error());
            }
            Err(crate::transcode::MediaResponsePublicationRejection::StateChanged) => {
                // The same generation changed attempt/publication/decision
                // state during admission. Re-resolve instead of relabeling a
                // live producer as an anonymous fatal 404.
                return Err(());
            }
            Err(crate::transcode::MediaResponsePublicationRejection::OwnerGone) => {
                return Ok(response_publication_rejection_before(
                    state,
                    session,
                    crate::transcode::MediaResponsePublicationRejection::OwnerGone,
                    deadline,
                )
                .await);
            }
            Err(crate::transcode::MediaResponsePublicationRejection::ProducerEnded(reason)) => {
                return Ok(playlist_error(
                    session,
                    PlaylistError::ProducerEnded(reason),
                ));
            }
        }
    }
    Ok(playlist_error(session, err.error))
}

/// The video rendition referenced by the native-subtitle HLS master.
pub async fn video_playlist(
    State(state): State<AppState>,
    AxPath(session): AxPath<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (playlist_deadline, request_deadline) = playlist_request_deadlines(&state);
    if let Some(response) = relay_if_remote(
        &state,
        &session,
        RelayResource::VideoPlaylist,
        RelayHeaders::from_http(&headers),
        request_deadline,
    )
    .await?
    {
        return Ok(response);
    }
    video_playlist_local_before(
        &state,
        &session,
        "video.m3u8",
        playlist_deadline,
        request_deadline,
    )
    .await
}

pub(super) async fn video_playlist_local_before(
    state: &AppState,
    session: &str,
    object_name: &'static str,
    playlist_deadline: Instant,
    request_deadline: Instant,
) -> Result<Response, ApiError> {
    let initial_vod_deadline = response_publication_deadline_before(request_deadline);
    if let Some(answer) = vod_playlist_before(state, session, initial_vod_deadline).await? {
        let (bytes, owner) = admitted_vod_publication(
            state,
            session,
            answer,
            "vod-video-playlist",
            None,
            initial_vod_deadline,
        )
        .await?;
        let response = playlist_response(bytes);
        return complete_buffered_response_before(
            state,
            session,
            &owner,
            crate::transcode::MediaResponsePublication::attempt_media(
                "playlist",
                Some(object_name),
            ),
            true,
            response,
            initial_vod_deadline,
        )
        .await;
    }
    let mut publication_deadline = None;
    for reclassification in 0..=2 {
        match state
            .transcode
            .playlist_with_owner_before(session, playlist_deadline)
            .await
        {
            Ok((bytes, owner)) => {
                let response_deadline = *publication_deadline
                    .get_or_insert_with(|| response_publication_deadline_before(request_deadline));
                if !owner.allows_rolling_scalar() {
                    authorize_attempt_status(
                        state,
                        session,
                        &owner,
                        "playlist",
                        Some(object_name),
                        response_deadline,
                    )
                    .await?;
                    return Err(ApiError::NotFound("Rolling HLS media playlist"));
                }
                let response = playlist_response(bytes);
                let result = complete_buffered_response_before(
                    state,
                    session,
                    &owner,
                    crate::transcode::MediaResponsePublication::attempt_media(
                        "playlist",
                        Some(object_name),
                    ),
                    true,
                    response,
                    response_deadline,
                )
                .await;
                match result {
                    Err(error)
                        if response_publication_state_changed(&error)
                            && reclassification < 2
                            && tokio::time::Instant::now().into_std() < response_deadline =>
                    {
                        continue;
                    }
                    result => return result,
                }
            }
            Err(err) if matches!(&err.error, PlaylistError::SessionGone) => {
                match vod_resurrected_before(state, session, playlist_deadline).await {
                    VodResurrection::Absent => return Err(playlist_error(session, err.error)),
                    VodResurrection::Ended => return Err(media_session_ended()),
                    VodResurrection::OwnerLost(resume) => return Err(media_owner_lost(resume)),
                    VodResurrection::Unrestorable(resume) => {
                        return Err(media_session_unrestorable(resume))
                    }
                    VodResurrection::Unavailable => return Err(vod_resurrection_unavailable()),
                    VodResurrection::Resurrected => {}
                }
                let answer = tokio::time::timeout_at(
                    tokio::time::Instant::from_std(playlist_deadline),
                    state.transcode.vod_playlist(session),
                )
                .await
                .map_err(|_| vod_resurrection_unavailable())?
                .ok_or_else(vod_resurrection_unavailable)?;
                let response_deadline = *publication_deadline
                    .get_or_insert_with(|| response_publication_deadline_before(request_deadline));
                let (bytes, owner) = admitted_vod_publication(
                    state,
                    session,
                    answer,
                    "vod-video-playlist",
                    None,
                    response_deadline,
                )
                .await?;
                let response = playlist_response(bytes);
                return complete_buffered_response_before(
                    state,
                    session,
                    &owner,
                    crate::transcode::MediaResponsePublication::attempt_media(
                        "playlist",
                        Some(object_name),
                    ),
                    true,
                    response,
                    response_deadline,
                )
                .await;
            }
            Err(err) => match admitted_playlist_error(
                state,
                session,
                err,
                *publication_deadline
                    .get_or_insert_with(|| response_publication_deadline_before(request_deadline)),
            )
            .await
            {
                Ok(error) => return Err(error),
                Err(())
                    if reclassification < 2
                        && tokio::time::Instant::now().into_std()
                            < publication_deadline.expect("publication deadline initialized") =>
                {
                    continue;
                }
                Err(()) => {
                    return Err(ApiError::typed(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "playlist_state_changed",
                        "the stream changed state while the playlist response was prepared; retry shortly",
                    ));
                }
            },
        }
    }
    unreachable!("bounded playlist reclassification loop returns on every terminal branch")
}
