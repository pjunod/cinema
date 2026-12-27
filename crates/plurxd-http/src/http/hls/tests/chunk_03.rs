
#[tokio::test]
async fn repeated_seeks_with_old_buffers_remain_accepted_at_the_control_endpoint() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, _session_id, route) = staging_fixture(dir.path()).await;
    let mut request = control_request(route.incarnation_id.clone());
    request.position_ms = 10_000;
    request.buffered_from_ms = Some(8_000);
    request.buffered_through_ms = 24_000;
    let (status, _) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let seeks = [
        (10_000, Some(8_000), 24_000, 600_000),
        (600_000, Some(598_000), 620_000, 10_000),
        // Retained incident: the requested landing and media clock
        // disagreed; that evidence must still reach the control actor.
        (797_711, Some(797_711), 809_211, 729_643),
        (797_711, None, 797_711, 729_643),
    ];
    for (index, (position, from, through, target)) in seeks.into_iter().cycle().take(24).enumerate()
    {
        // Honor the real exchange cadence rather than bypassing the
        // handler/actor boundary that the previous seek-storm test missed.
        tokio::time::sleep(std::time::Duration::from_millis(260)).await;
        let sequence = index as u64 + 2;
        request.sequence = sequence;
        request.position_ms = position;
        request.buffered_from_ms = from;
        request.buffered_through_ms = through;
        request.render_state = crate::playback_control::RenderState::Seeking;
        request.seek_target_ms = Some(target);
        let (status, body) = control_body(
            control_local_inner(
                &fixture.state,
                &route,
                request.clone(),
                unix_ms().saturating_add(4_000),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "sequence {sequence}: {body}");
        assert_eq!(body["accepted_sequence"], sequence);
        assert_eq!(body["delivery"]["client_runway_ms"], 0);
    }
    tokio::time::sleep(std::time::Duration::from_millis(260)).await;
    request.sequence += 1;
    request.position_ms = 729_643;
    request.buffered_from_ms = Some(729_643);
    request.buffered_through_ms = 749_643;
    request.render_state = crate::playback_control::RenderState::Rendering;
    request.seek_target_ms = None;
    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request,
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "settled playback: {body}");
    assert_eq!(body["accepted_sequence"], 26);
    assert_eq!(body["delivery"]["client_runway_ms"], 20_000);
}

/// M6 §3.4's acceptance, stated in the handoff: *"with a test client
/// reporting `dual_player_preparation: true` on a resolution-and-delivery-
/// method change with headroom, the ledger holds a staged successor and
/// the pointer still names the predecessor."*
///
/// Both halves matter and the second is the one that would go wrong
/// quietly. `activate_media_session` — the call every other durable
/// successor in this codebase goes through — reaps the predecessor and
/// advances the pointer unconditionally, so a preparation built on it
/// would retire the stream the viewer is still watching. This asserts the
/// pointer is untouched, which is what says `prepare_media_session` is the
/// entry point actually being used.
#[tokio::test]
async fn a_prepared_transition_stages_a_successor_and_leaves_the_pointer_alone() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;

    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;

    let staged = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger read")
        .expect("a successor is staged");
    assert_eq!(
        staged.expected_predecessor_incarnation_id, route.incarnation_id,
        "the commit CAS is fenced on the generation that was current when it staged"
    );
    assert_ne!(staged.staged_incarnation_id, route.incarnation_id);

    assert_eq!(
        fixture
            .state
            .store
            .media_session_route_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("route while staged")
            .expect("the playback still has a pointer")
            .incarnation_id,
        route.incarnation_id,
        "staging must not advance the pointer — `activate_media_session` would have",
    );
}

/// A surviving prepared route describes the real engine behind it. The
/// production path attaches that VOD worker before actor publication; the
/// metadata-only test helper exercises the payload construction itself.
#[tokio::test]
async fn a_prepared_successor_publishes_the_vod_engine_identity() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;

    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;

    let staged = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger read")
        .expect("a successor is staged");
    let published = fixture
        .state
        .store
        .media_session_route_by_incarnation(&staged.staged_incarnation_id)
        .await
        .expect("staged route read")
        .expect("the staged successor has a durable route");
    let response: serde_json::Value =
        serde_json::from_str(&published.response_json).expect("the published start response");

    assert_eq!(
        response["encoder"], "vod",
        "a successor that survived reserve-and-prime must not identify itself as metadata"
    );
}

/// M6 §3.4c's acceptance at the actual control seam. The stage happens
/// outside the exchange that requested it; the next exchange reads the
/// durable row, has the same owner-local slot authorize it, and returns a
/// transaction whose identity survives an exact replay.
#[tokio::test]
async fn a_staged_successor_is_announced_without_moving_the_pointer_and_replays_exactly() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    fixture
        .state
        .transcode
        .vod_for_test()
        .install_http_test_session(&session_id, staged_source_file(), dir.path())
        .await;
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let staged = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger read")
        .expect("a successor is staged");
    let staged_route = fixture
        .state
        .store
        .media_session_route_by_incarnation(&staged.staged_incarnation_id)
        .await
        .expect("staged route read")
        .expect("the ledger names a route");

    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec!["prepare_replacement".to_owned()]);
    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let first = serde_json::from_value::<crate::playback_control::ControlResponseV1>(body)
        .expect("control response");
    assert_eq!(
        first.delivery.presentation, "vod",
        "the acceptance must run through the engine public sessions use",
    );
    let crate::playback_control::ControlAction::Prepare {
        action_id,
        session_id: announced_session_id,
        playlist_url,
        control,
        media_origin_ms,
        effective_selection,
        ..
    } = &first.action
    else {
        panic!("the next exchange must announce the staged successor");
    };
    assert!(uuid::Uuid::parse_str(action_id).is_ok());
    assert_eq!(announced_session_id, &staged_route.session_id);
    assert_eq!(media_origin_ms, &staged_route.media_origin_ms);
    let start = control_start_response(&staged_route).expect("staged response");
    assert_eq!(
        control.as_deref(),
        start.control.as_ref(),
        "the next reporter must use the staged successor's own control identity"
    );
    let recipe = serde_json::from_str::<RemoteStartRequest>(&staged_route.recipe_json)
        .expect("staged recipe");
    assert_eq!(playlist_url, &start.playlist_url);
    assert_eq!(
        effective_selection.as_ref(),
        &crate::media_sessions::effective_selection_from_recipe(
            &recipe,
            start.height,
            start.delivered_dynamic_range,
        ),
    );
    assert_eq!(
        fixture
            .state
            .store
            .media_session_route_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("current route")
            .expect("the predecessor remains current")
            .incarnation_id,
        route.incarnation_id,
        "announcing a preparation must not advance the pointer",
    );

    let (status, replay_body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let replay = serde_json::from_value::<crate::playback_control::ControlResponseV1>(replay_body)
        .expect("exact replay response");
    assert_eq!(
        replay.action.without_advisory_deadline(),
        first.action.without_advisory_deadline()
    );
    assert_eq!(replay.accepted_sequence, first.accepted_sequence);

    let mut replay_request = request;
    replay_request.supported_actions = None;
    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            replay_request,
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "stale_control");
}

#[tokio::test]
async fn a_local_prepare_declines_and_aborts_an_unsafe_durable_playlist_url() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    let gate = fixture
        .state
        .transcode
        .session_preparation_gate(&session_id)
        .await
        .expect("live predecessor gate");
    let staged_incarnation_id = uuid::Uuid::new_v4().to_string();
    let staged_session_id = uuid::Uuid::new_v4().to_string();
    let mut staged_request = staged_candidate_request();
    staged_request.file_id = fixture.file_id();
    staged_request.request_id = Some(staged_incarnation_id.clone());
    let response = StartResponse {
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
        session_id: staged_session_id.clone(),
        playlist_url: format!("//attacker.invalid/{staged_session_id}/index.m3u8"),
        duration_ms: Some(6_000_000),
        start_seconds: 0.0,
        media_origin_ms: Some(0),
        height: 1080,
        encoder: "staged".to_owned(),
        vod: true,
        startup_seek_ready_ms: None,
        ladder: Vec::new(),
        prior_kbps: None,
        delivered_dynamic_range: Some("sdr".to_owned()),
        delivered_dolby_vision_profile: None,
        delivered_hdr10plus: None,
        control: crate::playback_control::ControlBootstrap::new(
            &staged_session_id,
            &staged_incarnation_id,
            1,
            crate::playback_control::VOD_LEASE_TIMEOUT_MS,
        ),
        plan_notes: Vec::new(),
    };
    let now_ms = unix_ms();
    let preparation = plurx_core::domain::MediaSessionPreparation {
        quality_cancellation_key: None,
        expected_desired_revision: None,
        incarnation_id: staged_incarnation_id.clone(),
        session_id: staged_session_id,
        principal: route.principal.clone(),
        playback_id: route.playback_id.clone(),
        expected_predecessor_incarnation_id: route.incarnation_id.clone(),
        expected_predecessor_owner_node_id: route.owner_node_id.clone(),
        expected_predecessor_owner_epoch: route.owner_epoch,
        request_fingerprint: staged_request.durable_intent_fingerprint(&route.principal),
        owner_node_id: fixture.state.node_id.clone(),
        recipe_json: serde_json::to_string(&RemoteStartRequest {
            retained_output: None,
            retained_output_receiver: None,
            candidate_catalog: None,
            candidate_id: None,
            presentation_target: None,
            decoder_caps: None,
            protocol_version: crate::media_pool::PROTOCOL_VERSION,
            incarnation_id: staged_incarnation_id,
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: route
                    .principal
                    .local_user_id()
                    .expect("local test principal"),
            },
            source_size: 1,
            source_mtime: 1,
            typeless_playlist: false,
            library_channel: None,
            request: staged_request,
        })
        .expect("recipe"),
        response_json: serde_json::to_string(&response).expect("response"),
        media_origin_ms: 0,
        now_ms,
        deadline_ms: now_ms.saturating_add(30_000),
    };
    let executor = crate::playback_control::PreparationExecutor::new(
        Arc::clone(&fixture.state.store),
        gate,
        route.principal.clone(),
        route.playback_id.clone(),
        route.owner_node_id.clone(),
        route.owner_epoch,
    );
    assert!(executor
        .stage(&preparation)
        .await
        .expect("stage hostile row"));

    let staged_incarnation_id = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger read")
        .expect("the hostile row is staged")
        .staged_incarnation_id;

    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec!["prepare_replacement".to_owned()]);
    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request,
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    // Never offered, and declined on this exchange rather than answered 503:
    // the durable row cannot change, so a 503 held the client for its whole
    // offer bound before it reopened.
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["action"]["type"], "none");
    assert_eq!(body["delivery"]["preparation"], "none");
    assert!(fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger after decline")
        .is_none());
    let aborted = fixture
        .state
        .store
        .media_session_route_by_incarnation(&staged_incarnation_id)
        .await
        .expect("aborted successor route")
        .expect("the aborted successor remains readable");
    assert_eq!(aborted.state, "ended");
    let current = fixture
        .state
        .store
        .media_session_route_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("current route")
        .expect("the incumbent stays current");
    assert_eq!(current.incarnation_id, route.incarnation_id);
}

#[tokio::test]
async fn a_transient_staged_read_failure_does_not_advance_or_rotate_the_action() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    fixture
        .state
        .transcode
        .vod_for_test()
        .install_http_test_session(&session_id, staged_source_file(), dir.path())
        .await;
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec!["prepare_replacement".to_owned()]);
    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let first = serde_json::from_value::<crate::playback_control::ControlResponseV1>(body)
        .expect("first response");
    assert!(matches!(
        first.action,
        crate::playback_control::ControlAction::Prepare { .. }
    ));

    fail_next_staged_read(&fixture.state, &route.incarnation_id);
    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let replay = serde_json::from_value::<crate::playback_control::ControlResponseV1>(body)
        .expect("cached exact replay");
    assert_eq!(replay.accepted_sequence, first.accepted_sequence);
    assert_eq!(
        replay.action.without_advisory_deadline(),
        first.action.without_advisory_deadline()
    );

    tokio::time::sleep(std::time::Duration::from_millis(260)).await;
    request.sequence = 2;
    fail_next_staged_read(&fixture.state, &route.incarnation_id);
    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["code"], "control_unavailable");

    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request,
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let recovered = serde_json::from_value::<crate::playback_control::ControlResponseV1>(body)
        .expect("recovered response");
    assert_eq!(recovered.accepted_sequence, 2);
    assert_eq!(
        recovered.action.without_advisory_deadline(),
        first.action.without_advisory_deadline()
    );
}

#[tokio::test]
async fn a_client_without_prepare_vocabulary_skips_the_staged_store_read() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    fixture
        .state
        .transcode
        .vod_for_test()
        .install_http_test_session(&session_id, staged_source_file(), dir.path())
        .await;
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;

    let mut request = control_request(route.incarnation_id.clone());
    fail_next_staged_read(&fixture.state, &route.incarnation_id);
    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let passive = serde_json::from_value::<crate::playback_control::ControlResponseV1>(body)
        .expect("passive response");
    assert_eq!(passive.action, crate::playback_control::ControlAction::None);

    tokio::time::sleep(std::time::Duration::from_millis(260)).await;
    request.sequence = 2;
    request.supported_actions = Some(vec!["prepare_replacement".to_owned()]);
    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["code"], "control_unavailable");

    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request,
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let prepared = serde_json::from_value::<crate::playback_control::ControlResponseV1>(body)
        .expect("prepared response");
    assert!(matches!(
        prepared.action,
        crate::playback_control::ControlAction::Prepare { .. }
    ));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn accepted_apple_quality_handoff_pins_fitted_copy_without_reopen_fields() {
    use crate::playback_control::{
        ClientPlatform, ClientSelection, CodecPolicy, DynamicCapabilities,
        DynamicRangePolicy, QualitySelection, SubtitleMode,
        SubtitleSelection,
    };

    for enabled in [true, false] {
        let dir = crate::test_tempdir().expect("prepared refit fixture");
        let playback_id = unique_playback_id("prepared-refit");
        let (fixture, session_id, route) =
            staging_fixture_for_playback(dir.path(), &playback_id).await;
        let source = staging_source(&fixture).await;
        let fitted_digest =
            crate::source_probe::seed_preparation_refit(&fixture.store, &source).await;
        fixture
            .store
            .put_setting(
                plurx_core::store::keys::DV_REFIT_APPLE,
                if enabled { "true" } else { "false" },
            )
            .await
            .expect("Apple refit setting");

        let mut recipe = staged_predecessor_recipe(&route);
        recipe.request.file_id = source.id;
        recipe.request.playback_id = playback_id.clone();
        recipe.request.kind = crate::transcode::SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: true,
            convert_dolby_vision: true,
            dual_layer_as_copied: false,
        };
        recipe.request.automatic = true;
        let delivered = crate::transcode::effective_selection_from_request(&recipe.request, 2160, None);
        let selection = ClientSelection {
            quality: QualitySelection::Original,
            audio_track: None,
            subtitle: SubtitleSelection {
                mode: SubtitleMode::Off,
                track: None,
            },
            // Copy to copy is not a rung (the same source bytes), so the
            // accepted handoff is an audio-offset change on the fitted copy.
            audio_offset_ms: 250,
            codec: CodecPolicy::Auto,
            dynamic_range: DynamicRangePolicy::Auto,
        };
        process_preparation_candidate(
            fixture.state.clone(),
            PendingCandidateGuard::begin(&playback_id, &selection.desired().digest()),
            PreparationCandidateInputs {
                accepted_observation: None,
                session_id,
                route: route.clone(),
                recipe,
                planning_caps: None,
                planning_overrides: None,
                selection,
                observed_download_bps: Some(100_000_000),
                delivered,
                delivered_bps: Some(10_000_000),
                capabilities: Some(DynamicCapabilities {
                    presentation_target: None,
                    decoder_caps: None,
                    platform: ClientPlatform::Apple,
                    max_height: 2160,
                    codecs: vec![CodecPolicy::Hevc],
                    dynamic_ranges: vec![DynamicRangePolicy::DolbyVision],
                    dual_player_preparation: true,
                }),
                platform: ClientPlatform::Apple,
                purpose: PreparationPurpose::SelectionChange,
                accepted_film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            },
        )
        .await;

        let staged = fixture
            .store
            .staged_media_session_for_playback(&route.principal, &playback_id)
            .await
            .expect("ledger read")
            .expect("Apple quality handoff staged");
        let staged_route = fixture
            .store
            .media_session_route_by_incarnation(&staged.staged_incarnation_id)
            .await
            .expect("staged route read")
            .expect("the ledger names a successor route");
        let response: serde_json::Value =
            serde_json::from_str(&staged_route.response_json).expect("Apple response");
        assert!(response.get(PREPARED_PLAYLIST_SHAPE_FIELD).is_none());
        assert_eq!(
            response["playlist_url"],
            format!("/api/v1/hls/{}/index.m3u8", staged_route.session_id),
        );
        let staged: RemoteStartRequest =
            serde_json::from_str(&staged_route.recipe_json).expect("durable successor recipe");
        let request = staged.request;
        assert!(matches!(
            request.kind,
            crate::transcode::SessionKind::Copy {
                convert_dolby_vision: true,
                ..
            }
        ));
        assert_eq!(
            request.dv_refit_digest.as_deref(),
            enabled.then_some(fitted_digest.as_str())
        );
        assert!(request.previous_session_id.is_none());
        assert!(request.reopen_reason.is_none());
        assert!(request.control_sequence.is_none());
    }
}

#[tokio::test]
async fn prepared_subtitle_master_preserves_stored_selection_and_acquisition() {
    use plurx_core::domain::{DownloadedSubtitle, SubtitleTranscription};
    let dir = crate::test_tempdir().expect("native subtitle preparation");
    let (fixture, session_id, mut route) = staging_fixture(dir.path()).await;
    let mut source = staging_source(&fixture).await;
    let caption = DownloadedSubtitle {
        source_size: source.size,
        source_mtime: source.mtime,
        provider_file_id: 0,
        transcription: Some(SubtitleTranscription {
            audio_index: 0,
            artifact_key: "a".repeat(64),
            model_sha256: "c".repeat(64),
            pipeline_digest: "d".repeat(64),
            adapter: "whisper.cpp".into(),
            generated_at_ms: 1,
            execution: None,
            progressive_asset_id: None,
        }),
        text_translation: None,
        language: "en".into(),
        title: "Generated text".into(),
        hearing_impaired: false,
        forced: false,
        vtt: "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nSelected\n".into(),
    };
    assert!(predecessor_has_native_master(
        &format!("/api/v1/hls/{session_id}/index.m3u8?native=1&subtitle=2"),
        &session_id
    ));
    assert!(!predecessor_has_native_master(
        &format!("/api/v1/hls/{session_id}/index.m3u8?native=2"),
        &session_id
    ));
    assert!(!predecessor_has_native_master(
        "/api/v1/hls/other/index.m3u8?native=1",
        &session_id
    ));
    let original_index = source.subtitle_streams.len();
    fixture
        .store
        .upsert_file(
            source.item_id,
            source.path.to_str().expect("UTF-8 staging source path"),
            source.size,
            source.mtime,
            &plurx_core::domain::ProbeResult {
                duration_ms: source.duration_ms,
                raw_json: Some("{}".into()),
                ..Default::default()
            },
        )
        .await
        .expect("persist the probed staging source");
    assert!(fixture
        .store
        .add_downloaded_subtitle(source.id, &caption)
        .await
        .expect("insert the saved transcription"));
    source = staging_source(&fixture).await;
    install_vod_http_session(&fixture, dir.path(), &session_id).await;
    let mut start = control_start_response(&route).expect("predecessor HLS start response");
    start.playlist_url = format!("/api/v1/hls/{session_id}/master.m3u8?subtitle={original_index}");
    route.response_json = serde_json::to_string(&start)
        .expect("encode the predecessor HLS start response");

    let mut candidate = staged_candidate_request();
    candidate.file_id = source.id;
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &candidate,
        Some(&source),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let staged = fixture
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("read the staged playback session")
        .expect("a native successor");
    assert_eq!(
        fixture
            .store
            .media_session_route_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("read the active playback route")
            .expect("predecessor remains the active route")
            .incarnation_id,
        route.incarnation_id
    );
    let successor = fixture
        .store
        .media_session_route_by_incarnation(&staged.staged_incarnation_id)
        .await
        .expect("look up the staged incarnation")
        .expect("route for the staged incarnation");
    assert_eq!(
        control_start_response(&successor).expect("successor HLS start response").playlist_url,
        format!("/api/v1/hls/{}/index.m3u8?native=2&acquisition_start_ms={STAGED_ACCEPTED_FILM_TIME_MS}", successor.session_id)
    );
    // Only a durable recipe exists here. The fixture contains no
    // playable video, so ordinary recovery must fail retryably.
    let missing = prepared_video_playlist(
        State(fixture.state.clone()),
        AxPath(successor.session_id.clone()),
        Query(PlaylistQuery {
            acquisition_start_ms: Some(1_125),
            ..Default::default()
        }),
        HeaderMap::new(),
    )
    .await;
    assert!(matches!(
        missing,
        Err(ApiError::Typed {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "vod_resurrection_unavailable",
            ..
        })
    ));
    install_vod_http_session(&fixture, dir.path(), &successor.session_id).await;
    let query = || PlaylistQuery {
        native: Some(2),
        acquisition_start_ms: Some(1_125),
        ..Default::default()
    };
    assert!(matches!(
        playlist(
            State(fixture.state.clone()),
            AxPath(session_id.clone()),
            Query(query()),
            HeaderMap::new()
        )
        .await,
        Err(ApiError::NotFound("prepared playlist"))
    ));
    let master = playlist(
        State(fixture.state.clone()),
        AxPath(successor.session_id.clone()),
        Query(query()),
        HeaderMap::new(),
    )
    .await
    .expect("staged subtitle master");
    let master = axum::body::to_bytes(master.into_body(), 65_536)
        .await
        .expect("body of the staged subtitle master");
    let text = std::str::from_utf8(&master).expect("UTF-8 staged subtitle master");
    let uri = text
        .lines()
        .find(|line| line.contains("NAME=\"English · English\""))
        .expect("selected native rendition")
        .split_once("URI=\"")
        .expect("URI attribute on the native subtitle rendition")
        .1
        .trim_end_matches('"');
    let mut path = uri.split('/');
    assert_eq!(path.next(), Some("subs"));
    let slot = path
        .next()
        .expect("catalog slot in the subtitle URI")
        .parse::<i64>()
        .expect("numeric subtitle catalog slot");
    let (playlist_name, identity) = path
        .next()
        .expect("playlist name in the subtitle URI")
        .split_once('?')
        .expect("track identity query on the subtitle playlist");
    assert_eq!(playlist_name, "prepared.m3u8");
    assert_eq!(identity, format!("track_id={}", caption.stable_id()));
    assert!(text.contains("SUBTITLES=\"subs\""));
    assert!(!text.contains("DEFAULT=YES"));
    assert!(text.ends_with("prepared-video.m3u8?acquisition_start_ms=1125\n"));
    let remote = relay_from_wire_for_test(
        &fixture.state,
        RelayRequest {
            session_id: successor.session_id.clone(),
            resource: RelayResource::Playlist {
                native: Some(2),
                subtitle: None,
                acquisition_start_ms: Some(1_125),
            },
            deadline_unix_ms: unix_ms().saturating_add(30_000),
            headers: RelayHeaders::default(),
        },
    )
    .await;
    assert_eq!(remote.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(remote.into_body(), 65_536)
            .await
            .expect("body of the relayed subtitle master"),
        master
    );
    let stripped = relay_from_wire_for_test(
        &fixture.state,
        RelayRequest {
            session_id: successor.session_id.clone(),
            resource: RelayResource::Playlist {
                native: Some(2),
                subtitle: None,
                acquisition_start_ms: Some(1_125),
            }
            .for_acquisition_peer(false),
            deadline_unix_ms: unix_ms().saturating_add(30_000),
            headers: RelayHeaders::default(),
        },
    )
    .await;
    assert_eq!(
        stripped.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "an old ingress stripped the prepared anchor"
    );

    let read_caption = |name: &str| {
        let request = RelayRequest {
            session_id: successor.session_id.clone(),
            resource: RelayResource::SubtitleSegment {
                index: slot,
                segment: name.to_owned(),
            },
            deadline_unix_ms: unix_ms().saturating_add(5_000),
            headers: RelayHeaders::default(),
        };
        assert!(request.is_valid());
        relay_from_wire_for_test(&fixture.state, request)
    };
    let subtitles = read_caption(playlist_name).await;
    assert_eq!(subtitles.status(), StatusCode::OK);
    let subtitles = axum::body::to_bytes(subtitles.into_body(), 65_536)
        .await
        .expect("body of the prepared subtitle playlist");
    let segment = std::str::from_utf8(&subtitles)
        .expect("UTF-8 prepared subtitle playlist")
        .lines()
        .find(|line| !line.starts_with('#') && !line.is_empty())
        .expect("first segment URI in the prepared subtitle playlist");
    assert_eq!(segment, "prepared-seg00000.vtt");

    // Re-use the original published URI after a real Store reordering and
    // a new VOD attachment under the same capability.
    let revision = plurx_core::store::subtitle_translation::SourceRevision {
        file_id: source.id,
        source_size: source.size,
        source_mtime: source.mtime,
    };
    let mut other = caption.clone();
    other
        .transcription
        .as_mut()
        .expect("transcription metadata for the replacement track")
        .artifact_key = "f".repeat(64);
    other.vtt = caption.vtt.replace("Selected", "Different caption");
    fixture
        .store
        .delete_ai_subtitle_track(revision.clone(), &caption.stable_id())
        .await
        .expect("remove the saved track before reordering");
    for track in [&other, &caption] {
        assert!(fixture
            .store
            .add_downloaded_subtitle(source.id, track)
            .await
            .expect("insert the reordered subtitle track"));
    }
    let reordered = staging_source(&fixture).await;
    assert_eq!(
        reordered
            .downloaded_subtitle(original_index as i64)
            .expect("replacement track at the former ordinal")
            .stable_id(),
        other.stable_id()
    );
    assert_eq!(
        reordered
            .downloaded_subtitle(original_index as i64 + 1)
            .expect("selected track at the next ordinal")
            .stable_id(),
        caption.stable_id()
    );
    install_vod_http_session(&fixture, dir.path(), &session_id).await;
    assert!(
        super::preparation::predecessor_subtitle_catalog(&fixture.state, &route, &reordered)
            .await
            .is_err(),
        "a reconstructed ordinary predecessor cannot attest the original names"
    );
    // An existing ordinary rendition URL cannot fetch the newly assigned
    // track at its former ordinal.
    for resource in [
        RelayResource::SubtitlePlaylist {
            index: original_index as i64,
        },
        RelayResource::SubtitleSegment {
            index: original_index as i64,
            segment: "seg00000.vtt".into(),
        },
    ] {
        let response = relay_from_wire_for_test(
            &fixture.state,
            RelayRequest {
                session_id: session_id.clone(),
                resource,
                deadline_unix_ms: unix_ms().saturating_add(30_000),
                headers: RelayHeaders::default(),
            },
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    install_vod_http_session(&fixture, dir.path(), &successor.session_id).await;
    assert_eq!(read_caption(playlist_name).await.status(), StatusCode::OK);
    let cue = read_caption(segment).await;
    assert_eq!(cue.status(), StatusCode::OK);
    let cue = axum::body::to_bytes(cue.into_body(), 65_536)
        .await
        .expect("body of the reordered subtitle segment");
    let cue = std::str::from_utf8(&cue).expect("UTF-8 reordered subtitle cue");
    assert!(
        cue.contains("Selected") && !cue.contains("Different caption"),
        "{cue}"
    );
    fixture
        .store
        .put_setting(
            &format!("subtitles.timing.{}.{}", source.id, caption.stable_id()),
            "500",
        )
        .await
        .expect("save timing for the selected subtitle track");
    let shifted = read_caption(segment).await;
    assert_eq!(shifted.status(), StatusCode::OK);
    let shifted = axum::body::to_bytes(shifted.into_body(), 65_536)
        .await
        .expect("body of the timing-adjusted segment");
    let shifted = std::str::from_utf8(&shifted).expect("UTF-8 timing-adjusted subtitle cue");
    assert!(shifted.contains("00:00:00.500 --> 00:00:02.500"), "{shifted}");
    // A frozen completed asset may outlive its authoritative VTT. Its
    // file-ordinal cache must never substitute a different saved track.
    let mut unavailable = reordered.clone();
    let unavailable_index = original_index as i64 + 1;
    unavailable
        .downloaded_subtitles
        .last_mut()
        .expect("selected track at the end of the reordered catalog")
        .transcription
        .as_mut()
        .expect("transcription metadata for the unavailable asset")
        .progressive_asset_id = Some("b".repeat(64));
    let window = crate::subtitles::vtt_window_path(
        &fixture.state.subs_dir,
        &unavailable,
        unavailable_index,
        0,
        fixture.state.subtitle_window_seconds().await,
    );
    tokio::fs::create_dir_all(window.parent().expect("subtitle window cache directory"))
        .await
        .expect("create the subtitle window cache directory");
    tokio::fs::write(window, other.vtt.as_bytes())
        .await
        .expect("seed the cached window with the other track");
    fixture
        .state
        .transcode
        .vod_for_test()
        .install_http_test_session(&successor.session_id, unavailable, dir.path())
        .await;
    let unavailable = read_caption(segment).await;
    assert_eq!(unavailable.status(), StatusCode::OK);
    assert_eq!(unavailable.headers()[header::CACHE_CONTROL], "no-store");
    let unavailable = axum::body::to_bytes(unavailable.into_body(), 65_536)
        .await
        .expect("body of the unavailable-asset segment");
    let unavailable = std::str::from_utf8(&unavailable)
        .expect("UTF-8 segment for the unavailable asset");
    assert!(unavailable.starts_with("WEBVTT") && !unavailable.contains("Different caption"));
    fixture
        .store
        .delete_ai_subtitle_track(revision.clone(), &caption.stable_id())
        .await
        .expect("delete the selected subtitle track");
    install_vod_http_session(&fixture, dir.path(), &successor.session_id).await;
    assert_eq!(read_caption(playlist_name).await.status(), StatusCode::NOT_FOUND);
    let deleted = read_caption(segment).await;
    assert_eq!(deleted.status(), StatusCode::OK);
    assert_eq!(deleted.headers()[header::CACHE_CONTROL], "no-store");
    let deleted = axum::body::to_bytes(deleted.into_body(), 65_536)
        .await
        .expect("body of the deleted-track segment");
    let deleted = std::str::from_utf8(&deleted).expect("UTF-8 segment for the deleted track");
    assert!(deleted.starts_with("WEBVTT") && !deleted.contains("Different caption") && !deleted.contains("Selected"));
    fixture
        .store
        .delete_ai_subtitle_track(revision, &other.stable_id())
        .await
        .expect("delete the remaining saved subtitle track");
    let embedded_only = staging_source(&fixture).await;
    install_vod_http_session(&fixture, dir.path(), &session_id).await;
    assert!(super::preparation::predecessor_subtitle_catalog(
        &fixture.state,
        &route,
        &embedded_only,
    )
    .await
    .expect("recovered source without downloaded tracks can prepare")
    .is_none());
    let video_resource = RelayResource::Segment {
        segment: "prepared-video-1125.m3u8".into(),
    };
    assert_eq!(
        serde_json::to_value(video_resource.for_acquisition_peer(false))
            .expect("encode the prepared video resource for a legacy peer"),
        serde_json::json!({"resource":"segment","segment":"prepared-video-1125.m3u8"})
    );
    let generic_fetch = super::segment::segment(
        State(fixture.state.clone()),
        AxPath((
            successor.session_id.clone(),
            "prepared-video-1125.m3u8".into(),
        )),
        HeaderMap::new(),
    )
    .await;
    assert!(matches!(generic_fetch, Err(ApiError::NotFound("segment"))));
    // Old ingress sends the bare object and drops its unknown query.
    let old_ingress = relay_from_wire_for_test(
        &fixture.state,
        RelayRequest {
            session_id: successor.session_id.clone(),
            resource: RelayResource::Segment {
                segment: "prepared-video.m3u8".into(),
            },
            deadline_unix_ms: unix_ms().saturating_add(30_000),
            headers: RelayHeaders::default(),
        },
    )
    .await;
    assert_eq!(old_ingress.status(), StatusCode::NOT_FOUND);
    // An old owner sends the encoded object to its ordinary media handler.
    let old_owner = segment_local_before(
        &fixture.state,
        &successor.session_id,
        "prepared-video-1125.m3u8",
        &RelayHeaders::default(),
        segment_request_deadline(),
    )
    .await;
    assert_eq!(
        old_owner
            .unwrap_or_else(IntoResponse::into_response)
            .status(),
        StatusCode::NOT_FOUND
    );
    let rejected = relay_from_wire_for_test(
        &fixture.state,
        RelayRequest {
            session_id: route.session_id.clone(),
            resource: video_resource.clone(),
            deadline_unix_ms: unix_ms().saturating_add(30_000),
            headers: RelayHeaders::default(),
        },
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::NOT_FOUND);
    let wire_request = RelayRequest {
        session_id: successor.session_id.clone(),
        resource: video_resource,
        deadline_unix_ms: unix_ms().saturating_add(60_000),
        headers: RelayHeaders::default(),
    };
    assert!(
        wire_request.is_valid(),
        "the owner accepts the full playlist deadline before dispatch"
    );
    let relayed = relay_from_wire_for_test(&fixture.state, wire_request).await;
    assert_eq!(relayed.status(), StatusCode::OK);
    let relayed = axum::body::to_bytes(relayed.into_body(), 1_048_576)
        .await
        .expect("body of the relayed prepared video playlist");
    let video = prepared_video_playlist(
        State(fixture.state.clone()),
        AxPath(successor.session_id.clone()),
        Query(PlaylistQuery {
            acquisition_start_ms: Some(1_125),
            ..Default::default()
        }),
        HeaderMap::new(),
    )
    .await
    .expect("scalar video child");
    let video = axum::body::to_bytes(video.into_body(), 1_048_576)
        .await
        .expect("body of the local prepared video playlist");
    assert_eq!(video, relayed);
    assert!(std::str::from_utf8(&video)
        .expect("UTF-8 prepared video playlist")
        .contains("#EXT-X-START:TIME-OFFSET=1.125,PRECISE=NO"));
    let mut different_revision = source.clone();
    different_revision.mtime += 1;
    fixture
        .state
        .transcode
        .vod_for_test()
        .install_http_test_session(&successor.session_id, different_revision, dir.path())
        .await;
    assert!(matches!(
        prepared_video_playlist(
            State(fixture.state.clone()),
            AxPath(successor.session_id),
            Query(query()),
            HeaderMap::new()
        )
        .await,
        Err(ApiError::NotFound("prepared video"))
    ));
}

#[tokio::test]
async fn prepared_subtitle_master_refuses_first_capture_after_rolling_takeover() {
    let dir = crate::test_tempdir().expect("rolling takeover fixture directory");
    let session = uuid::Uuid::new_v4().to_string();
    let incarnation = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish_takeover(dir.path(), &session, &incarnation, 2).await;
    let (_, _, owner) = session_file(
        &fixture.state,
        &session,
        Instant::now() + Duration::from_secs(5),
    )
    .await
    .expect("reconstruct the session owner after takeover");
    assert!(!owner.has_original_subtitle_catalog());
}

/// The detached decision boundary stages an admitted candidate and leaves
/// the predecessor pointer alone. The production control-to-boundary
/// wiring is covered separately below.
#[tokio::test]
async fn an_admitted_preparation_candidate_reaches_the_ledger() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("android-prepared");
    let (fixture, session_id, route) =
        staging_fixture_for_playback(dir.path(), &playback_id).await;
    // The seam reads the source, and staging refuses without a snapshot.
    // Its 2160 height is also load-bearing: it is what makes the viewer's
    // 1080 ask cross the delivery method as well as the resolution.
    let source = staging_source(&fixture).await;

    // A 2160p copy being delivered, and the viewer asks for 1080p: the
    // copy becomes a transcode, so height and delivery method move
    // together — the one pair with a hardware receipt.
    let mut recipe = staged_candidate_request();
    recipe.file_id = source.id;
    recipe.playback_id.clone_from(&playback_id);
    recipe.kind = crate::transcode::SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    // 2160 is what is being *delivered*; the source row's own height is
    // deliberately not required. `candidate_request` turns a copy into a
    // transcode whenever the asked height is not the source's, and an
    // unprobed source is `None`, so the copy → transcode arm fires either
    // way — which is the delivery-method half of the transition.
    let delivered = crate::transcode::effective_selection_from_request(&recipe, 2160, None);
    assert_eq!(delivered.codec, "source", "the predecessor direct-plays");
    let asked_height = 1080;

    process_preparation_candidate(
        fixture.state.clone(),
        PendingCandidateGuard::begin(&route.playback_id, "test-digest"),
        PreparationCandidateInputs {
            accepted_observation: None,
            session_id: session_id.clone(),
            route: route.clone(),
            recipe: RemoteStartRequest {
                retained_output: None,
                retained_output_receiver: None,
                candidate_catalog: None,
                candidate_id: None,
                presentation_target: None,
                decoder_caps: None,
                protocol_version: crate::media_pool::PROTOCOL_VERSION,
                incarnation_id: route.incarnation_id.clone(),
                principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                    user_id: route
                        .principal
                        .local_user_id()
                        .expect("local test principal"),
                },
                source_size: 0,
                source_mtime: 0,
                typeless_playlist: false,
                library_channel: None,
                request: recipe,
            },
            planning_caps: None,
            planning_overrides: None,
            selection: crate::playback_control::ClientSelection {
                quality: crate::playback_control::QualitySelection::Manual {
                    height: asked_height,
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
            // Ten times the delivered rate: well clear of the floor the
            // 2026-09-03 run had to be re-run to satisfy.
            observed_download_bps: Some(100_000_000),
            delivered: delivered.clone(),
            delivered_bps: Some(10_000_000),
            capabilities: Some(crate::playback_control::DynamicCapabilities {
                presentation_target: None,
                decoder_caps: None,
                platform: crate::playback_control::ClientPlatform::Android,
                max_height: 2160,
                codecs: vec![crate::playback_control::CodecPolicy::H264],
                dynamic_ranges: vec![crate::playback_control::DynamicRangePolicy::Sdr],
                // The retained field, read rather than re-derived.
                dual_player_preparation: true,
            }),
            platform: crate::playback_control::ClientPlatform::Android,
            purpose: PreparationPurpose::SelectionChange,
            accepted_film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
        },
    )
    .await;

    let staged = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger read")
        .expect("the seam staged a successor");
    assert_eq!(
        staged.expected_predecessor_incarnation_id,
        route.incarnation_id
    );
    assert_eq!(
        fixture
            .state
            .store
            .media_session_route_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("route while staged")
            .expect("the playback still has a pointer")
            .incarnation_id,
        route.incarnation_id,
        "and the viewer's own generation is still the current one",
    );

    let successor = fixture
        .store
        .media_session_route_by_incarnation(&staged.staged_incarnation_id)
        .await
        .expect("read Android successor")
        .expect("Android successor route");
    let response: serde_json::Value =
        serde_json::from_str(&successor.response_json).expect("Android response");
    assert_eq!(
        response[PREPARED_PLAYLIST_SHAPE_FIELD],
        PREPARED_SINGLE_VARIANT_SHAPE,
    );
    let start = control_start_response(&successor).expect("prepared start");
    assert_eq!(
        start.playlist_url,
        format!("/api/v1/hls/{}/index.m3u8?native=2", successor.session_id),
    );
    assert_eq!(start.media_origin_ms, Some(0));

    install_vod_http_session(&fixture, dir.path(), &successor.session_id).await;
    let query = || PlaylistQuery {
        native: Some(2),
        subtitle: Some(0),
        ..Default::default()
    };
    assert!(matches!(
        playlist(
            State(fixture.state.clone()),
            AxPath(session_id),
            Query(query()),
            HeaderMap::new(),
        )
        .await,
        Err(ApiError::NotFound("prepared playlist"))
    ));
    let master = playlist(
        State(fixture.state.clone()),
        AxPath(successor.session_id.clone()),
        Query(query()),
        HeaderMap::new(),
    )
    .await
    .expect("serve the staged Android master from its durable shape");
    let master = axum::body::to_bytes(master.into_body(), 4_096)
        .await
        .expect("master body");
    let bandwidth = source.bitrate.unwrap_or(25_000_000).max(128_000);
    let expected =
        format!("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-STREAM-INF:BANDWIDTH={bandwidth}\nindex.m3u8\n");
    assert_eq!(
        master.as_ref(),
        expected.as_bytes(),
        "cadence is unavailable"
    );

    let relay = RelayRequest {
        session_id: successor.session_id.clone(),
        resource: RelayResource::Playlist {
            native: Some(2),
            subtitle: None,
            acquisition_start_ms: None,
        },
        deadline_unix_ms: unix_ms().saturating_add(30_000),
        headers: RelayHeaders::default(),
    };
    assert!(relay.is_valid());
    let relayed = relay_from_wire_for_test(&fixture.state, relay).await;
    assert_eq!(relayed.status(), StatusCode::OK);
    let relayed = axum::body::to_bytes(relayed.into_body(), 4_096)
        .await
        .expect("relayed master body");
    assert_eq!(relayed, master);

    let attached_playlist = fixture
        .state
        .transcode
        .vod_playlist(&successor.session_id)
        .await
        .expect("attached VOD playlist")
        .result
        .expect("static media playlist");
    let child = playlist(
        State(fixture.state.clone()),
        AxPath(successor.session_id),
        Query(PlaylistQuery::default()),
        HeaderMap::new(),
    )
    .await
    .expect("serve the staged Android media playlist");
    let child = axum::body::to_bytes(child.into_body(), 1_048_576)
        .await
        .expect("media playlist body");
    assert_eq!(child.as_ref(), attached_playlist.as_slice());
}

/// The complete production seam: an accepted selection change schedules
/// the detached stage, and the next accepted sequence announces the row.
/// Capabilities are omitted after sequence one exactly as shipped clients
/// do, proving the actor-retained document is the one used.
#[tokio::test]
async fn an_accepted_selection_change_is_staged_and_announced_on_the_next_exchange() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, _session_id, route) = staging_fixture(dir.path()).await;
    fixture.set_delivered_bps_for_test(10_000_000);

    let mut first = control_request(route.incarnation_id.clone());
    first.supported_actions = Some(vec!["prepare_replacement".to_owned()]);
    first.observed_download_bps = Some(100_000_000);
    first.capabilities = Some(crate::playback_control::DynamicCapabilities {
        presentation_target: None,
        decoder_caps: None,
        platform: crate::playback_control::ClientPlatform::Web,
        max_height: 2160,
        codecs: vec![crate::playback_control::CodecPolicy::H264],
        dynamic_ranges: vec![crate::playback_control::DynamicRangePolicy::Sdr],
        dual_player_preparation: true,
    });
    let (status, _) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            first.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    tokio::time::sleep(std::time::Duration::from_millis(260)).await;
    let mut changed = first.clone();
    changed.sequence = 2;
    changed.capabilities = None;
    changed.selection.quality = crate::playback_control::QualitySelection::Manual { height: 1080 };
    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            changed.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let changed_response =
        serde_json::from_value::<crate::playback_control::ControlResponseV1>(body)
            .expect("selection-change response");
    assert_eq!(
        changed_response.action,
        crate::playback_control::ControlAction::None
    );

    let staged = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some(staged) = fixture
                .state
                .store
                .staged_media_session_for_playback(&route.principal, &route.playback_id)
                .await
                .expect("ledger read")
            {
                break staged;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("detached production seam staged the successor");

    tokio::time::sleep(std::time::Duration::from_millis(260)).await;
    changed.sequence = 3;
    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            changed,
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let announced = serde_json::from_value::<crate::playback_control::ControlResponseV1>(body)
        .expect("announcement response");
    let staged_route = fixture
        .state
        .store
        .media_session_route_by_incarnation(&staged.staged_incarnation_id)
        .await
        .expect("staged route read")
        .expect("staged route");
    assert!(matches!(
        announced.action,
        crate::playback_control::ControlAction::Prepare { ref session_id, .. }
            if staged_route.session_id == *session_id
    ));
    assert_eq!(
        fixture
            .state
            .store
            .media_session_route_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("current route")
            .expect("predecessor remains current")
            .incarnation_id,
        route.incarnation_id,
    );
}

/// The production seam with a client that cannot safely hold two players.
/// Nothing stages, which proves the retained capability reaches the
/// detached decision rather than being re-derived from the platform.
#[tokio::test]
async fn a_client_that_cannot_prepare_stages_nothing_at_the_seam() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, _session_id, route) = staging_fixture(dir.path()).await;
    fixture.set_delivered_bps_for_test(10_000_000);

    let mut first = control_request(route.incarnation_id.clone());
    first.supported_actions = Some(vec!["prepare_replacement".to_owned()]);
    first.observed_download_bps = Some(100_000_000);
    first.capabilities = Some(crate::playback_control::DynamicCapabilities {
        presentation_target: None,
        decoder_caps: None,
        platform: crate::playback_control::ClientPlatform::Web,
        max_height: 2160,
        codecs: vec![crate::playback_control::CodecPolicy::H264],
        dynamic_ranges: vec![crate::playback_control::DynamicRangePolicy::Sdr],
        dual_player_preparation: false,
    });
    let (status, _) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            first.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    tokio::time::sleep(std::time::Duration::from_millis(260)).await;
    first.sequence = 2;
    first.capabilities = None;
    first.selection.quality = crate::playback_control::QualitySelection::Manual { height: 1080 };
    let (status, _) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            first,
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // The candidate runs detached. Wait for the completion marker keyed
    // to this exact predecessor, rather than inferring completion from a
    // process-global in-flight count that may still be zero before the
    // spawned future receives its first poll.
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if take_preparation_candidate_completion(&fixture.state, &route.incarnation_id) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("detached preparation decision completed");

    assert!(
        fixture
            .state
            .store
            .staged_media_session_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("ledger read")
            .is_none(),
        "a client that cannot hold two pipelines is not given a successor"
    );
}

/// A second `Prepare` on the same playback finds the actor's one slot
/// already taken. It is refused rather than queued, and refusing is
/// counted separately from deciding, because the two answer different
/// questions and only the second says whether the ledger moved.
#[tokio::test]
async fn a_second_prepared_transition_is_refused_by_the_one_successor_slot() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;

    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let first = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger read")
        .expect("the first staged")
        .staged_incarnation_id;

    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    assert_eq!(
        fixture
            .state
            .store
            .staged_media_session_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("ledger read")
            .expect("still exactly one")
            .staged_incarnation_id,
        first,
        "the second is refused rather than replacing the first"
    );
}

/// A playback with no live local worker has no slot to take. Staging a row
/// the actor never holds would leave it for the maintenance backstop while
/// it counted against the user's admission cap the whole time.
#[tokio::test]
async fn a_playback_with_no_live_worker_stages_nothing() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, _session_id, route) = staging_fixture(dir.path()).await;

    stage_prepared_successor(
        &fixture.state,
        &uuid::Uuid::new_v4().to_string(),
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    assert!(
        fixture
            .state
            .store
            .staged_media_session_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("ledger read")
            .is_none(),
        "the ledger is untouched"
    );
}

async fn acknowledge_rolling_preparation(
    fixture: &HlsDeliveryFixture,
    session_id: &str,
    route: &MediaSessionRoute,
    state: crate::playback_control::AcknowledgementState,
    transient_failures: usize,
) -> (serde_json::Value, String) {
    acknowledge_rolling_preparation_of(
        fixture,
        session_id,
        route,
        &staged_candidate_request(),
        state,
        transient_failures,
    )
    .await
}

async fn acknowledge_rolling_preparation_of(
    fixture: &HlsDeliveryFixture,
    session_id: &str,
    route: &MediaSessionRoute,
    candidate: &crate::transcode::SessionRequest,
    state: crate::playback_control::AcknowledgementState,
    transient_failures: usize,
) -> (serde_json::Value, String) {
    stage_prepared_successor(
        &fixture.state,
        session_id,
        route,
        &staged_predecessor_recipe(route),
        candidate,
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let staged_incarnation_id = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger read")
        .expect("a successor is staged")
        .staged_incarnation_id;
    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec![
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.to_owned()
    ]);
    let (prepare_status, prepare_body) = control_body(
        control_local_inner(
            &fixture.state,
            route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(prepare_status, StatusCode::OK);
    assert_eq!(
        prepare_body["delivery"]["presentation"], "live-recovery",
        "without a VOD registration the public rolling engine must answer"
    );
    let action_id = prepare_body["action"]["action_id"]
        .as_str()
        .expect("Prepare action id")
        .to_owned();

    tokio::time::sleep(Duration::from_millis(260)).await;
    request.sequence = 2;
    request.capabilities = None;
    request.acknowledgement = Some(crate::playback_control::ActionAcknowledgement {
        action_id,
        state,
        buffered_through_ms: None,
        // Only a commit carries an origin, and it must be the offered one.
        committed_media_origin_ms: (state
            == crate::playback_control::AcknowledgementState::Committed)
            .then(|| {
                prepare_body["action"]["media_origin_ms"]
                    .as_i64()
                    .expect("offer origin")
            }),
        first_frame_unix_ms: (state == crate::playback_control::AcknowledgementState::Committed)
            .then(unix_ms),
    });
    if transient_failures > 0 {
        fail_next_preparation_settlements(
            &fixture.state,
            &route.incarnation_id,
            transient_failures,
        );
    }
    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            route,
            request,
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["action"]["type"], "none");
    assert_eq!(
        body["delivery"]["presentation"], "live-recovery",
        "the terminal acknowledgement must propagate through the public rolling engine"
    );
    (body, staged_incarnation_id)
}

#[tokio::test]
async fn prepared_successor_status_serves_staged_and_committed_but_not_ended_media() {
    let dir = crate::test_tempdir().expect("status preparation directory");
    let playback_id = unique_playback_id("prepared-status");
    let (fixture, predecessor_session, predecessor) =
        staging_fixture_for_playback(dir.path(), &playback_id).await;
    stage_prepared_successor(
        &fixture.state,
        &predecessor_session,
        &predecessor,
        &staged_predecessor_recipe(&predecessor),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let staged = fixture
        .store
        .staged_media_session_for_playback(&predecessor.principal, &playback_id)
        .await
        .expect("preparation ledger")
        .expect("staged successor");
    let successor = fixture
        .store
        .media_session_route_by_incarnation(&staged.staged_incarnation_id)
        .await
        .expect("successor route lookup")
        .expect("successor route");
    // The metadata-only preparation fixture needs an actual local status
    // producer. Admission below still uses its real durable staged row.
    let _owner = install_vod_http_session(&fixture, dir.path(), &successor.session_id).await;
    let assert_status = || async {
        let response = status(
            State(fixture.state.clone()),
            AxPath(successor.session_id.clone()),
            HeaderMap::new(),
        )
        .await
        .expect("authorized successor status");
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("successor status body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("status JSON");
        assert!(
            json.get("producer_state").is_some(),
            "actual VOD status is published"
        );
    };
    assert!(matches!(
        fixture
            .state
            .media_sessions
            .authoritative_route_resolution_before(
                &successor.session_id,
                &fixture.state.node_id,
                Instant::now() + Duration::from_secs(1),
            )
            .await
            .expect("control route remains fenced"),
        DurableRouteResolution::OwnerTransition(_)
    ));
    assert_status().await;
    let now_ms = unix_ms();
    fixture
        .store
        .commit_media_session_preparation(
            &predecessor.principal,
            &playback_id,
            &plurx_core::domain::MediaSessionPreparationCommitRequest {
                staged_incarnation_id: successor.incarnation_id.clone(),
                expected_predecessor_owner_node_id: fixture.state.node_id.clone(),
                expected_predecessor_owner_epoch: predecessor.owner_epoch,
                now_ms,
                lease_expires_at_ms: now_ms.saturating_add(60_000),
                control_receipt: None,
                expected_desired_revision: None,
            },
        )
        .await
        .expect("commit staged status successor")
        .expect("commit wins");
    assert!(fixture
        .store
        .staged_media_session_for_playback(&predecessor.principal, &playback_id)
        .await
        .expect("committed ledger lookup")
        .is_none());
    // No readiness projection is cleared: the committed pointer itself
    // authorizes the same exact prepared successor while it drains.
    assert_status().await;
    fixture
        .store
        .end_media_session(&successor.session_id, "deleted", unix_ms())
        .await
        .expect("end successor")
        .expect("durable end");
    let lookups = observe_status_lookups(&fixture.state, &successor.session_id);
    let error = status(
        State(fixture.state.clone()),
        AxPath(successor.session_id.clone()),
        HeaderMap::new(),
    )
    .await
    .expect_err("ended successor cannot publish lingering telemetry");
    assert!(matches!(
        error,
        ApiError::Typed {
            status: StatusCode::GONE,
            code: "media_session_ended",
            ..
        }
    ));
    assert_eq!(lookups.load(std::sync::atomic::Ordering::Relaxed), 0);
}

/// The viewer is watching a committed successor for the whole of its
/// predecessor's drain, and what they do has to reach it: a pause, another
/// quality, the end. Before 2026-12-26 every exchange was answered
/// `425 owner_transition` until the predecessor ended.
///
/// Both doors: public ingress, and the owner side of a relayed exchange.
#[tokio::test]
async fn a_committed_successor_answers_control_while_its_predecessor_drains() {
    use crate::playback_control::{ControlRequestV1, PlaybackDemand, QualitySelection};

    let dir = crate::test_tempdir().expect("drain control directory");
    let playback_id = unique_playback_id("control-during-drain");
    let (fixture, predecessor_session, predecessor) =
        staging_fixture_for_playback(dir.path(), &playback_id).await;
    stage_prepared_successor(
        &fixture.state,
        &predecessor_session,
        &predecessor,
        &staged_predecessor_recipe(&predecessor),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let staged = fixture
        .store
        .staged_media_session_for_playback(&predecessor.principal, &playback_id)
        .await
        .expect("preparation ledger")
        .expect("staged successor");
    let successor = fixture
        .store
        .media_session_route_by_incarnation(&staged.staged_incarnation_id)
        .await
        .expect("successor route lookup")
        .expect("successor route");
    let _owner = install_vod_http_session(&fixture, dir.path(), &successor.session_id).await;

    let exchange = |sequence: u64, height: Option<i64>, demand: PlaybackDemand| {
        let mut request = drain_control_request(successor.incarnation_id.clone(), sequence);
        request.demand = demand;
        if let Some(height) = height {
            request.selection.quality = QualitySelection::Manual { height };
        }
        request
    };
    let ingress = |request: ControlRequestV1| {
        super::control::control(
            State(fixture.state.clone()),
            AxPath(successor.session_id.clone()),
            HeaderMap::new(),
            crate::http::network::RemoteAddress(None),
            Bytes::from(serde_json::to_vec(&request).expect("control request")),
        )
    };
    let relayed = |request: ControlRequestV1| {
        crate::http::internal_media_sessions::control_authorized(
            fixture.state.clone(),
            crate::playback_control::ControlRelayRequest {
                session_id: successor.session_id.clone(),
                generation: successor.incarnation_id.clone(),
                expected_owner_node_id: fixture.state.node_id.clone(),
                expected_owner_epoch: 1,
                deadline_unix_ms: unix_ms().saturating_add(4_000),
                control: request,
            },
        )
    };
    // Past `MIN_CONTROL_INTERVAL`, or the next exchange is rate limited.
    let pause = || tokio::time::sleep(Duration::from_millis(270));

    // Staged and not committed: the predecessor is still what plays.
    for response in [
        ingress(exchange(1, None, PlaybackDemand::Active)).await,
        relayed(exchange(1, None, PlaybackDemand::Active)).await,
    ] {
        let (status, body) = control_body(response).await;
        assert_eq!(status, StatusCode::TOO_EARLY, "{body}");
        assert_eq!(body["code"], "owner_transition");
    }

    let now_ms = unix_ms();
    fixture
        .store
        .commit_media_session_preparation(
            &predecessor.principal,
            &playback_id,
            &plurx_core::domain::MediaSessionPreparationCommitRequest {
                staged_incarnation_id: successor.incarnation_id.clone(),
                expected_predecessor_owner_node_id: fixture.state.node_id.clone(),
                expected_predecessor_owner_epoch: predecessor.owner_epoch,
                now_ms,
                lease_expires_at_ms: now_ms.saturating_add(60_000),
                control_receipt: None,
                expected_desired_revision: None,
            },
        )
        .await
        .expect("commit successor")
        .expect("commit wins");
    let route = |session: String| {
        let store = fixture.store.clone();
        async move {
            store
                .media_session_route(&session)
                .await
                .expect("route read")
                .expect("route")
        }
    };
    assert_ne!(
        route(successor.session_id.clone()).await.publication_ready_at_ms,
        0,
        "the handoff is unsettled for everything below"
    );
    let draining = route(predecessor_session.clone()).await;
    assert_eq!(draining.state, "active");
    assert!(draining.drain_deadline_ms.is_some());

    pause().await;
    let (status, body) =
        control_body(ingress(exchange(1, None, PlaybackDemand::Active)).await).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    pause().await;
    let (status, body) =
        control_body(relayed(exchange(2, None, PlaybackDemand::Hold)).await).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Another quality while the first change is still settling: nothing is
    // started, and the client is told to keep asking rather than to reopen.
    pause().await;
    let (status, body) =
        control_body(ingress(exchange(3, Some(480), PlaybackDemand::Active)).await).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["delivery"]["preparation"], "staging");
    assert_eq!(body["action"]["type"], "none", "{body}");
    assert_eq!(pending_candidate_for_playback(&playback_id), None);
    // The same exchange again, its first answer lost: not a decline either.
    pause().await;
    let (status, body) =
        control_body(ingress(exchange(3, Some(480), PlaybackDemand::Active)).await).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["delivery"]["preparation"].is_null(), "{body}");

    // What the exemption asks for, one condition at a time.
    let committed = route(successor.session_id.clone()).await;
    let admitted = |route: MediaSessionRoute, now_ms: i64| {
        let store = fixture.store.clone();
        async move {
            crate::media_sessions::authorize_control_exchange(store.as_ref(), &route, now_ms)
                .await
                .is_ok()
        }
    };
    let now_ms = unix_ms();
    let with = |change: &dyn Fn(&mut MediaSessionRoute)| {
        let mut route = committed.clone();
        change(&mut route);
        route
    };
    assert!(admitted(committed.clone(), now_ms).await);
    assert!(
        admitted(
            with(&|route| route.publication_ready_at_ms = now_ms.saturating_add(300_000)),
            now_ms,
        )
        .await,
        "an armed handoff is as unsettled as a blocked one"
    );
    assert!(!admitted(committed.clone(), committed.lease_expires_at_ms).await);
    assert!(
        !admitted(with(&|route| route.response_json = "{}".to_owned()), now_ms).await,
        "an ordinary replacement carries no prepared marker"
    );
    assert!(!admitted(with(&|route| route.owner_epoch += 1), now_ms).await);
    assert!(!admitted(with(&|route| route.owner_node_id = "other".to_owned()), now_ms).await);
    assert!(
        !admitted(
            with(&|route| route.incarnation_id = predecessor.incarnation_id.clone()),
            now_ms,
        )
        .await,
        "the playback pointer names another generation"
    );

    let settled = fixture
        .store
        .complete_media_session_handoff(
            &successor.incarnation_id,
            &successor.owner_node_id,
            successor.owner_epoch,
            plurx_core::domain::MediaSessionProjectionCompletion::PredecessorAcknowledged,
            unix_ms(),
        )
        .await
        .expect("settle the handoff")
        .expect("settled");
    assert_eq!(settled.publication_ready_at_ms, 0);
    pause().await;
    let (status, body) =
        control_body(ingress(exchange(4, Some(480), PlaybackDemand::Active)).await).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["delivery"]["preparation"], "staging",
        "the same ask is prepared once this session can take a successor"
    );
}

/// The end of playback reaches a committed successor mid-drain, and ends only
/// it: the predecessor still has its own deadline.
#[tokio::test]
async fn playback_ends_on_a_committed_successor_while_its_predecessor_drains() {
    let dir = crate::test_tempdir().expect("drain end directory");
    let playback_id = unique_playback_id("end-during-drain");
    let (fixture, predecessor_session, predecessor) =
        staging_fixture_for_playback(dir.path(), &playback_id).await;
    stage_prepared_successor(
        &fixture.state,
        &predecessor_session,
        &predecessor,
        &staged_predecessor_recipe(&predecessor),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let staged = fixture
        .store
        .staged_media_session_for_playback(&predecessor.principal, &playback_id)
        .await
        .expect("preparation ledger")
        .expect("staged successor");
    let now_ms = unix_ms();
    let successor = fixture
        .store
        .commit_media_session_preparation(
            &predecessor.principal,
            &playback_id,
            &plurx_core::domain::MediaSessionPreparationCommitRequest {
                staged_incarnation_id: staged.staged_incarnation_id,
                expected_predecessor_owner_node_id: fixture.state.node_id.clone(),
                expected_predecessor_owner_epoch: predecessor.owner_epoch,
                now_ms,
                lease_expires_at_ms: now_ms.saturating_add(60_000),
                control_receipt: None,
                expected_desired_revision: None,
            },
        )
        .await
        .expect("commit successor")
        .expect("commit wins")
        .route;
    let _owner = install_vod_http_session(&fixture, dir.path(), &successor.session_id).await;
    let mut request = drain_control_request(successor.incarnation_id.clone(), 1);
    request.demand = crate::playback_control::PlaybackDemand::End;
    let (status, body) = control_body(
        super::control::control(
            State(fixture.state.clone()),
            AxPath(successor.session_id.clone()),
            HeaderMap::new(),
            crate::http::network::RemoteAddress(None),
            Bytes::from(serde_json::to_vec(&request).expect("end request")),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ended = fixture
        .store
        .media_session_route(&successor.session_id)
        .await
        .expect("successor read")
        .expect("successor row");
    assert_ne!(ended.state, "active");
    let draining = fixture
        .store
        .media_session_route(&predecessor_session)
        .await
        .expect("predecessor read")
        .expect("predecessor row");
    assert_eq!(draining.state, "active");
    assert!(draining.drain_deadline_ms.is_some());
}

#[tokio::test]
async fn a_rolling_preparation_commit_reaches_the_store() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    let (_, staged_incarnation_id) = acknowledge_rolling_preparation(
        &fixture,
        &session_id,
        &route,
        crate::playback_control::AcknowledgementState::Committed,
        0,
    )
    .await;

    let current = fixture
        .state
        .store
        .media_session_route_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("current route")
        .expect("the successor is current");
    assert_eq!(current.incarnation_id, staged_incarnation_id);
    assert!(matches!(
        fixture
            .state
            .media_sessions
            .authoritative_route_resolution_before(
                &current.session_id,
                &fixture.state.node_id,
                Instant::now() + Duration::from_secs(1),
            )
            .await
            .expect("control-plane route while draining"),
        DurableRouteResolution::OwnerTransition(_)
    ));
    assert!(matches!(
        fixture
            .state
            .media_sessions
            .authoritative_media_route_resolution_before(
                &current.session_id,
                &fixture.state.node_id,
                Instant::now() + Duration::from_secs(1),
            )
            .await
            .expect("prepared media route while draining"),
        DurableRouteResolution::ActiveLocal(_)
    ));
    let predecessor = fixture
        .state
        .store
        .media_session_route(&session_id)
        .await
        .expect("predecessor route")
        .expect("the predecessor remains readable");
    // Still serving, on purpose. The commit gives it a drain deadline
    // instead of retiring it, so a client that has not finished switching
    // keeps getting media until its owner's next tick past the deadline.
    assert_eq!(predecessor.state, "active");
    assert_eq!(
        predecessor.terminal_reason, None,
        "nothing has decided a terminal cause for the predecessor yet"
    );
    assert!(fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger after rolling commit")
        .is_none());
}

/// A recovery incumbent's successor stays on the rolling engine
/// (`delivery_presentation`), so its durable recipe is the rolling contract,
/// not the worker-ingress one. The incumbent's control must still offer it,
/// at the accepted film time, and its commit must land; checking it against
/// the worker contract answered 503 until the client gave up and reopened.
#[tokio::test]
async fn a_rolling_successor_is_offered_and_committed() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    let mut candidate = staged_candidate_request();
    candidate.presentation = crate::transcode::Presentation::Live;
    let (_, staged_incarnation_id) = acknowledge_rolling_preparation_of(
        &fixture,
        &session_id,
        &route,
        &candidate,
        crate::playback_control::AcknowledgementState::Committed,
        0,
    )
    .await;
    let current = fixture
        .state
        .store
        .media_session_route_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("current route")
        .expect("the rolling successor is current");
    assert_eq!(current.incarnation_id, staged_incarnation_id);
    assert_eq!(current.media_origin_ms, STAGED_ACCEPTED_FILM_TIME_MS);
    let recipe: crate::media_sessions::RemoteStartRequest =
        serde_json::from_str(&current.recipe_json).expect("committed recipe");
    assert_eq!(
        recipe.request.presentation,
        crate::transcode::Presentation::Live
    );
    assert!(fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger after rolling successor commit")
        .is_none());
}

#[tokio::test]
async fn a_rolling_preparation_abort_reaches_the_store() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    let (_, staged_incarnation_id) = acknowledge_rolling_preparation(
        &fixture,
        &session_id,
        &route,
        crate::playback_control::AcknowledgementState::Failed,
        0,
    )
    .await;

    let current = fixture
        .state
        .store
        .media_session_route_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("current route")
        .expect("the predecessor stays current");
    assert_eq!(current.incarnation_id, route.incarnation_id);
    let aborted = fixture
        .state
        .store
        .media_session_route_by_incarnation(&staged_incarnation_id)
        .await
        .expect("aborted successor route")
        .expect("the aborted successor remains readable");
    assert_eq!(aborted.state, "ended");
    assert!(fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger after rolling abort")
        .is_none());
}

#[tokio::test]
async fn a_transient_store_failure_does_not_strand_a_rolling_commit() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    let (_, staged_incarnation_id) = acknowledge_rolling_preparation(
        &fixture,
        &session_id,
        &route,
        crate::playback_control::AcknowledgementState::Committed,
        1,
    )
    .await;
    assert_eq!(
        untaken_preparation_settlement_faults(&fixture.state, &route.incarnation_id),
        0,
        "the settlement on this state took the armed transient failure and retried"
    );
    assert_eq!(
        fixture
            .state
            .store
            .media_session_route_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("route after retried settlement")
            .expect("successor route")
            .incarnation_id,
        staged_incarnation_id,
    );
}

#[tokio::test]
async fn concurrent_exact_acknowledgements_join_one_canonical_settlement() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let staged_incarnation_id = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger read")
        .expect("a successor is staged")
        .staged_incarnation_id;
    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec![
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.to_owned()
    ]);
    let (prepare_status, prepare_body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(prepare_status, StatusCode::OK);
    let action_id = prepare_body["action"]["action_id"]
        .as_str()
        .expect("Prepare action id")
        .to_owned();
    tokio::time::sleep(Duration::from_millis(260)).await;
    request.sequence = 2;
    request.capabilities = None;
    request.acknowledgement = Some(crate::playback_control::ActionAcknowledgement {
        action_id,
        state: crate::playback_control::AcknowledgementState::Committed,
        buffered_through_ms: None,
        // Echo the offer: a commit naming a different origin is refused.
        committed_media_origin_ms: prepare_body["action"]["media_origin_ms"].as_i64(),
        first_frame_unix_ms: Some(unix_ms()),
    });
    delay_next_preparation_settlement(
        &fixture.state,
        &route.incarnation_id,
        Duration::from_millis(300),
    );
    let first = control_local_inner(
        &fixture.state,
        &route,
        request.clone(),
        unix_ms().saturating_add(4_000),
    );
    let second = control_local_inner(
        &fixture.state,
        &route,
        request,
        unix_ms().saturating_add(4_000),
    );
    let (first, second) = tokio::join!(first, second);
    let ((first_status, first_body), (second_status, second_body)) =
        tokio::join!(control_body(first), control_body(second));
    assert_eq!(first_status, StatusCode::OK);
    assert_eq!(second_status, StatusCode::OK);
    assert_eq!(
        first_body, second_body,
        "both waiters receive the stored bytes"
    );
    assert_eq!(
        fixture
            .state
            .store
            .media_session_route_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("current route")
            .expect("successor is current")
            .incarnation_id,
        staged_incarnation_id,
    );
}

#[tokio::test]
async fn a_late_exact_acknowledgement_joins_the_completed_canonical_settlement() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let staged_incarnation_id = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger read")
        .expect("a successor is staged")
        .staged_incarnation_id;
    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec![
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.to_owned()
    ]);
    let (prepare_status, prepare_body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(prepare_status, StatusCode::OK);
    let action_id = prepare_body["action"]["action_id"]
        .as_str()
        .expect("Prepare action id")
        .to_owned();
    tokio::time::sleep(Duration::from_millis(260)).await;
    request.sequence = 2;
    request.capabilities = None;
    request.acknowledgement = Some(crate::playback_control::ActionAcknowledgement {
        action_id,
        state: crate::playback_control::AcknowledgementState::Committed,
        buffered_through_ms: None,
        // Echo the offer: a commit naming a different origin is refused.
        committed_media_origin_ms: prepare_body["action"]["media_origin_ms"].as_i64(),
        first_frame_unix_ms: Some(unix_ms()),
    });

    let (first_status, first_body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(first_status, StatusCode::OK);

    // Model a second request that already crossed ingress with this
    // active-predecessor snapshot before the first Store call committed,
    // but reaches settlement after the first owner completed. It must
    // join the retained receipt instead of manufacturing new timestamps.
    let retry = DurablePreparationSettlementAdmission {
        context: Arc::new(PreparationSettlementContext {
            gate: fixture
                .state
                .transcode
                .session_preparation_gate(&route.session_id)
                .await
                .expect("active preparation gate"),
            route: route.clone(),
            start: control_start_response(&route).expect("control start"),
            recipe: serde_json::from_str(&route.recipe_json).expect("control recipe"),
            request: request.clone(),
            status: fixture
                .state
                .transcode
                .hls_session_status_publication(&route.session_id)
                .await
                .and_then(|publication| publication.result.ok()),
            _allocation: None,
            state: PreparationSettlementServices::fixture(&fixture.state),
        }),
        reservation: std::sync::Mutex::new(
            reserve_preparation_settlement(
                &fixture.state,
                unix_ms().saturating_add(4_000),
                preparation_settlement_slots(),
            )
            .await,
        ),
        receipt: std::sync::Mutex::new(None),
    };
    crate::playback_control::PreparationSettlementAdmission::accepted(
        &retry,
        crate::playback_control::PreparationControlOutcome {
            _allocation: None,
            disposition: crate::playback_control::ControlDisposition::Replay,
            accepted_sequence: request.sequence,
            action: crate::playback_control::ControlAction::None,
            action_suppressed: false,
            preparation_directive: crate::playback_control::PreparationDirective::Commit {
                staged_incarnation_id,
            },
            platform: crate::playback_control::ClientPlatform::Web,
            lease_expires_at_unix_ms: unix_ms().saturating_add(10_000),
            lease_timeout_ms: 10_000,
            lease_state: "active",
            selection: crate::playback_control::SelectionObservation::default(),
        },
    );
    let replayed = retry
        .receipt()
        .expect("late retry joined retained receipt")
        .wait_before(unix_ms().saturating_add(4_000))
        .await
        .expect("retained settlement");
    let PreparationSettlement::Committed(retry_response) = replayed else {
        panic!("late exact retry must receive the committed response");
    };
    assert_eq!(
        serde_json::to_value(&retry_response.response).expect("retry response JSON"),
        first_body
    );
}

#[tokio::test]
async fn a_detached_abort_settles_after_the_status_snapshot_disappears() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let staged_incarnation_id = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger read")
        .expect("a successor is staged")
        .staged_incarnation_id;
    let request = control_request(route.incarnation_id.clone());
    let admission = DurablePreparationSettlementAdmission {
        context: Arc::new(PreparationSettlementContext {
            gate: fixture
                .state
                .transcode
                .session_preparation_gate(&route.session_id)
                .await
                .expect("the gate was captured before retirement"),
            route: route.clone(),
            start: control_start_response(&route).expect("control start"),
            recipe: serde_json::from_str(&route.recipe_json).expect("control recipe"),
            request: request.clone(),
            status: None,
            _allocation: None,
            state: PreparationSettlementServices::fixture(&fixture.state),
        }),
        reservation: std::sync::Mutex::new(
            reserve_preparation_settlement(
                &fixture.state,
                unix_ms().saturating_add(4_000),
                preparation_settlement_slots(),
            )
            .await,
        ),
        receipt: std::sync::Mutex::new(None),
    };
    crate::playback_control::PreparationSettlementAdmission::accepted(
        &admission,
        crate::playback_control::PreparationControlOutcome {
            _allocation: None,
            disposition: crate::playback_control::ControlDisposition::Accepted,
            accepted_sequence: request.sequence,
            action: crate::playback_control::ControlAction::None,
            action_suppressed: false,
            preparation_directive: crate::playback_control::PreparationDirective::Abort {
                staged_incarnation_id,
                acknowledgement_rejected: false,
            },
            platform: crate::playback_control::ClientPlatform::Web,
            lease_expires_at_unix_ms: unix_ms(),
            lease_timeout_ms: 0,
            lease_state: "ended",
            selection: crate::playback_control::SelectionObservation::default(),
        },
    );
    assert!(matches!(
        admission
            .receipt()
            .expect("detached abort receipt")
            .wait_before(unix_ms().saturating_add(4_000))
            .await,
        Some(PreparationSettlement::Aborted)
    ));
    assert!(
        fixture
            .state
            .store
            .staged_media_session_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("ledger read after abort")
            .is_none(),
        "an Abort directive does not need a response-status snapshot"
    );
}

#[tokio::test]
async fn a_fresh_takeover_engine_discards_the_departed_owners_preparation() {
    let dir = crate::test_tempdir().expect("old owner");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let staged = fixture
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger")
        .expect("old preparation");
    let now_ms = route.lease_expires_at_ms + 1;
    let adopted = fixture
        .store
        .claim_media_session_takeover(&plurx_core::domain::MediaSessionTakeover {
            incarnation_id: route.incarnation_id.clone(),
            expected_owner_node_id: route.owner_node_id.clone(),
            expected_owner_epoch: route.owner_epoch,
            next_owner_node_id: "replacement-node".into(),
            now_ms,
            lease_expires_at_ms: now_ms + 900_000,
        })
        .await
        .expect("takeover CAS")
        .expect("new owner");
    let next_dir = crate::test_tempdir().expect("new owner");
    let root = next_dir.path();
    let next = crate::test_state::new(
        "test".into(),
        Arc::clone(&fixture.store),
        crate::state::Dirs {
            artwork: root.join("artwork"),
            transcode: root.join("transcode"),
            cache: root.join("cache"),
            subs: root.join("subs"),
            runtime_cache: root.join("runtime"),
            renditions: root.join("renditions"),
        },
        "replacement-node".into(),
        Default::default(),
        Default::default(),
        Arc::new(crate::logbuf::LogBuffer::new(64)),
    );
    next.transcode
        .vod_for_test()
        .install_http_test_session(&session_id, staged_source_file(), root)
        .await;
    // This owner has never seen the old engine or its ControlState. Use
    // the same reconciliation invoked before takeover adoption publishes.
    crate::media_sessions::abort_inherited_preparation_for_test(
        &crate::media_session_deps(&next),
        &adopted,
    )
    .await
    .expect("cleanup before publication");
    assert!(fixture
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger")
        .is_none());
    assert_eq!(
        fixture
            .store
            .media_session_route_by_incarnation(&staged.staged_incarnation_id)
            .await
            .expect("successor")
            .expect("retained tombstone")
            .state,
        "ended"
    );
    let mut request = control_request(route.incarnation_id.clone());
    request.control_epoch = 2;
    request.supported_actions = Some(vec![
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.into()
    ]);
    let (status, _) =
        control_body(control_local_inner(&next, &adopted, request, unix_ms() + 4_000).await).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the fresh owner is not blocked by departed staging"
    );
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    assert!(
        fixture
            .store
            .staged_media_session_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("ledger after stale worker")
            .is_none(),
        "an old detached worker cannot recreate the preparation after reconciliation"
    );
}

#[test]
fn consecutive_owner_epochs_cannot_share_a_preparation_settlement() {
    let incarnation_id = uuid::Uuid::new_v4().to_string();
    let client_instance_id = uuid::Uuid::new_v4().to_string();
    let staged_incarnation_id = uuid::Uuid::new_v4().to_string();
    assert_ne!(
        preparation_settlement_key(
            &incarnation_id,
            2,
            &client_instance_id,
            1,
            &staged_incarnation_id,
        ),
        preparation_settlement_key(
            &incarnation_id,
            3,
            &client_instance_id,
            1,
            &staged_incarnation_id,
        ),
        "each takeover owns an independent detached settlement"
    );
}

#[tokio::test]
async fn preparation_capacity_and_serving_loss_refuse_before_acknowledgement_acceptance() {
    use crate::playback_control::{AcknowledgementState, ActionAcknowledgement};
    for committed in [false, true] {
        for saturated in [false, true] {
            let dir = crate::test_tempdir().expect("state dir");
            let (fixture, session_id, route) = staging_fixture(dir.path()).await;
            stage_prepared_successor(
                &fixture.state,
                &session_id,
                &route,
                &staged_predecessor_recipe(&route),
                &staged_candidate_request(),
                Some(&staged_source_file()),
                AcceptedAsk {
                    platform: None,
                    prepared_proof: None,
                    planning_registration: None,
                    quality_intent: None,
                    planning_cancellation: None,
                    film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
                    desired_digest: None,
                },
            )
            .await;
            let mut request = control_request(route.incarnation_id.clone());
            request.supported_actions = Some(vec![
                crate::playback_control::PREPARE_REPLACEMENT_ACTION.into(),
            ]);
            let (status, body) = control_body(
                control_local_inner(&fixture.state, &route, request.clone(), unix_ms() + 4_000)
                    .await,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            tokio::time::sleep(Duration::from_millis(260)).await;
            request.sequence = 2;
            request.capabilities = None;
            request.acknowledgement = Some(ActionAcknowledgement {
                action_id: body["action"]["action_id"]
                    .as_str()
                    .expect("Prepare id")
                    .into(),
                state: if committed {
                    AcknowledgementState::Committed
                } else {
                    AcknowledgementState::Failed
                },
                buffered_through_ms: None,
                // The origin the offer named. A commit that does not
                // echo it is refused, so the fixture has to answer the
                // Prepare it was actually given.
                committed_media_origin_ms: committed.then(|| {
                    body["action"]["media_origin_ms"]
                        .as_i64()
                        .expect("offer origin")
                }),
                first_frame_unix_ms: committed.then(unix_ms),
            });
            let slots = Arc::new(tokio::sync::Semaphore::new(1));
            let held = if saturated {
                Some(
                    Arc::clone(&slots)
                        .acquire_owned()
                        .await
                        .expect("test permit"),
                )
            } else {
                fixture.state.cluster.test_fence().validation_set_ready(false).await;
                None
            };
            let (status, _) = control_body(
                control_local_with_settlement_capacity(
                    &fixture.state,
                    &route,
                    request.clone(),
                    unix_ms() + 100,
                    Arc::clone(&slots),
                )
                .await,
            )
            .await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert!(fixture
                .store
                .staged_media_session_for_playback(&route.principal, &route.playback_id)
                .await
                .expect("unchanged ledger")
                .is_some());
            drop(held);
            if !saturated {
                fixture.state.cluster.test_fence().validation_set_ready(true).await;
            }
            let (status, _) = control_body(
                control_local_with_settlement_capacity(
                    &fixture.state,
                    &route,
                    request,
                    unix_ms() + 4_000,
                    slots,
                )
                .await,
            )
            .await;
            assert_eq!(
                status,
                StatusCode::OK,
                "the refused request did not consume its sequence"
            );
            assert!(fixture
                .store
                .staged_media_session_for_playback(&route.principal, &route.playback_id)
                .await
                .expect("settled ledger")
                .is_none());
        }
    }
}

#[tokio::test]
async fn ordinary_control_does_not_consume_preparation_settlement_capacity() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, _, route) = staging_fixture(dir.path()).await;
    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec![
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.into()
    ]);
    let (status, _) = control_body(
        control_local_with_settlement_capacity(
            &fixture.state,
            &route,
            request,
            unix_ms() + 100,
            Arc::new(tokio::sync::Semaphore::new(0)),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn admitted_preparation_settlement_holds_serving_fence_through_commit_and_abort() {
    use crate::playback_control::{AcknowledgementState, ActionAcknowledgement};
    for committed in [false, true] {
        let dir = crate::test_tempdir().expect("state dir");
        let (fixture, session_id, route) = staging_fixture(dir.path()).await;
        stage_prepared_successor(
            &fixture.state,
            &session_id,
            &route,
            &staged_predecessor_recipe(&route),
            &staged_candidate_request(),
            Some(&staged_source_file()),
            AcceptedAsk {
                platform: None,
                prepared_proof: None,
                planning_registration: None,
                quality_intent: None,
                planning_cancellation: None,
                film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
                desired_digest: None,
            },
        )
        .await;
        let staged = fixture
            .store
            .staged_media_session_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("ledger")
            .expect("staged row");
        let mut request = control_request(route.incarnation_id.clone());
        request.supported_actions = Some(vec![
            crate::playback_control::PREPARE_REPLACEMENT_ACTION.into()
        ]);
        let (status, body) = control_body(
            control_local_inner(&fixture.state, &route, request.clone(), unix_ms() + 4_000).await,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        tokio::time::sleep(Duration::from_millis(260)).await;
        request.sequence = 2;
        request.capabilities = None;
        request.acknowledgement = Some(ActionAcknowledgement {
            action_id: body["action"]["action_id"]
                .as_str()
                .expect("Prepare id")
                .into(),
            state: if committed {
                AcknowledgementState::Committed
            } else {
                AcknowledgementState::Failed
            },
            buffered_through_ms: None,
            committed_media_origin_ms: committed.then(|| {
                body["action"]["media_origin_ms"]
                    .as_i64()
                    .expect("offer origin")
            }),
            first_frame_unix_ms: committed.then(unix_ms),
        });
        let key = preparation_settlement_key(
            &route.incarnation_id,
            route.owner_epoch,
            &request.client_instance_id,
            2,
            &staged.staged_incarnation_id,
        );
        delay_next_preparation_settlement(
            &fixture.state,
            &route.incarnation_id,
            Duration::from_millis(400),
        );
        let task_state = fixture.state.clone();
        let task_route = route.clone();
        let waiter = tokio::spawn(async move {
            control_local_inner(&task_state, &task_route, request, unix_ms() + 4_000).await
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if preparation_settlements()
                    .lock()
                    .expect("settlement map")
                    .contains_key(&key)
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("actor admitted settlement");
        let fence = fixture.state.cluster.test_fence().clone();
        let loss = tokio::spawn(async move { fence.validation_set_ready(false).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !loss.is_finished(),
            "the loss transition waits for the admitted durable mutation"
        );
        waiter.abort();
        let _ = waiter.await;
        tokio::time::timeout(Duration::from_secs(3), loss)
            .await
            .expect("detached settlement releases serving fence")
            .expect("loss task");
        assert!(fixture
            .store
            .staged_media_session_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("settled ledger")
            .is_none());
        let current = fixture
            .store
            .media_session_route_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("pointer")
            .expect("current stream");
        assert_eq!(
            current.incarnation_id,
            if committed {
                staged.staged_incarnation_id
            } else {
                route.incarnation_id
            }
        );
    }
}

/// The staged row has to be **usable**, not merely present. Every reader of
/// a route's `response_json` parses it as a `StartResponse`, and
/// `control_start_response` filters on the bootstrap being present — so a
/// row without one answers 404 `session_gone` on the successor's first
/// exchange the moment §3.5 commits it. A first version of this change
/// wrote three loose fields and no test noticed, because the staged-row
/// read carries no recipe or response at all. This commits the successor
/// and reads what it became.
#[tokio::test]
async fn a_staged_successor_commits_into_a_usable_route() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    fixture
        .state
        .transcode
        .vod_for_test()
        .install_http_test_session(&session_id, staged_source_file(), dir.path())
        .await;
    // The predecessor was itself opened as a stall reopen. `candidate` is
    // its request with only the selection overwritten, so without an
    // explicit clear the successor would stage claiming to be a reopen of
    // a session that is still playing.
    let candidate = crate::transcode::SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        previous_session_id: Some(uuid::Uuid::new_v4().to_string()),
        reopen_reason: Some(crate::transcode::ReopenReason::Stall),
        ..staged_candidate_request()
    };
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &candidate,
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let staged = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger read")
        .expect("a successor is staged");

    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec![
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.to_owned()
    ]);
    let (status, prepare_body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(prepare_body["action"]["type"], "prepare");
    let action_id = prepare_body["action"]["action_id"]
        .as_str()
        .expect("Prepare action id")
        .to_owned();

    tokio::time::sleep(std::time::Duration::from_millis(260)).await;
    request.sequence = 2;
    request.capabilities = None;
    request.acknowledgement = Some(crate::playback_control::ActionAcknowledgement {
        action_id,
        state: crate::playback_control::AcknowledgementState::Committed,
        buffered_through_ms: None,
        // Echo the offer: a commit naming a different origin is refused.
        committed_media_origin_ms: prepare_body["action"]["media_origin_ms"].as_i64(),
        first_frame_unix_ms: Some(unix_ms()),
    });
    let committed_request = request.clone();
    let (status, committed_body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request,
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(committed_body["action"]["type"], "none");
    assert_eq!(
        committed_body["delivery"]["presentation"], "vod",
        "the commit acknowledgement must propagate through the public VOD engine"
    );
    let (replay_status, replay_body) = control_body(
        control_inner(
            fixture.state.clone(),
            session_id.clone(),
            Bytes::from(
                serde_json::to_vec(&committed_request).expect("serialize committed replay"),
            ),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(replay_status, StatusCode::OK);
    assert_eq!(
        replay_body, committed_body,
        "the durable receipt must replay the exact response after the predecessor retires"
    );

    let committed = fixture
        .state
        .store
        .media_session_route_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("committed route")
        .expect("the successor is now current");
    assert_eq!(committed.incarnation_id, staged.staged_incarnation_id);
    let draining_predecessor = fixture
        .state
        .store
        .media_session_route(&session_id)
        .await
        .expect("predecessor route after acknowledgement")
        .expect("the predecessor remains readable");
    assert_eq!(
        draining_predecessor.state, "active",
        "pointer advancement no longer retires the predecessor: it starts a drain, \
             and the predecessor keeps serving until its owner's tick passes the deadline"
    );
    assert!(
        fixture
            .state
            .store
            .staged_media_session_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("ledger read after acknowledgement")
            .is_none(),
        "commit removes the preparation ledger row"
    );

    let response = serde_json::from_str::<StartResponse>(&committed.response_json)
        .expect("the staged response must parse as the type every reader uses");
    assert!(
        response.control.is_some(),
        "without a bootstrap the successor's first control exchange is a 404"
    );
    assert_eq!(response.session_id, committed.session_id);

    let recipe = serde_json::from_str::<RemoteStartRequest>(&committed.recipe_json)
        .expect("the staged recipe must parse");
    let file = staged_source_file();
    assert_eq!(
        (recipe.source_size, recipe.source_mtime),
        (file.size, file.mtime),
        "`0/0` is the sentinel that refuses this successor a takeover forever"
    );
    assert_eq!(
        recipe.request.request_id.as_deref(),
        Some(recipe.incarnation_id.as_str()),
        "the envelope validator requires exactly this"
    );
    assert!(
        recipe.request.previous_session_id.is_none() && recipe.request.reopen_reason.is_none(),
        "a successor is its own generation, not a reopen of the one it replaces"
    );
}

#[tokio::test]
async fn a_timed_out_settlement_finishes_detached_and_replays_durably() {
    // Every wait inside an exchange is capped at four seconds whatever the
    // caller's deadline, so this only keeps a stalled host from using up the
    // deadline before the exchange starts waiting.
    const ADMISSION_MS: i64 = 60_000;
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    fixture
        .state
        .transcode
        .vod_for_test()
        .install_http_test_session(&session_id, staged_source_file(), dir.path())
        .await;
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let staged = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger read")
        .expect("a successor is staged");
    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec![
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.to_owned()
    ]);
    let (status, prepare_body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(ADMISSION_MS),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let action_id = prepare_body["action"]["action_id"]
        .as_str()
        .expect("Prepare action id")
        .to_owned();

    tokio::time::sleep(std::time::Duration::from_millis(260)).await;
    request.sequence = 2;
    request.capabilities = None;
    request.acknowledgement = Some(crate::playback_control::ActionAcknowledgement {
        action_id,
        state: crate::playback_control::AcknowledgementState::Committed,
        buffered_through_ms: None,
        // Echo the offer: a commit naming a different origin is refused.
        committed_media_origin_ms: prepare_body["action"]["media_origin_ms"].as_i64(),
        first_frame_unix_ms: Some(unix_ms()),
    });
    let pause = pause_next_preparation_settlement(&fixture.state, &route.incarnation_id);
    let request_body =
        Bytes::from(serde_json::to_vec(&request).expect("serialize timed-out acknowledgement"));
    // Once the settlement is held, the clock runs out for the request instead
    // of the test waiting.
    let (failed, held) = tokio::join!(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(ADMISSION_MS),
        ),
        async {
            let held = pause.reached().await;
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(4)).await;
            tokio::time::resume();
            held
        }
    );
    let (failed_status, _) = control_body(failed).await;
    assert_eq!(failed_status, StatusCode::SERVICE_UNAVAILABLE);
    // The request is over and its settlement has written nothing yet.
    let (_, settlement) =
        fixture_preparation_receipt(&route.incarnation_id, &staged.staged_incarnation_id)
            .expect("the timed-out request's settlement outlives it");
    assert_eq!(
        fixture
            .state
            .store
            .media_session_route_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("pointer after failed settlement")
            .expect("the predecessor stays current")
            .incarnation_id,
        route.incarnation_id
    );

    assert!(held.is_held(), "the settlement was pending for that read");
    held.release();
    // Join the detached task itself, before any retry exists. The bound is a
    // hang guard, not a latency budget.
    settlement
        .fixture_join_before(tokio::time::Instant::now() + Duration::from_secs(60))
        .await;
    assert!(
        settlement.fixture_original_closed(),
        "the detached settlement ends with a durable outcome"
    );
    let committed_before_retry = fixture
        .state
        .store
        .media_session_route_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("pointer after detached settlement")
        .expect("the detached settlement committed the successor");
    assert_eq!(
        committed_before_retry.incarnation_id, staged.staged_incarnation_id,
        "the timed-out request's detached task, not the retry, must advance the pointer"
    );
    let draining_predecessor = fixture
        .state
        .store
        .media_session_route(&session_id)
        .await
        .expect("predecessor after detached settlement")
        .expect("the predecessor remains readable");
    assert_eq!(
        draining_predecessor.state, "active",
        "the detached settlement starts the predecessor's drain rather than retiring it"
    );
    let retained_receipt = fixture
        .state
        .store
        .media_session_terminal_ack(&session_id, unix_ms())
        .await
        .expect("receipt after detached settlement")
        .expect("commit and its exact response are retained atomically");
    let retained_envelope: serde_json::Value =
        serde_json::from_str(&retained_receipt.response_json).expect("retained response JSON");
    let retained_body = retained_envelope["response"].clone();

    let (retry_status, retry_body) = control_body(
        control_inner(
            fixture.state.clone(),
            session_id,
            request_body,
            unix_ms().saturating_add(ADMISSION_MS),
        )
        .await,
    )
    .await;
    assert_eq!(retry_status, StatusCode::OK);
    assert_eq!(
        retry_body, retained_body,
        "the retry must replay the response retained before it arrived"
    );
}

#[tokio::test]
async fn a_failed_preparation_acknowledgement_aborts_and_frees_the_slot() {
    failed_preparation_acknowledgement_frees_slot(false).await;
}

#[tokio::test]
async fn a_preparation_acknowledgement_settles_the_slot_after_durable_cleanup() {
    failed_preparation_acknowledgement_frees_slot(true).await;
}

async fn failed_preparation_acknowledgement_frees_slot(cleaned_up: bool) {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    fixture
        .state
        .transcode
        .vod_for_test()
        .install_http_test_session(&session_id, staged_source_file(), dir.path())
        .await;
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let first_staged = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger read")
        .expect("a successor is staged")
        .staged_incarnation_id;

    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec![
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.to_owned()
    ]);
    let (status, prepare_body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let action_id = prepare_body["action"]["action_id"]
        .as_str()
        .expect("Prepare action id")
        .to_owned();

    if cleaned_up {
        // Model a deadline abort whose Store attempt failed, followed by
        // independent durable cleanup. No executor has settled the actor.
        let gate = fixture
            .state
            .transcode
            .session_preparation_gate(&session_id)
            .await
            .expect("preparation gate");
        assert!(
            gate.begin_abort_preparation_for_owner(&first_staged, route.owner_epoch)
                .await
        );
        assert!(fixture
            .state
            .store
            .abort_media_session_preparation(
                &route.principal,
                &route.playback_id,
                &plurx_core::domain::MediaSessionPreparationAbortRequest {
                    staged_incarnation_id: first_staged.clone(),
                    expected_predecessor_owner_node_id: route.owner_node_id.clone(),
                    expected_predecessor_owner_epoch: route.owner_epoch,
                    now_ms: unix_ms(),
                },
            )
            .await
            .expect("independent cleanup")
            .is_some());
    }

    tokio::time::sleep(std::time::Duration::from_millis(260)).await;
    request.sequence = 2;
    request.capabilities = None;
    request.acknowledgement = Some(crate::playback_control::ActionAcknowledgement {
        action_id,
        state: crate::playback_control::AcknowledgementState::Failed,
        buffered_through_ms: None,
        committed_media_origin_ms: None,
        first_frame_unix_ms: None,
    });
    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request,
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["action"]["type"], "none");
    assert_eq!(
        body["delivery"]["presentation"], "vod",
        "the abort acknowledgement must propagate through the public VOD engine"
    );
    assert_eq!(
        fixture
            .state
            .store
            .media_session_route_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("current route")
            .expect("the predecessor stays current")
            .incarnation_id,
        route.incarnation_id
    );
    assert!(fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger after abort")
        .is_none());

    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let replacement = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("replacement ledger read")
        .expect("the settled slot accepts another preparation");
    assert_ne!(replacement.staged_incarnation_id, first_staged);
}

/// The one arrangement that tells the three candidate resume points apart.
///
/// A session whose film begins at 00:01:30, a viewer 30 seconds into it,
/// and a client that has fetched 150 seconds of it:
///
/// | quantity | route-relative | absolute film time |
/// |---|---|---|
/// | session origin | — | 90 000 |
/// | accepted playhead | 30 000 | **120 000** |
/// | fetch frontier | 150 000 | 240 000 |
///
/// Each wrong answer lands on its own number, so no assertion here can
/// pass for the wrong reason: the fetch frontier gives 240 000, adding the
/// origin back to an already-absolute playhead gives 210 000, and the
/// predecessor's untouched `start_seconds` gives 0.
const RESUME_ORIGIN_MS: i64 = 90_000;
const RESUME_FETCHED_THROUGH_MS: i64 = 150_000;
const RESUME_ACCEPTED_PLAYHEAD_MS: i64 = 120_000;
const RESUME_FETCH_FRONTIER_MS: i64 = RESUME_ORIGIN_MS + RESUME_FETCHED_THROUGH_MS;
const RESUME_DOUBLE_COUNTED_ORIGIN_MS: i64 = RESUME_ORIGIN_MS + RESUME_ACCEPTED_PLAYHEAD_MS;

/// Every place a staged successor's timeline is written: the VOD route's
/// zero `media_origin_ms`, the recipe's absolute `start_seconds`, and the
/// bootstrap response's start and zero origin.
///
/// VOD media time already starts at film zero, so the resume point belongs
/// only in the request/bootstrap start. A nonzero origin would be added to
/// an already-absolute fetched frontier after owner loss. Staging is what
/// establishes these values; commit needs a separately accepted client
/// acknowledgement these tests deliberately do not supply.
async fn staged_resume_ms(
    fixture: &HlsDeliveryFixture,
    route: &MediaSessionRoute,
) -> (i64, f64, f64, i64) {
    let staged = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("ledger read")
        .expect("a successor is staged");
    let successor = fixture
        .state
        .store
        .media_session_route_by_incarnation(&staged.staged_incarnation_id)
        .await
        .expect("staged route")
        .expect("successor");
    let recipe =
        serde_json::from_str::<RemoteStartRequest>(&successor.recipe_json).expect("recipe");
    let bootstrap = serde_json::from_str::<StartResponse>(&successor.response_json)
        .expect("the staged response parses as a StartResponse");
    (
        successor.media_origin_ms,
        recipe.request.start_seconds,
        bootstrap.start_seconds,
        bootstrap.media_origin_ms.unwrap_or_default(),
    )
}

// Allocation identity only: this fixture does not establish a finite
// controller/task peak or supply any native closure authority.
#[tokio::test]
async fn preparation_context_shares_service_and_request_allocations() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    let services = PreparationSettlementServices::fixture(&fixture.state);
    assert!(services.fixture_shares_original_handles(&fixture.state));
    assert_eq!(services.node_id(), fixture.state.node_id);
    assert!(!services.node_id().is_empty());
    assert_ne!(services.node_id().as_ptr(), fixture.state.node_id.as_ptr());
    let node_id_allocation = services.node_id().as_ptr();
    let gate = fixture
        .state
        .transcode
        .session_preparation_gate(&session_id)
        .await
        .expect("original preparation gate");
    let context = Arc::new(PreparationSettlementContext {
        gate,
        start: control_start_response(&route).expect("control start"),
        recipe: serde_json::from_str(&route.recipe_json).expect("control recipe"),
        request: control_request(route.incarnation_id.clone()),
        route,
        status: None,
        _allocation: None,
        state: services,
    });
    let request_allocation = context.request.client_instance_id.as_ptr();
    let route_allocation = context.route.recipe_json.as_ptr();
    let continuation = Arc::clone(&context);
    assert!(Arc::ptr_eq(&context, &continuation));
    assert!(Arc::ptr_eq(&context.state, &continuation.state));
    assert_eq!(continuation.state.node_id().as_ptr(), node_id_allocation);
    assert_eq!(
        continuation.request.client_instance_id.as_ptr(),
        request_allocation
    );
    assert_eq!(continuation.route.recipe_json.as_ptr(), route_allocation);
    drop(context);
    assert!(continuation
        .state
        .fixture_shares_original_handles(&fixture.state));
    assert_eq!(
        continuation.request.client_instance_id.as_ptr(),
        request_allocation
    );
    assert_eq!(continuation.route.recipe_json.as_ptr(), route_allocation);
    assert_eq!(continuation.state.node_id().as_ptr(), node_id_allocation);
}

#[tokio::test]
async fn original_preparation_abort_requires_same_store_receipt_and_positive_join() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    let (_, staged) = acknowledge_rolling_preparation(
        &fixture,
        &session_id,
        &route,
        crate::playback_control::AcknowledgementState::Failed,
        0,
    )
    .await;
    let (key, receipt) = fixture_preparation_receipt(&route.incarnation_id, &staged)
        .expect("same original retained operation");
    assert!(
        receipt.fixture_original_closed(),
        "Store outcome and original join are both required"
    );
    let context = receipt
        .fixture_context_weak()
        .expect("same original context");
    let now = std::time::Instant::now();
    assert!(!fixture_prune_preparation(&key, now));
    assert!(fixture_prune_preparation(
        &key,
        now + Duration::from_millis(crate::playback_control::TERMINAL_ACK_REPLAY_TTL_MS as u64 + 1)
    ));
    assert!(
        context.upgrade().is_some(),
        "receipt alias keeps the original context alive"
    );
    drop(receipt);
    assert!(context.upgrade().is_none());
    // This is logical controller/context reclamation, never evidence that
    // a separately owned successor native process or role is extinct.
}

#[tokio::test]
async fn cancelled_preparation_join_retains_original_handle_and_unknown_context() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    let context = Arc::new(PreparationSettlementContext {
        gate: fixture
            .state
            .transcode
            .session_preparation_gate(&session_id)
            .await
            .expect("original gate"),
        start: control_start_response(&route).expect("start"),
        recipe: serde_json::from_str(&route.recipe_json).expect("recipe"),
        request: control_request(route.incarnation_id.clone()),
        route,
        status: None,
        _allocation: None,
        state: PreparationSettlementServices::fixture(&fixture.state),
    });
    let weak = Arc::downgrade(&context);
    let (release, wait) = tokio::sync::oneshot::channel();
    // This actual task performs no Store operation and returns no receipt.
    // It cannot manufacture a successful cleanup result.
    let receipt = PreparationSettlementReceipt::fixture_uncertain(context, wait);
    assert!(tokio::time::timeout(
        Duration::from_millis(10),
        receipt.fixture_join_before(tokio::time::Instant::now() + Duration::from_secs(30))
    )
    .await
    .is_err());
    assert!(
        receipt.fixture_original_registered(),
        "cancellation detached the sole original handle"
    );
    assert!(weak.upgrade().is_some());
    release.send(()).expect("release original task");
    receipt
        .fixture_join_before(tokio::time::Instant::now() + Duration::from_secs(2))
        .await;
    assert!(!receipt.fixture_original_registered());
    assert!(
        !receipt.fixture_original_closed(),
        "a positive join without Store evidence is Unknown"
    );
    assert!(!receipt.fixture_expired(std::time::Instant::now() + Duration::from_secs(120)));
    assert!(
        weak.upgrade().is_some(),
        "Unknown cannot prune its original context"
    );
    drop(receipt);
    assert!(
        weak.upgrade().is_none(),
        "fixture task/frame was not joined"
    );
}

#[tokio::test]
async fn canonical_preparation_answer_keeps_context_through_rewritten_body_aliases() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) = staging_fixture(dir.path()).await;
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &staged_candidate_request(),
        Some(&staged_source_file()),
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
        },
    )
    .await;
    let staged = fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("original ledger")
        .expect("staged successor")
        .staged_incarnation_id;
    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec![
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.to_owned()
    ]);
    let (status, offer) = control_body(
        control_local_inner(&fixture.state, &route, request.clone(), unix_ms() + 4_000).await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(260)).await;
    request.sequence = 2;
    request.capabilities = None;
    request.acknowledgement = Some(crate::playback_control::ActionAcknowledgement {
        action_id: offer["action"]["action_id"]
            .as_str()
            .expect("offer action")
            .to_owned(),
        state: crate::playback_control::AcknowledgementState::Committed,
        buffered_through_ms: None,
        committed_media_origin_ms: offer["action"]["media_origin_ms"].as_i64(),
        first_frame_unix_ms: Some(unix_ms()),
    });
    let mut response =
        control_local_inner(&fixture.state, &route, request, unix_ms() + 4_000).await;
    assert_eq!(response.status(), StatusCode::OK);
    let (key, receipt) =
        fixture_preparation_receipt(&route.incarnation_id, &staged).expect("original controller");
    assert!(receipt.fixture_original_closed());
    let context = receipt.fixture_context_weak().expect("original context");
    // Force the real public JSON rewrite without inventing a processing
    // report. Its parser may decline the header; the body still rewrites.
    response.headers_mut().insert(
        "x-plurx-dv-processing",
        axum::http::HeaderValue::from_static("unavailable"),
    );
    let response = public_control_processing(response).await;
    let body = response.into_body();
    let now = std::time::Instant::now();
    assert!(!fixture_prune_preparation(&key, now));
    assert!(fixture_prune_preparation(
        &key,
        now + Duration::from_millis(crate::playback_control::TERMINAL_ACK_REPLAY_TTL_MS as u64 + 1)
    ));
    drop(receipt);
    assert!(
        context.upgrade().is_some(),
        "actual body owner lost original context"
    );
    let bytes = axum::body::to_bytes(body, crate::playback_control::MAX_RESPONSE_BYTES)
        .await
        .expect("original response bytes");
    let last_alias = bytes.clone();
    drop(bytes);
    assert!(
        context.upgrade().is_some(),
        "last Bytes alias released context too early"
    );
    drop(last_alias);
    assert!(
        context.upgrade().is_none(),
        "canonical answer/context survived its final consumer"
    );
}
