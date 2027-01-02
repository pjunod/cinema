/// P1-6. The successor resumes **where the viewer is**, not at the
/// predecessor's original start and not at its fetch frontier.
///
/// The original start was always excluded — `candidate_request` clones the
/// predecessor's request and overwrites only the selection, so committing
/// its `start_seconds` restarts the film for a viewer forty minutes in.
/// The frontier is what this test now also excludes: `fetched_through_ms`
/// reaches the *end* of a segment the moment the client asks for it and
/// survives prefetch, retry and backward seeks, so a successor staged
/// there begins past film the viewer has never been shown. That is the
/// forward jump a prepared handoff exists to prevent, which is why the
/// frontier assertion this replaces was pinning the defect in place.
#[tokio::test]
async fn a_staged_successor_resumes_at_the_accepted_playhead_not_the_fetch_frontier() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, mut route) = staging_fixture(dir.path()).await;
    route.media_origin_ms = RESUME_ORIGIN_MS;
    route.fetched_through_ms = RESUME_FETCHED_THROUGH_MS;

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
            film_time_ms: RESUME_ACCEPTED_PLAYHEAD_MS,
            desired_digest: None,
        },
    )
    .await;

    let (origin_ms, start_seconds, bootstrap_start_seconds, bootstrap_origin_ms) =
        staged_resume_ms(&fixture, &route).await;
    assert_ne!(
        origin_ms, RESUME_FETCH_FRONTIER_MS,
        "the fetch frontier is a high-water mark, never a presentation time"
    );
    assert_ne!(
        origin_ms, RESUME_DOUBLE_COUNTED_ORIGIN_MS,
        "the accepted playhead is already absolute — the origin is in it once"
    );
    assert_eq!(
        origin_ms, 0,
        "a VOD successor keeps film zero as its origin"
    );
    assert_eq!(
        bootstrap_origin_ms, 0,
        "the bootstrap must expose the same VOD origin as the durable route"
    );
    assert!(
        (start_seconds - RESUME_ACCEPTED_PLAYHEAD_MS as f64 / 1_000.0).abs() < 0.001,
        "the recipe must agree with the row, not restart at {}",
        staged_candidate_request().start_seconds,
    );
    assert!(
        (bootstrap_start_seconds - RESUME_ACCEPTED_PLAYHEAD_MS as f64 / 1_000.0).abs() < 0.001,
        "the bootstrap the client reads must agree with the row too"
    );
}

#[tokio::test]
async fn a_prepared_browser_successor_keeps_the_normal_release_grace() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, session_id, route) =
        staging_fixture_for_playback(dir.path(), &unique_playback_id("prepare-transport")).await;
    let mut candidate = staged_candidate_request();
    candidate.playback_id.clone_from(&route.playback_id);
    candidate.transport = Some("hlsjs".to_owned());
    let source = staged_source_file();
    candidate.hdr10 = false;
    assert_eq!(
        super::preparation::prepared_transport(&candidate, &source).as_deref(),
        Some("hlsjs")
    );
    candidate.hdr10 = true;
    stage_prepared_successor(
        &fixture.state,
        &session_id,
        &route,
        &staged_predecessor_recipe(&route),
        &candidate,
        Some(&source),
        AcceptedAsk {
            platform: Some(crate::playback_control::ClientPlatform::Web),
            prepared_proof: None,
            planning_registration: None,
            quality_intent: None,
            planning_cancellation: None,
            film_time_ms: RESUME_ACCEPTED_PLAYHEAD_MS,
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
    let successor = fixture
        .state
        .store
        .media_session_route_by_incarnation(&staged.staged_incarnation_id)
        .await
        .expect("staged route")
        .expect("successor");
    assert_eq!(
        exact_release_class(&successor),
        crate::transcode::ReleaseClass::Conservative
    );
}

/// The same proof at the **production control-to-staging boundary**.
///
/// The helper test above would still pass if the exchange handed it the
/// wrong number, because nothing in it exercises the capture. This drives
/// two real `control_local_inner` exchanges — the first establishing a
/// preparation-capable client and a delivered selection, the second asking
/// for a height that crosses both resolution and delivery method — and
/// lets the detached candidate run exactly as production spawns it.
#[tokio::test]
async fn the_control_seam_stages_from_the_accepted_playhead_not_the_route_frontier() {
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, _session_id, mut route) = staging_fixture(dir.path()).await;
    route.media_origin_ms = RESUME_ORIGIN_MS;
    route.fetched_through_ms = RESUME_FETCHED_THROUGH_MS;
    fixture.set_delivered_bps_for_test(10_000_000);

    let mut request = preparing_control_request(&route);
    // A viewer 30 seconds into this session whose client has already
    // fetched 150 seconds of it: the two numbers the resume must tell
    // apart, carried on the envelope the exchange accepts.
    request.position_ms = RESUME_ACCEPTED_PLAYHEAD_MS;
    request.buffered_through_ms = RESUME_FETCH_FRONTIER_MS;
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

    pace_control_exchanges().await;
    request.sequence = 2;
    request.selection.quality = crate::playback_control::QualitySelection::Manual { height: 1080 };
    let (status, _) = control_body(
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
    await_preparation_candidate(&fixture.state, &route).await;

    let (origin_ms, start_seconds, bootstrap_start_seconds, bootstrap_origin_ms) =
        staged_resume_ms(&fixture, &route).await;
    assert_eq!(
        origin_ms, 0,
        "the exchange cannot turn an absolute resume point into a second VOD origin"
    );
    assert_eq!(bootstrap_origin_ms, 0);
    let expected_seconds = RESUME_ACCEPTED_PLAYHEAD_MS as f64 / 1_000.0;
    assert!((start_seconds - expected_seconds).abs() < 0.001);
    assert!((bootstrap_start_seconds - expected_seconds).abs() < 0.001);
}

/// A backward seek is the case the fetch frontier cannot survive: the
/// client has already fetched far past where the viewer just asked to go,
/// so the frontier stays high while the intended position drops. Resuming
/// at the frontier would drop the viewer back at the point they seeked
/// *away from*.
///
/// `seek_target_ms` wins over `position_ms` here for the reason
/// `ControlRequestV1::validate` anchors the buffer on it: mid-seek the
/// reported position is still the old one.
#[tokio::test]
async fn a_backward_seek_stages_from_the_seek_target_at_the_control_seam() {
    const SEEK_TARGET_MS: i64 = 105_000;
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, _session_id, mut route) = staging_fixture(dir.path()).await;
    route.media_origin_ms = RESUME_ORIGIN_MS;
    route.fetched_through_ms = RESUME_FETCHED_THROUGH_MS;
    fixture.set_delivered_bps_for_test(10_000_000);

    let mut request = preparing_control_request(&route);
    request.position_ms = 200_000;
    request.buffered_through_ms = RESUME_FETCH_FRONTIER_MS;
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

    pace_control_exchanges().await;
    request.sequence = 2;
    // Still reporting the old position, as a seeking client does.
    request.render_state = crate::playback_control::RenderState::Seeking;
    request.seek_target_ms = Some(SEEK_TARGET_MS);
    request.selection.quality = crate::playback_control::QualitySelection::Manual { height: 1080 };
    let (status, _) = control_body(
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
    await_preparation_candidate(&fixture.state, &route).await;

    let (origin_ms, start_seconds, bootstrap_start_seconds, bootstrap_origin_ms) =
        staged_resume_ms(&fixture, &route).await;
    assert_eq!(
        origin_ms, 0,
        "a backward seek changes the requested start, not the VOD timeline origin"
    );
    assert_eq!(bootstrap_origin_ms, 0);
    let expected_seconds = SEEK_TARGET_MS as f64 / 1_000.0;
    assert!((start_seconds - expected_seconds).abs() < 0.001);
    assert!((bootstrap_start_seconds - expected_seconds).abs() < 0.001);
}

/// A resume is bounded by the film, not by what `validate` will accept.
///
/// `validate` deliberately allows one target duration of slack past the
/// end so a client reporting the final segment's *end* is not refused, and
/// this value is client-reported rather than derived from what the server
/// observed itself delivering. Staging past the end would hold this
/// playback's one preparation slot, a durable row and an admission slot
/// for a full `PREPARATION_DEADLINE_MS` on a resume nobody can reach.
///
/// 2 000 ms of slack is the smallest the clamp in `validate` can be, so
/// this position is accepted whatever the fixture's target duration.
#[tokio::test]
async fn a_resume_past_the_end_of_the_film_is_bounded_by_the_film() {
    const FIXTURE_DURATION_MS: i64 = 6_000_000;
    let dir = crate::test_tempdir().expect("state dir");
    let (fixture, _session_id, route) = staging_fixture(dir.path()).await;
    fixture.set_delivered_bps_for_test(10_000_000);

    let mut request = preparing_control_request(&route);
    request.position_ms = FIXTURE_DURATION_MS + 2_000;
    request.buffered_through_ms = FIXTURE_DURATION_MS + 2_000;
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
    assert_eq!(
        status,
        StatusCode::OK,
        "the envelope itself is valid — the bound under test is the resume, not the exchange"
    );

    pace_control_exchanges().await;
    request.sequence = 2;
    request.selection.quality = crate::playback_control::QualitySelection::Manual { height: 1080 };
    let (status, _) = control_body(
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
    await_preparation_candidate(&fixture.state, &route).await;

    let (origin_ms, start_seconds, bootstrap_start_seconds, bootstrap_origin_ms) =
        staged_resume_ms(&fixture, &route).await;
    assert_eq!(
        origin_ms, 0,
        "bounding the requested start must not move the VOD timeline origin"
    );
    assert_eq!(bootstrap_origin_ms, 0);
    let expected_seconds = FIXTURE_DURATION_MS as f64 / 1_000.0;
    assert!((start_seconds - expected_seconds).abs() < 0.001);
    assert!((bootstrap_start_seconds - expected_seconds).abs() < 0.001);
}

// -----------------------------------------------------------------
// M0 — `delivery.preparation` and supersession cancellation.
// -----------------------------------------------------------------

/// One `plurx_playback_preparation_cancelled_total` bucket.
///
/// Read out of the rendered exposition rather than through a private
/// accessor, because there is no snapshot for this counter and because
/// reading the text also proves the block is emitted under the label a
/// dashboard would query. The counter is process-global and these tests run
/// in parallel with each other, so every assertion against it is "grew",
/// never "grew by one".
fn cancelled_total(reason: &str) -> u64 {
    let needle = format!("plurx_playback_preparation_cancelled_total{{reason=\"{reason}\"}} ");
    crate::playback_control::prometheus()
        .lines()
        .find_map(|line| line.strip_prefix(needle.as_str()))
        .expect("the cancelled counter names this reason")
        .trim()
        .parse()
        .expect("a counter value")
}

/// The tri-state this milestone added, as a client reads it off the wire.
fn preparation_state(body: &serde_json::Value) -> String {
    body["delivery"]["preparation"]
        .as_str()
        .expect("a build that evaluated the slot must answer the field")
        .to_owned()
}

async fn accepted_exchange(
    fixture: &HlsDeliveryFixture,
    route: &MediaSessionRoute,
    request: &crate::playback_control::ControlRequestV1,
) -> serde_json::Value {
    let (status, body) = control_body(
        control_local_inner(
            &fixture.state,
            route,
            request.clone(),
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "exchange refused: {body}");
    body
}

/// The executor `stage_prepared_successor_with_prime` builds, built the
/// same way, so a registered entry settles through the real store calls.
async fn preparation_executor(
    fixture: &HlsDeliveryFixture,
    session_id: &str,
    route: &MediaSessionRoute,
) -> crate::playback_control::PreparationExecutor {
    let gate = fixture
        .state
        .transcode
        .session_preparation_gate(session_id)
        .await
        .expect("the live predecessor owns a preparation gate");
    crate::playback_control::PreparationExecutor::new(
        Arc::clone(&fixture.state.store),
        gate,
        route.principal.clone(),
        route.playback_id.clone(),
        route.owner_node_id.clone(),
        route.owner_epoch,
    )
}

/// A preparation row of the shape the real staging path writes.
fn preparation_row(
    fixture: &HlsDeliveryFixture,
    route: &MediaSessionRoute,
    staged_incarnation_id: &str,
) -> plurx_core::domain::MediaSessionPreparation {
    let staged_session_id = uuid::Uuid::new_v4().to_string();
    let staged_request = crate::transcode::SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        file_id: fixture.file_id(),
        playback_id: route.playback_id.clone(),
        request_id: Some(staged_incarnation_id.to_owned()),
        ..staged_candidate_request()
    };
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
        playlist_url: format!("/api/v1/hls/{staged_session_id}/index.m3u8"),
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
            staged_incarnation_id,
            1,
            crate::playback_control::VOD_LEASE_TIMEOUT_MS,
        ),
        plan_notes: Vec::new(),
    };
    let now_ms = unix_ms();
    plurx_core::domain::MediaSessionPreparation {
        quality_cancellation_key: None,
        expected_desired_revision: None,
        incarnation_id: staged_incarnation_id.to_owned(),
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
            incarnation_id: staged_incarnation_id.to_owned(),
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
    }
}

/// A reserved-and-registered successor: the durable row exists and the
/// registry names it, which is the state a real candidate is in between
/// `register_active_preparation` and its commit.
///
/// `register_test_preparation` rather than `stage_prepared_successor`
/// deliberately: the stage-only helper never registers, so a cancellation
/// test built on it would be cancelling an empty registry and would pass
/// with the edge under test deleted.
async fn registered_preparation(
    fixture: &HlsDeliveryFixture,
    session_id: &str,
    route: &MediaSessionRoute,
) -> (
    plurx_core::domain::MediaSessionPreparation,
    crate::playback_control::PreparationExecutor,
    tokio_util::sync::CancellationToken,
) {
    let executor = preparation_executor(fixture, session_id, route).await;
    let preparation = preparation_row(fixture, route, &uuid::Uuid::new_v4().to_string());
    assert!(
        executor
            .reserve(&preparation)
            .await
            .expect("reserve the successor's durable row"),
        "the fixture must be able to reserve, or the settlement below has nothing to abort"
    );
    let cancelled = register_test_preparation(
        fixture.state.clone(),
        executor.clone(),
        preparation.clone(),
        PreparationPurpose::SelectionChange,
    );
    assert!(
        active_preparation(&preparation.incarnation_id).is_some(),
        "the registry must actually name this successor before anything cancels it"
    );
    (preparation, executor, cancelled)
}

/// The route a reopen activates: a second incarnation of the same playback,
/// fenced on the one it replaces.
async fn activate_superseding_route(
    fixture: &HlsDeliveryFixture,
    predecessor: &MediaSessionRoute,
) -> MediaSessionRoute {
    let session_id = uuid::Uuid::new_v4().to_string();
    let incarnation_id = uuid::Uuid::new_v4().to_string();
    let request = crate::transcode::SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        file_id: fixture.file_id(),
        playback_id: predecessor.playback_id.clone(),
        request_id: Some(incarnation_id.clone()),
        previous_session_id: Some(predecessor.session_id.clone()),
        ..staged_candidate_request()
    };
    let recipe = RemoteStartRequest {
        retained_output: None,
        retained_output_receiver: None,
        candidate_catalog: None,
        candidate_id: None,
        presentation_target: None,
        decoder_caps: None,
        protocol_version: crate::media_pool::PROTOCOL_VERSION,
        incarnation_id: incarnation_id.clone(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
            user_id: predecessor
                .principal
                .local_user_id()
                .expect("local test principal"),
        },
        source_size: 1,
        source_mtime: 1,
        typeless_playlist: false,
        library_channel: None,
        request: request.clone(),
    };
    let start = StartResponse {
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
        session_id: session_id.clone(),
        playlist_url: format!("/api/v1/hls/{session_id}/index.m3u8"),
        duration_ms: Some(6_000_000),
        start_seconds: 0.0,
        media_origin_ms: Some(0),
        height: 1080,
        encoder: "test".to_owned(),
        vod: true,
        startup_seek_ready_ms: None,
        ladder: Vec::new(),
        prior_kbps: None,
        delivered_dynamic_range: Some("sdr".to_owned()),
        delivered_dolby_vision_profile: None,
        delivered_hdr10plus: None,
        control: crate::playback_control::ControlBootstrap::new(
            &session_id,
            &incarnation_id,
            1,
            crate::playback_control::VOD_LEASE_TIMEOUT_MS,
        ),
        plan_notes: Vec::new(),
    };
    let now_ms = unix_ms();
    activate_ready(
        &fixture.store,
        MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id,
            session_id,
            principal: predecessor.principal.clone(),
            playback_id: predecessor.playback_id.clone(),
            expected_predecessor_incarnation_id: Some(predecessor.incarnation_id.clone()),
            fence_predecessor: true,
            request_id: None,
            request_fingerprint: request.durable_intent_fingerprint(&predecessor.principal),
            owner_node_id: fixture.state.node_id.clone(),
            lease_expires_at_ms: now_ms.saturating_add(900_000),
            recipe_json: serde_json::to_string(&recipe).expect("recipe"),
            response_json: serde_json::to_string(&start).expect("response"),
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms,
        },
    )
    .await
}

/// Run the supersession cancel at its real call site.
///
/// `settle_activation_predecessor` is the one place M0 calls it, and it
/// calls it above the `predecessor_incarnation` early return, so a plain
/// create reaches it too. Passing `None` here is a create that named no
/// predecessor; the function then returns as soon as the cancel has run.
async fn settle_activation(
    fixture: &HlsDeliveryFixture,
    predecessor_incarnation: Option<String>,
    successor: &MediaSessionRoute,
) -> Result<(), ApiError> {
    let authority = crate::serving_fence::ServingAuthority::always_ready();
    let admitted = authority.admit().expect("an admitted serving generation");
    settle_activation_predecessor(
        &fixture.state,
        predecessor_incarnation,
        successor.clone(),
        authority,
        admitted,
        None,
    )
    .await
}

#[tokio::test]
async fn terminal_successor_releases_armed_handoff_without_publication() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("terminal-handoff-successor");
    let (fixture, session_id, mut successor) =
        staging_fixture_for_playback(dir.path(), &playback_id).await;
    successor.publication_ready_at_ms = unix_ms() + 60_000;
    let authority = crate::serving_fence::ServingAuthority::always_ready();
    let admitted = authority.admit().expect("serving generation");
    let permits = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
    let permit = permits.clone().acquire_owned().await.expect("permit");
    let state = fixture.state.clone();
    let waiter = tokio::spawn(async move {
        let _permit = permit;
        settle_armed_activation_handoff(
            &state,
            uuid::Uuid::new_v4().to_string(),
            successor,
            authority,
            admitted,
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        !waiter.is_finished(),
        "an active successor must keep waiting"
    );
    assert_eq!(permits.available_permits(), 0);
    fixture
        .state
        .store
        .end_media_session(&session_id, "deleted", unix_ms())
        .await
        .expect("durable terminal successor");
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(3), waiter)
            .await
            .expect("terminal successor must release promptly")
            .expect("handoff task")
    );
    assert_eq!(permits.available_permits(), 1);
    let terminal = fixture
        .state
        .store
        .media_session_route(&session_id)
        .await
        .expect("route lookup")
        .expect("terminal route");
    assert_eq!(terminal.state, "ended");
    assert_eq!(
        terminal.publication_ready_at_ms,
        plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
    );
}

/// Wait for a settlement to have taken the successor's durable row.
async fn await_aborted_preparation_row(
    fixture: &HlsDeliveryFixture,
    staged_incarnation_id: &str,
) -> MediaSessionRoute {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(row) = fixture
                .state
                .store
                .media_session_route_by_incarnation(staged_incarnation_id)
                .await
                .expect("staged route read")
            {
                if row.state == "ended" {
                    break row;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the settlement aborted or discarded the durable row")
}

/// The dispatching exchange answers `staging` and `action: none` together.
///
/// Both halves in the same response are the point. `action: none` on its
/// own is what the client already saw before this milestone, and a client
/// that is told only that has no reason not to reopen — which is the reopen
/// the whole effort exists to retire. The first exchange is asserted too,
/// so the test cannot pass on a build that answers `staging` always.
#[tokio::test]
async fn delivery_preparation_says_staging_on_the_exchange_that_dispatched() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("preparation-dispatch");
    let (fixture, _session_id, route) =
        staging_fixture_for_playback(dir.path(), &playback_id).await;
    fixture.set_delivered_bps_for_test(10_000_000);

    let mut request = preparing_control_request(&route);
    let opening = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(
        preparation_state(&opening),
        "none",
        "the session's own opening ask is not a change and builds nothing",
    );

    pace_control_exchanges().await;
    request.sequence = 2;
    request.capabilities = None;
    request.selection.quality = crate::playback_control::QualitySelection::Manual { height: 1080 };
    let dispatched = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(
        dispatched["action"]["type"], "none",
        "the exchange that dispatches announces nothing — the stage is detached",
    );
    assert_eq!(
        preparation_state(&dispatched),
        "staging",
        "and the same response has to say so, or the client reopens",
    );

    await_preparation_candidate(&fixture.state, &route).await;
}

/// The window `PendingCandidateGuard` exists for.
///
/// Between the dispatch and the registry entry a candidate does a settings
/// read, a source read and its planning, and an exchange landing in there
/// has neither a dispatch of its own nor an entry to read. This parks a
/// candidate in that window for longer than two client polls and drives two
/// exchanges through it; deleting the pending-candidate clause from the
/// emit rule makes both of them answer `none`.
///
/// Then two endings for the same window: a plan that fails, after which the
/// client must be told to stop waiting, and a supersession, after which the
/// task must exit through `record_preparation_staged(false)` having staged
/// nothing and left no marker.
#[tokio::test]
async fn delivery_preparation_stays_staging_while_the_candidate_is_planning() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("preparation-planning");
    let (fixture, _session_id, route) =
        staging_fixture_for_playback(dir.path(), &playback_id).await;
    fixture.set_delivered_bps_for_test(10_000_000);

    // Longer than the two 260 ms polls below, and it refuses at the end:
    // this half of the test is about the window, not about what a
    // successful plan produces.
    fault_preparation_planning(
        &fixture.state,
        &playback_id,
        std::time::Duration::from_millis(1_500),
        true,
    );

    let mut request = preparing_control_request(&route);
    let _ = accepted_exchange(&fixture, &route, &request).await;

    pace_control_exchanges().await;
    request.sequence = 2;
    request.capabilities = None;
    request.selection.quality = crate::playback_control::QualitySelection::Manual { height: 1080 };
    let dispatched = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(preparation_state(&dispatched), "staging");

    for sequence in 3..=4_u64 {
        pace_control_exchanges().await;
        request.sequence = sequence;
        let polled = accepted_exchange(&fixture, &route, &request).await;
        assert_eq!(
            polled["action"]["type"], "none",
            "exchange {sequence} has nothing to announce yet",
        );
        assert_eq!(
            preparation_state(&polled),
            "staging",
            "exchange {sequence} landed while the candidate was still planning: \
                 it dispatched nothing itself and no successor is registered, so only \
                 the pending-candidate marker can answer for it",
        );
    }

    await_preparation_candidate(&fixture.state, &route).await;
    assert!(
        pending_candidate_for_playback(&playback_id).is_none(),
        "the guard drops with the task, so the marker cannot outlive it",
    );
    pace_control_exchanges().await;
    request.sequence = 5;
    let after_failure = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(
        preparation_state(&after_failure),
        "none",
        "a plan that failed leaves nothing being built, and a client waiting for a \
             handoff that will never come must be told to stop",
    );

    // Same window, superseded instead of failed. A different height, so the
    // ask is undispatched again and a second candidate is spawned.
    fault_preparation_planning(
        &fixture.state,
        &playback_id,
        std::time::Duration::from_millis(1_500),
        false,
    );
    pace_control_exchanges().await;
    request.sequence = 6;
    request.selection.quality = crate::playback_control::QualitySelection::Manual { height: 720 };
    let redispatched = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(preparation_state(&redispatched), "staging");

    let refused_before = crate::playback_control::preparation_staged_snapshot().refused;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    cancel_preparations_for_superseded_predecessor(&playback_id, None);
    await_preparation_candidate(&fixture.state, &route).await;

    assert!(
        pending_candidate_for_playback(&playback_id).is_none(),
        "the superseded candidate's marker goes with its guard",
    );
    assert!(
        fixture
            .state
            .store
            .staged_media_session_for_playback(&route.principal, &playback_id)
            .await
            .expect("ledger read")
            .is_none(),
        "a candidate superseded mid-flight must not reach the ledger",
    );
    assert!(
        crate::playback_control::preparation_staged_snapshot().refused > refused_before,
        "and it must exit through record_preparation_staged(false), not silently",
    );
}

/// `offered` is a restatement of the action, not a second opinion about the
/// slot: the exchange that carries `Prepare` answers `offered`, and nothing
/// else in the emit rule is true at that moment — no dispatch, no pending
/// marker, no registered successor — so the answer can only come from the
/// action.
#[tokio::test]
async fn delivery_preparation_says_offered_with_the_prepare_action() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("preparation-offered");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback_id).await;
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
        &crate::transcode::SessionRequest {
            dv_processing_destination: None,
            retain_output: None,
            dv_refit_digest: None,
            continuous_media: None,
            quality_catalog: None,
            candidate_context: None,
            accepted_processed_ask: None,
            hdr10plus_known_peak: false,
            vod_only: false,
            passive_vod: false,
            finite_bitrate_limit_bps: None,
            playback_id: playback_id.clone(),
            ..staged_candidate_request()
        },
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
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.to_owned()
    ]);
    assert!(
        pending_candidate_for_playback(&playback_id).is_none()
            && !has_active_preparation_for_ask(&playback_id, &request.selection.desired().digest(),),
        "the staging helper registers nothing, so `offered` cannot come from `staging`'s sources",
    );
    let announced = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(announced["action"]["type"], "prepare");
    assert_eq!(preparation_state(&announced), "offered");
}

/// `none` on an empty slot, and `none` on an `end` — even with a successor
/// sitting in the ledger.
///
/// The second half is the one worth having. `End`'s owner-local transaction
/// aborts whatever the session held, so the staged row is not work being
/// done for this ask however durable it looks; the identical state answers
/// `offered` on a non-terminal exchange, which
/// `delivery_preparation_says_offered_with_the_prepare_action` pins.
#[tokio::test]
async fn delivery_preparation_says_none_when_the_slot_is_empty() {
    let dir = crate::test_tempdir().expect("state dir");
    let empty_playback = unique_playback_id("preparation-empty");
    let (empty, _empty_session, empty_route) =
        staging_fixture_for_playback(dir.path(), &empty_playback).await;
    let idle = accepted_exchange(
        &empty,
        &empty_route,
        &preparing_control_request(&empty_route),
    )
    .await;
    assert_eq!(
        preparation_state(&idle),
        "none",
        "nothing has been asked for and nothing is being built",
    );

    // A second fixture rather than a second exchange on the first: the End
    // below is this session's only exchange, so nothing it is refused for
    // could be a fence left behind by an earlier one.
    let ending_playback = unique_playback_id("preparation-ending");
    let (fixture, session_id, route) =
        staging_fixture_for_playback(dir.path(), &ending_playback).await;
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
        &crate::transcode::SessionRequest {
            dv_processing_destination: None,
            retain_output: None,
            dv_refit_digest: None,
            continuous_media: None,
            quality_catalog: None,
            candidate_context: None,
            accepted_processed_ask: None,
            hdr10plus_known_peak: false,
            vod_only: false,
            passive_vod: false,
            finite_bitrate_limit_bps: None,
            playback_id: ending_playback.clone(),
            ..staged_candidate_request()
        },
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
            .staged_media_session_for_playback(&route.principal, &ending_playback)
            .await
            .expect("ledger read")
            .is_some(),
        "the ledger has to hold a successor, or the End below proves nothing",
    );

    let mut ending = preparing_control_request(&route);
    ending.demand = crate::playback_control::PlaybackDemand::End;
    ending.render_state = crate::playback_control::RenderState::Ended;
    ending.playback_rate = 0.0;
    let ended = accepted_exchange(&fixture, &route, &ending).await;
    assert_eq!(
        preparation_state(&ended),
        "none",
        "End announces no successor and aborts the slot, so nothing is being built \
             for this ask however durable the ledger row looks",
    );
}

/// Register a successor for this playback with a recorded ask, and no
/// durable row: these tests are about what an exchange *says*, not about
/// what a settlement does. The caller takes the entry back out.
async fn register_successor_for_ask(
    fixture: &HlsDeliveryFixture,
    session_id: &str,
    route: &MediaSessionRoute,
    asked: Option<&str>,
) -> String {
    let executor = preparation_executor(fixture, session_id, route)
        .await
        .asking(asked.map(str::to_owned));
    let incarnation_id = uuid::Uuid::new_v4().to_string();
    let preparation = preparation_row(fixture, route, &incarnation_id);
    let _cancelled = register_test_preparation(
        fixture.state.clone(),
        executor,
        preparation,
        PreparationPurpose::SelectionChange,
    );
    assert!(
        active_preparation(&incarnation_id).is_some(),
        "the registry must actually name this successor, or the clause under test \
             is being read against an empty map",
    );
    incarnation_id
}

/// The first of the three `staging` sources, on its own.
///
/// The guard is claimed with this exchange's digest just before the spawn,
/// so in the ordinary case the pending marker answers for the dispatching
/// exchange too — which is why this clause looks redundant and why deleting
/// it passed every other test. It is not redundant: the task is already
/// spawned, and on the multi-threaded runtime production runs it can finish
/// and drop its marker before the emit rule reads the map. The seam here
/// holds the exchange until exactly that has happened, so what is asserted
/// is the clause rather than its shadow.
///
/// Deleting `preparation_purpose.is_some()` from the emit rule fails this.
#[tokio::test]
async fn delivery_preparation_says_staging_on_the_dispatch_after_its_candidate_is_gone() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("preparation-dispatch-race");
    let (fixture, _session_id, route) =
        staging_fixture_for_playback(dir.path(), &playback_id).await;
    fixture.set_delivered_bps_for_test(10_000_000);

    let mut request = preparing_control_request(&route);
    let opening = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(preparation_state(&opening), "none");

    pace_control_exchanges().await;
    request.sequence = 2;
    request.capabilities = None;
    request.selection.quality = crate::playback_control::QualitySelection::Manual { height: 1080 };
    wait_for_the_dispatched_candidate(&fixture.state, &playback_id);
    let dispatched = accepted_exchange(&fixture, &route, &request).await;

    assert!(
        pending_candidate_for_playback(&playback_id).is_none(),
        "the seam is supposed to have held this exchange until the candidate it \
             dispatched had finished and dropped its marker",
    );
    assert_eq!(
        preparation_state(&dispatched),
        "staging",
        "this exchange started a successor, and that is a fact about this exchange \
             — not about a map another thread may already have emptied",
    );
    await_preparation_candidate(&fixture.state, &route).await;
}

/// The third of the three `staging` sources, on its own: a successor that is
/// registered and priming for the ask this exchange is making. No dispatch,
/// no pending marker — the registry is the only thing that can answer.
///
/// Deleting `has_active_preparation_for_ask(..)` from the emit rule fails
/// this.
#[tokio::test]
async fn delivery_preparation_says_staging_for_a_registered_successor_for_this_ask() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("preparation-registered");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback_id).await;

    let mut request = preparing_control_request(&route);
    let opening = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(
        preparation_state(&opening),
        "none",
        "the session's own ask is recorded as dispatched, so the exchange below \
             repeats it and dispatches nothing",
    );

    let asked = request.selection.desired().digest();
    let registered = register_successor_for_ask(&fixture, &session_id, &route, Some(&asked)).await;

    pace_control_exchanges().await;
    request.sequence = 2;
    request.capabilities = None;
    let polled = accepted_exchange(&fixture, &route, &request).await;
    assert!(
        pending_candidate_for_playback(&playback_id).is_none(),
        "and no pending marker exists to answer in the registry's place",
    );
    assert_eq!(preparation_state(&polled), "staging");

    let _ = take_active_preparation(&registered);
}

/// The registry clause is measured against the ask, exactly as the pending
/// clause is.
///
/// One leftover entry — a stale ask the viewer left, a planned relocation, a
/// successor whose commit never comes — otherwise answers `staging` on every
/// exchange for the rest of the playback. A client that believes it waits
/// out its whole bound and reopens anyway, which is strictly worse than the
/// `none` it would have been told if the entry had not been there: the same
/// reopen, several seconds later, with a lease it did not renew.
///
/// Dropping the digest comparison from `has_active_preparation_for_ask`
/// fails this.
#[tokio::test]
async fn delivery_preparation_says_none_for_a_registered_successor_for_another_ask() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("preparation-left-behind");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback_id).await;

    let mut request = preparing_control_request(&route);
    let opening = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(preparation_state(&opening), "none");

    let asked = request.selection.desired().digest();
    let left_behind = register_successor_for_ask(
        &fixture,
        &session_id,
        &route,
        Some("an-ask-the-viewer-has-already-left"),
    )
    .await;
    assert_ne!(asked, "an-ask-the-viewer-has-already-left");

    pace_control_exchanges().await;
    request.sequence = 2;
    request.capabilities = None;
    let polled = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(
        preparation_state(&polled),
        "none",
        "a successor being built for a selection the viewer has left is not work \
             being done for the ask they are waiting on",
    );

    // And the same entry, recorded against *this* ask, does answer — so the
    // `none` above is the comparison talking, not an empty registry.
    let _ = take_active_preparation(&left_behind);
    let matching = register_successor_for_ask(&fixture, &session_id, &route, Some(&asked)).await;
    pace_control_exchanges().await;
    request.sequence = 3;
    let again = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(preparation_state(&again), "staging");
    let _ = take_active_preparation(&matching);
}

/// A second quality tap supersedes the successor still being built for the
/// first — through the claim, not the flag.
///
/// This is the ordinary case and the one the flag cannot see. Tapping a
/// different quality on a live session activates nothing, so
/// `cancel_preparations_for_superseded_predecessor` never runs and nothing
/// anywhere is marked cancelled; the next exchange simply dispatches again
/// and `PendingCandidateGuard::begin` overwrites the entry, with `cancelled`
/// false, for a different ask. A reader that looked only at the flag let the
/// first task register, arm its watch, reserve and prime a full encoder for
/// a selection the viewer had already left — and left two entries naming one
/// playback, the stale one of which then answered `staging` forever.
///
/// Reading only the `cancelled` flag after registration fails this.
#[tokio::test]
async fn a_second_ask_supersedes_a_preparation_in_the_registration_window() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("preparation-second-ask");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback_id).await;
    fixture
        .state
        .transcode
        .vod_for_test()
        .install_http_test_session(&session_id, staged_source_file(), dir.path())
        .await;

    let first = PendingCandidateGuard::begin(&playback_id, "the-first-ask");
    delay_preparation_registration(
        &fixture.state,
        &playback_id,
        std::time::Duration::from_millis(800),
    );

    let superseded_before = cancelled_total("predecessor_superseded");
    let ownership_before = cancelled_total("ownership_cancelled");
    let state = fixture.state.clone();
    let staging_session = session_id.clone();
    let staging_route = route.clone();
    let candidate = crate::transcode::SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        playback_id: playback_id.clone(),
        ..staged_candidate_request()
    };
    let predecessor_recipe = staged_predecessor_recipe(&route);
    let staging = tokio::spawn(async move {
        stage_prepared_successor_with_prime(
            &state,
            &staging_session,
            &staging_route,
            &predecessor_recipe,
            &candidate,
            Some(&staged_source_file()),
            &state.node_id,
            PreparationPurpose::SelectionChange,
            AcceptedAsk {
                platform: None,
                prepared_proof: None,
                planning_registration: None,
                quality_intent: None,
                planning_cancellation: None,
                film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
                desired_digest: Some("the-first-ask".to_owned()),
            },
            true,
        )
        .await;
    });

    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !has_active_preparation_for_ask(&playback_id, "the-first-ask"),
        "the staging task is parked at its registration point, so nothing is \
             registered yet: the second ask lands in the window before registration",
    );
    // The viewer taps a different quality. Nothing is cancelled anywhere:
    // the new exchange's guard simply takes the slot.
    let second = PendingCandidateGuard::begin(&playback_id, "the-second-ask");
    assert!(
        !pending_candidate_superseded(&playback_id, None),
        "no cancelled flag is set — this is the claim-replacement path, which is \
             the one a second quality tap on a live session actually takes",
    );
    assert!(
        first.cancelled(),
        "the first candidate's own guard already knows the slot is not its any more; \
             the reader after registration has to reach the same answer",
    );

    staging.await.expect("the staging task finished");
    drop(first);

    assert!(
        !has_active_preparation_for_ask(&playback_id, "the-first-ask"),
        "the superseded successor must not be left registered and priming",
    );
    assert!(
        fixture
            .state
            .store
            .staged_media_session_for_playback(&route.principal, &playback_id)
            .await
            .expect("ledger read")
            .is_none(),
        "and it must never have been reserved, let alone staged",
    );
    let superseded_after = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let now = cancelled_total("predecessor_superseded");
            if now > superseded_before {
                break now;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the read after registration settled the successor as a supersession");
    assert!(superseded_after > superseded_before);
    assert_eq!(
        cancelled_total("ownership_cancelled"),
        ownership_before,
        "the second ask must be what tore it down, not a reservation guard dropping \
             after it had already gone on to reserve and prime",
    );
    drop(second);
}

/// A predecessor that is superseded frees its successor.
///
/// The edge M0 added: before it, a reopen cancelled nothing and the
/// speculative encoder ran to the 330 s deadline for nobody, or was torn
/// down by the reopen's own admission pressure and counted as a refusal.
#[tokio::test]
async fn superseding_the_predecessor_cancels_its_registered_preparation() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("preparation-superseded");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback_id).await;
    let (preparation, _executor, cancelled) =
        registered_preparation(&fixture, &session_id, &route).await;

    let successor = activate_superseding_route(&fixture, &route).await;
    let cancels_before = cancelled_total("predecessor_superseded");

    // The activation names its predecessor, which is what a client that
    // reopened through `previous_session_id` produces.
    let _ = settle_activation(&fixture, Some(route.incarnation_id.clone()), &successor).await;

    assert!(
        active_preparation(&preparation.incarnation_id).is_none(),
        "the registry entry must be gone",
    );
    assert!(
        cancelled.is_cancelled(),
        "the settlement must take ownership of the successor's cancellation token",
    );
    let aborted = await_aborted_preparation_row(&fixture, &preparation.incarnation_id).await;
    assert_eq!(
        aborted.terminal_reason.as_deref(),
        Some("replaced"),
        "the durable row must be aborted or discarded, not merely forgotten",
    );
    assert!(
        cancelled_total("predecessor_superseded") > cancels_before,
        "and the teardown must be attributable to the policy that ordered it",
    );
}

/// Fill the fixture's own resource pool, then hold one live wait for `owner`
/// blocked on it: the exact pressure `foreground_media_waiting` reads.
fn blocked_foreground_wait(
    fixture: &HlsDeliveryFixture,
    demand: crate::admission::LiveDemand,
) -> (crate::admission::SwPermit, crate::admission::LiveWait) {
    use crate::admission::Priority;
    let admissions = fixture.state.transcode.preparation_admissions_for_test();
    let held = admissions
        .try_admit_software(4, 4, Priority::Live)
        .expect("occupy the real pool");
    let mut blocked = admissions.queue_for_slot_as(demand);
    assert!(admissions
        .try_admit_software(4, 1, Priority::Live)
        .is_none());
    blocked.mark_capacity_blocked();
    (held, blocked)
}

/// The lab's manual 1080p -> 720p switch: a capacity-blocked live wait that
/// serves the switching playback itself (its incumbent's next generation)
/// must not cancel its own prepared successor. Several watch ticks pass and
/// the successor, its token and the attributed claim counter are untouched.
#[tokio::test]
async fn a_playbacks_own_blocked_wait_does_not_claim_its_prepared_successor() {
    use crate::admission::{demand_purpose, DemandOwner, LiveDemand};
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("foreground-own-wait");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback_id).await;
    let (preparation, _executor, cancelled) =
        registered_preparation(&fixture, &session_id, &route).await;
    let own = LiveDemand::owned(
        DemandOwner::playback(&playback_id),
        demand_purpose::VOD_PRODUCER_GENERATION,
    );
    let (_held, _blocked) = blocked_foreground_wait(&fixture, own.clone());
    let claims_before = crate::playback_control::preparation_foreground_claim_count(&own);
    arm_test_preparation_foreground_watch(&preparation.incarnation_id);
    // Six 25 ms watch ticks under real, owned capacity pressure.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(
        !cancelled.is_cancelled(),
        "the viewer's own demand is the switch it asked for, not a competitor"
    );
    assert!(active_preparation(&preparation.incarnation_id).is_some());
    assert_eq!(
        crate::playback_control::preparation_foreground_claim_count(&own),
        claims_before,
        "no foreground claim is recorded for the successor's own playback"
    );
}

/// The same pressure from another playback still claims the capacity.
#[tokio::test]
async fn another_playbacks_blocked_wait_claims_the_prepared_successor() {
    use crate::admission::{demand_purpose, DemandOwner, LiveDemand};
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("foreground-other-wait");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback_id).await;
    let (preparation, _executor, cancelled) =
        registered_preparation(&fixture, &session_id, &route).await;
    let other = LiveDemand::owned(
        DemandOwner::playback(&unique_playback_id("foreground-other-viewer")),
        demand_purpose::SOURCE_COPY,
    );
    let (_held, _blocked) = blocked_foreground_wait(&fixture, other.clone());
    let claims_before = crate::playback_control::preparation_foreground_claim_count(&other);
    let cancels_before = cancelled_total("foreground_claimed");
    arm_test_preparation_foreground_watch(&preparation.incarnation_id);
    tokio::time::timeout(std::time::Duration::from_secs(2), cancelled.cancelled())
        .await
        .expect("another viewer's blocked demand claims the prepared capacity");
    assert!(active_preparation(&preparation.incarnation_id).is_none());
    assert!(cancelled_total("foreground_claimed") > cancels_before);
    assert!(
        crate::playback_control::preparation_foreground_claim_count(&other) > claims_before,
        "the claim is attributed to the waiting purpose and owner"
    );
}

/// The `keep` guard, run with an entry actually present.
///
/// Every activation runs the supersession cancel, including the committed
/// successor's own. `keep` is that route's incarnation id, and without it
/// the one successor that must survive its predecessor's retirement is the
/// one this edge would tear down. Commit removes the entry first today, so
/// the guard is not load-bearing on the current ordering — which is exactly
/// why it has to be asserted against a registry that is not empty, or the
/// cancel would "succeed" because there was nothing there.
#[tokio::test]
async fn the_activating_successor_is_kept_by_the_supersession_cancel() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("preparation-kept");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback_id).await;
    let successor = activate_superseding_route(&fixture, &route).await;

    // Registered under the activating route's own incarnation: this is the
    // committed successor, the single entry `keep` names.
    let executor = preparation_executor(&fixture, &session_id, &route).await;
    let preparation = preparation_row(&fixture, &route, &successor.incarnation_id);
    let cancelled = register_test_preparation(
        fixture.state.clone(),
        executor,
        preparation,
        PreparationPurpose::SelectionChange,
    );
    assert!(
        active_preparation(&successor.incarnation_id).is_some(),
        "the guard is being exercised against a registry that names this successor",
    );

    settle_activation(&fixture, None, &successor)
        .await
        .expect("a create that names no predecessor settles immediately");

    assert!(
        active_preparation(&successor.incarnation_id).is_some(),
        "the activating route's own successor must survive the cancel its activation ran",
    );
    assert!(
        !cancelled.is_cancelled(),
        "and no settlement may have been started for it",
    );
    let _ = take_active_preparation(&successor.incarnation_id);
}

/// A verified FEL upgrade is offered only after its primed successor's
/// output capture is sealed, and sealing rewrites the reserved recipe and
/// response. The stage must still recognize that sealed row as its own, or
/// the prepare action carries no processed transition and the Apple client
/// declines the FEL successor by design (iPhone and iPad, 2026-12-18).
#[tokio::test]
async fn a_verified_fel_stage_recognizes_its_successor_after_the_capture_seal() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("verified-fel-sealed");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback_id).await;
    let executor = preparation_executor(&fixture, &session_id, &route).await;
    let mut preparation = preparation_row(&fixture, &route, &uuid::Uuid::new_v4().to_string());
    // Reserved with pending capture, as a primed local successor is.
    let mut recipe: serde_json::Value =
        serde_json::from_str(&preparation.recipe_json).expect("recipe");
    recipe["retained_output_receiver"] = serde_json::json!(1);
    let mut response: serde_json::Value =
        serde_json::from_str(&preparation.response_json).expect("response");
    response["prepared_output_capture_pending"] = serde_json::json!(true);
    preparation.recipe_json = recipe.to_string();
    preparation.response_json = response.to_string();
    let _cancelled = register_test_preparation(
        fixture.state.clone(),
        executor,
        preparation.clone(),
        PreparationPurpose::SelectionChange,
    );
    mark_test_preparation_verified_fel(&preparation.incarnation_id);
    let stage = active_preparation(&preparation.incarnation_id).expect("registered stage");

    let mut successor = route.clone();
    successor.incarnation_id = preparation.incarnation_id.clone();
    successor.session_id = preparation.session_id.clone();
    successor.owner_node_id = preparation.owner_node_id.clone();
    successor.owner_epoch = 1;
    successor.recipe_json = preparation.recipe_json.clone();
    successor.response_json = preparation.response_json.clone();
    assert!(stage.matches_verified_fel_upgrade(&successor), "the reserved row is the stage's own");

    // The seal: the recipe gains its retained output and the response
    // completes its capture. Nothing else changes.
    let mut sealed_recipe = recipe.clone();
    sealed_recipe["retained_output"] = serde_json::Value::Null;
    let mut sealed_response = response.clone();
    let fields = sealed_response.as_object_mut().expect("response object");
    fields.remove("prepared_output_capture_pending");
    fields.insert("prepared_output_capture_complete".into(), serde_json::json!(true));
    successor.recipe_json = sealed_recipe.to_string();
    successor.response_json = sealed_response.to_string();
    assert!(
        stage.matches_verified_fel_upgrade(&successor),
        "the sealed row must still carry the verified FEL transition",
    );

    // Any other change to the sealed row is not this stage's successor.
    sealed_response["height"] = serde_json::json!(720);
    successor.response_json = sealed_response.to_string();
    assert!(!stage.matches_verified_fel_upgrade(&successor));
    let _ = take_active_preparation(&preparation.incarnation_id);
}

/// A lifecycle check, not a guard mutation: nothing here is deleted to make
/// it fail. It pins that the ordinary commit-then-retire sequence leaves the
/// successor current and usable, which is the outcome every cancellation
/// edge added by this milestone has to stay out of the way of.
#[tokio::test]
async fn a_committed_successor_survives_the_predecessors_retirement() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("preparation-committed");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback_id).await;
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
        &crate::transcode::SessionRequest {
            dv_processing_destination: None,
            retain_output: None,
            dv_refit_digest: None,
            continuous_media: None,
            quality_catalog: None,
            candidate_context: None,
            accepted_processed_ask: None,
            hdr10plus_known_peak: false,
            vod_only: false,
            passive_vod: false,
            finite_bitrate_limit_bps: None,
            playback_id: playback_id.clone(),
            ..staged_candidate_request()
        },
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
        .staged_media_session_for_playback(&route.principal, &playback_id)
        .await
        .expect("ledger read")
        .expect("a successor is staged");

    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec![
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.to_owned()
    ]);
    let offered = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(offered["action"]["type"], "prepare");
    let action_id = offered["action"]["action_id"]
        .as_str()
        .expect("Prepare action id")
        .to_owned();

    pace_control_exchanges().await;
    request.sequence = 2;
    request.capabilities = None;
    request.acknowledgement = Some(crate::playback_control::ActionAcknowledgement {
        action_id,
        state: crate::playback_control::AcknowledgementState::Committed,
        buffered_through_ms: None,
        committed_media_origin_ms: offered["action"]["media_origin_ms"].as_i64(),
        first_frame_unix_ms: Some(unix_ms()),
    });
    let committed_exchange = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(committed_exchange["action"]["type"], "none");

    // The predecessor retires. Before this milestone nothing cancelled a
    // successor on a supersession; now several things can, and none of them
    // may reach the one the client is already watching.
    fixture
        .state
        .store
        .end_media_session(&session_id, "superseded", unix_ms())
        .await
        .expect("retire the predecessor");

    let current = fixture
        .state
        .store
        .media_session_route_for_playback(&route.principal, &playback_id)
        .await
        .expect("current route")
        .expect("the playback still has a pointer");
    assert_eq!(
        current.incarnation_id, staged.staged_incarnation_id,
        "the committed successor is still the current generation",
    );
    assert_eq!(current.state, "active");
    assert!(
        control_start_response(&current).is_some(),
        "and it is still usable: without a bootstrap its next exchange is a 404",
    );
}

/// A processed recipe has an Encode carrier but keeps its Copy discovery
/// provenance. Exercise the durable serialization and real COMMITTED control
/// exchange: rebuilding discovery from decoder-only caps or the Encode kind
/// used to erase this valid description and retire the successor as Replaced.
/// The descriptor is synthetic; this proves commit identity, not GPU output.
#[tokio::test]
async fn a_processed_successor_commits_with_its_original_copy_catalog_provenance() {
    use super::preparation::{PreparationStageOutcome, PreparationStageRefusal};
    use crate::transcode::{SessionKind, TranscodeManager};
    use plurx_core::playback::audio::{AudioClaim, AudioRoute};
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    use plurx_core::store::keys;
    use plurx_core::transcode::{dv_processing::DvDestination, OutputGrade};

    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("processed-commit-provenance");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let old = fixture
        .store
        .get_file(fixture.file_id())
        .await
        .expect("source read")
        .expect("source");
    let mut dv = dolby_vision_p7_file().dolby_vision;
    dv.el_present = Some(true);
    dv.rpu_present = Some(true);
    fixture
        .store
        .upsert_file(
            old.item_id,
            old.path.to_str().expect("source path"),
            old.size,
            old.mtime,
            &plurx_core::domain::ProbeResult {
                duration_ms: old.duration_ms,
                container: Some("mkv".into()),
                video_codec: Some("hevc".into()),
                video_profile: Some("Main 10".into()),
                width: Some(3840),
                height: Some(2160),
                bit_depth: Some(10),
                hdr: Some("smpte2084".into()),
                dolby_vision: dv,
                audio_streams: vec![plurx_core::domain::AudioStream {
                    stream_id: None,
                    sample_entry: None,
                    commentary: false,
                    descriptions: false,
                    profile: None,
                    index: 2,
                    codec: "eac3".into(),
                    channels: Some(6),
                    sample_rate: Some(48_000),
                    channel_layout: Some("5.1".into()),
                    language: None,
                    title: None,
                    default: true,
                }],
                ..Default::default()
            },
        )
        .await
        .expect("source DV metadata");
    fixture
        .store
        .put_setting(keys::DV_HDR_PROCESSING, "1")
        .await
        .expect("processing enabled");
    let snapshot = fixture
        .store
        .playback_planning_snapshot(fixture.file_id(), &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .expect("planning read")
        .expect("planning snapshot");
    let source = &snapshot.file;
    let caps = caps_v2(
        r#"{"v":2,"video":[{"codec":"hevc","profiles":["main10"],"dv_profiles":[8],"present":["sdr","pq"],"max_width":3840,"max_height":2160,"max_frame_rate":{"numerator":24,"denominator":1}}],
        "containers":["mkv","mp4"],"transports":["hls"],"dv_transport":"hls","hls_hevc_sample_entries":["hvc1"],"audio":["aac","eac3"],
        "audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]},
            {"codec":"eac3","max_channels":6,"sample_rates_hz":[48000],"passthrough":true}]}"#,
    );
    let body = CreateSession {
        processed_upgrade: None,
        playback_id: playback.clone(),
        copy: Some(true),
        audio: Some(2),
        caps: Some(caps.clone()),
        ..bare_create()
    };
    let query = body.selection_catalog_request(source, &caps, body.reviewed_copy_scope(None), true);
    assert!(
        query.copy_contract.is_some(),
        "the source route really is Copy"
    );
    let candidate = QualityCandidate {
        id: CandidateId::for_recipe_digest([0xa7; 32]),
        recipe_digest: [0xa7; 32],
        route: CandidateRoute::Encode,
        planned_codec: Some("hevc".into()),
        processed_dv: true,
        normalized_geometry: true,
        width: 3840,
        height: 2160,
        target_height: 2160,
        average_bps: Some(12_000_000),
        peak_bps: Some(18_000_000),
        grade: OutputGrade::Hdr10,
        decoder_compatible: true,
        complete_cache: false,
        sustainable: true,
    };
    let claim = AudioClaim::from_caps(&caps)
        .expect("audio caps")
        .expect("audio claim");
    let audio = plurx_core::playback::audio::resolve_audio(
        source.audio_streams.first(),
        &claim.profile(),
        AudioRoute::EncodedVod,
        0,
    );
    let mut context = TranscodeManager::candidate_context(&candidate);
    context.catalog_query = Some(query.clone());
    context.canonical_caps = Some(caps.clone());
    context.planning_binding = Some(crate::media_pool::PlanningBinding::from_snapshot(&snapshot));
    context.planning_snapshot = Some(Arc::new(snapshot.clone()));
    let processed = crate::transcode::SessionRequest {
        file_id: source.id,
        playback_id: playback.clone(),
        kind: SessionKind::Transcode { height: 2160 },
        audio_index: Some(2),
        audio_claim: Some(claim),
        audio_delivery: Some(audio),
        hdr10: true,
        dv_processing_destination: Some(DvDestination::Hdr10),
        candidate_context: Some(Box::new(context)),
        ..staged_candidate_request()
    };
    fixture
        .state
        .transcode
        .remember_processed_candidate(&processed);
    assert!(
        fixture
            .state
            .transcode
            .processed_quality_descriptions(&snapshot, &query)
            .iter()
            .any(|row| row.id == candidate.id),
        "the actual description cache holds the recipe"
    );
    let target = plurx_core::playback::candidate::PresentationTarget {
        width_px: 3840,
        height_px: 2160,
        revision: 5,
    };
    let decoder = crate::playback_control::DecoderCapsSnapshot::from_device_caps(&caps, 1)
        .expect("decoder snapshot");
    let mut predecessor = staged_predecessor_recipe(&route);
    predecessor.presentation_target = Some(target);
    predecessor.decoder_caps = Some(crate::playback_control::DecoderCapsSnapshot {
        revision: target.revision,
        ..decoder.clone()
    });
    fixture
        .state
        .transcode
        .vod_for_test()
        .install_http_test_session(&session_id, source.clone(), dir.path())
        .await;

    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec![
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.to_owned()
    ]);
    let capabilities = request.capabilities.as_mut().expect("dynamic caps");
    capabilities.presentation_target = Some(target);
    capabilities.decoder_caps = Some(decoder);
    capabilities.max_height = 2160;
    capabilities.codecs = vec![crate::playback_control::CodecPolicy::Hevc];
    capabilities.dynamic_ranges = vec![crate::playback_control::DynamicRangePolicy::Hdr10];
    capabilities.dual_player_preparation = true;
    let initial = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(initial["action"]["type"], "none");

    let stale_predecessor = RemoteStartRequest {
        presentation_target: Some(plurx_core::playback::candidate::PresentationTarget {
            width_px: 1920,
            revision: 4,
            ..target
        }),
        ..predecessor.clone()
    };
    let mut changed_decoder = predecessor.clone();
    // Same target, but the decoder no longer offers Dolby Vision.
    changed_decoder
        .decoder_caps
        .as_mut()
        .expect("decoder")
        .video
        .iter_mut()
        .for_each(|entry| entry.dv_profiles.clear());
    for (predecessor, expected) in [
        (
            stale_predecessor,
            PreparationStageOutcome::Refused(PreparationStageRefusal::ProcessedCapabilitiesChanged),
        ),
        (
            changed_decoder,
            PreparationStageOutcome::Refused(PreparationStageRefusal::ProcessedCapabilitiesChanged),
        ),
        // Same constraints and target; create revision 5, control revision 1.
        (predecessor, PreparationStageOutcome::Staged),
    ] {
        let outcome = super::preparation::stage_prepared_successor_with_delivery_as(
            &fixture.state,
            &session_id,
            &route,
            &predecessor,
            &processed,
            Some(source),
            &fixture.state.node_id,
            super::preparation::PreparationPurpose::SelectionChange,
            AcceptedAsk {
                platform: None,
                prepared_proof: None,
                planning_registration: None,
                quality_intent: None,
                planning_cancellation: None,
                film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
                desired_digest: None,
            },
            false,
            super::preparation::StagedSuccessorIds::mint(),
            Some(super::preparation::StagedProcessingDelivery {
                dolby_vision_profile: None,
                fel: None,
                may_wait_for_private_runway: false,
                viewer: None,
            }),
            None,
        )
        .await;
        assert_eq!(outcome, expected);
    }
    let staged = fixture
        .store
        .staged_media_session_for_playback(&route.principal, &playback)
        .await
        .expect("staged read")
        .expect("successor staged");
    let staged_route = fixture
        .store
        .media_session_route_by_incarnation(&staged.staged_incarnation_id)
        .await
        .expect("route read")
        .expect("successor route");
    let serialized: RemoteStartRequest =
        serde_json::from_str(&staged_route.recipe_json).expect("durable recipe");
    assert!(matches!(
        serialized.request.kind,
        SessionKind::Transcode { .. }
    ));
    let retained = serialized
        .candidate_catalog
        .as_ref()
        .expect("retained candidate")
        .catalog_query
        .as_ref()
        .expect("retained query");
    assert_eq!(
        retained.copy_contract, query.copy_contract,
        "the durable Encode recipe retains its original Copy query"
    );
    assert_eq!(
        retained.caps.hls_hevc_sample_entries,
        caps.hls_hevc_sample_entries
    );

    pace_control_exchanges().await;
    request.sequence = 2;
    let offered = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(offered["action"]["type"], "prepare");
    pace_control_exchanges().await;
    request.sequence = 3;
    request.capabilities = None;
    request.acknowledgement = Some(crate::playback_control::ActionAcknowledgement {
        action_id: offered["action"]["action_id"]
            .as_str()
            .expect("action id")
            .to_owned(),
        state: crate::playback_control::AcknowledgementState::Committed,
        buffered_through_ms: None,
        committed_media_origin_ms: offered["action"]["media_origin_ms"].as_i64(),
        first_frame_unix_ms: Some(unix_ms()),
    });
    let committed = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(committed["action"]["type"], "none");
    let current = fixture
        .store
        .media_session_route_for_playback(&route.principal, &playback)
        .await
        .expect("current route read")
        .expect("current route");
    assert_eq!(current.incarnation_id, staged.staged_incarnation_id);
    assert_eq!(
        current.state, "active",
        "commit must not abort the valid processed recipe as Replaced"
    );
    assert!(
        control_start_response(&current).is_some(),
        "the successor still advertises usable control"
    );
}

#[tokio::test]
async fn incumbent_wait_cancels_planning_without_cancelling_a_later_ask() {
    let playback_id = unique_playback_id("incumbent-wait-planning");
    let planning = PendingCandidateGuard::begin(&playback_id, "optional-target");
    cancel_preparations_for_incumbent_wait(&playback_id, None);
    assert!(planning.cancelled());
    assert!(pending_candidate_for_playback(&playback_id).is_none());
    assert!(pending_candidate_superseded(
        &playback_id,
        Some("optional-target")
    ));

    // A late destructor from cancelled planning must not evict a fresh
    // explicit choice accepted after the incumbent recovered.
    let later = PendingCandidateGuard::begin(&playback_id, "later-target");
    drop(planning);
    assert!(!later.cancelled());
    assert_eq!(
        pending_candidate_for_playback(&playback_id).as_deref(),
        Some("later-target")
    );
    drop(later);
    assert!(pending_candidate_for_playback(&playback_id).is_none());
}

/// AM9 Pro, 2026-12-27: a tunnelled start sat on its first frame with 12 s
/// loaded and its producer finished. Its `waiting` ended the 1080p successor
/// the viewer had just asked for, and the playback came back at 720p.
///
/// The ask itself arrives during the wait here, so both halves are covered: it
/// is dispatched, it survives further waits while media is loaded, and a wait
/// that is really short of media still takes the capacity back.
#[tokio::test]
async fn a_wait_with_media_loaded_keeps_the_quality_change() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("loaded-wait");
    let (fixture, _session_id, route) =
        staging_fixture_for_playback(dir.path(), &playback_id).await;
    fixture.set_delivered_bps_for_test(10_000_000);
    fault_preparation_planning(
        &fixture.state,
        &playback_id,
        std::time::Duration::from_secs(5),
        true,
    );

    let mut request = preparing_control_request(&route);
    let _ = accepted_exchange(&fixture, &route, &request).await;

    request.capabilities = None;
    request.render_state = crate::playback_control::RenderState::Waiting;
    request.position_ms = 0;
    request.buffered_from_ms = Some(0);
    request.buffered_through_ms = 12_000;
    request.selection.quality = crate::playback_control::QualitySelection::Manual { height: 1080 };
    for sequence in 2..=3_u64 {
        pace_control_exchanges().await;
        request.sequence = sequence;
        let waiting = accepted_exchange(&fixture, &route, &request).await;
        assert_eq!(waiting["delivery"]["client_runway_ms"], 12_000);
        assert_eq!(
            preparation_state(&waiting),
            "staging",
            "exchange {sequence}: the incumbent has its media, so the change goes on",
        );
    }

    pace_control_exchanges().await;
    request.sequence = 4;
    request.buffered_through_ms = 1_000;
    let starved = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(
        preparation_state(&starved),
        "none",
        "an incumbent short of media still takes the capacity back",
    );
    assert!(pending_candidate_for_playback(&playback_id).is_none());
}

/// The same wait against a successor that is already registered, which is the
/// state the box was in: only the one built for the manual quality this request
/// names is kept, and only while media is loaded.
#[tokio::test]
async fn a_loaded_wait_keeps_only_the_successor_the_viewer_asked_for() {
    use crate::playback_control::QualitySelection;
    let manual = QualitySelection::Manual { height: 1080 };
    let auto = QualitySelection::Auto {
        height: Some(1080),
        candidate_id: None,
    };
    for (name, quality, same_ask, loaded_ms, kept) in [
        ("the viewer's change", manual, true, 12_000, true),
        ("starved", manual, true, 10_000, false),
        ("built for an ask they left", manual, false, 12_000, false),
        ("Auto's own change", auto, true, 12_000, false),
    ] {
        let dir = crate::test_tempdir().expect("state dir");
        let playback_id = unique_playback_id("loaded-wait-registered");
        let (fixture, session_id, route) =
            staging_fixture_for_playback(dir.path(), &playback_id).await;
        let mut request = preparing_control_request(&route);
        request.render_state = crate::playback_control::RenderState::Waiting;
        request.position_ms = 0;
        request.buffered_from_ms = Some(0);
        request.buffered_through_ms = loaded_ms;
        request.selection.quality = quality;
        let asked = if same_ask {
            request.selection.desired().digest()
        } else {
            "an-earlier-ask".to_owned()
        };
        let executor = preparation_executor(&fixture, &session_id, &route)
            .await
            .asking(Some(asked));
        let preparation = preparation_row(&fixture, &route, &uuid::Uuid::new_v4().to_string());
        assert!(executor.reserve(&preparation).await.expect("reserve"));
        register_test_preparation(
            fixture.state.clone(),
            executor,
            preparation.clone(),
            PreparationPurpose::SelectionChange,
        );

        cancel_preparations_for_incumbent_wait(
            &playback_id,
            Some((&route, &request, unix_ms().saturating_add(4_000))),
        );
        assert_eq!(
            active_preparation(&preparation.incarnation_id).is_some(),
            kept,
            "{name}",
        );
        cancel_preparations_for_superseded_predecessor(&playback_id, None);
    }
}

/// A plain create is a supersession too.
///
/// M0 has one call site, at the top of `settle_activation_predecessor` and
/// above its `predecessor_incarnation` early return, rather than the two the
/// plan named. This is what that placement buys: a client that reopened
/// without naming its predecessor still frees the successor it abandoned.
/// Both states the cancel has to cover are checked — a registered entry, and
/// a candidate that has not reached the registry yet.
#[tokio::test]
async fn a_plain_create_for_the_playback_cancels_the_preparation() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("preparation-plain-create");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback_id).await;
    let (preparation, _executor, cancelled) =
        registered_preparation(&fixture, &session_id, &route).await;
    let successor = activate_superseding_route(&fixture, &route).await;
    assert_ne!(
        successor.incarnation_id, preparation.incarnation_id,
        "`keep` must not be what removes this entry",
    );

    settle_activation(&fixture, None, &successor)
        .await
        .expect("a create that names no predecessor settles immediately");

    assert!(
        active_preparation(&preparation.incarnation_id).is_none(),
        "a create that named no predecessor still went around the handoff",
    );
    assert!(cancelled.is_cancelled());
    let aborted = await_aborted_preparation_row(&fixture, &preparation.incarnation_id).await;
    assert_eq!(aborted.terminal_reason.as_deref(), Some("replaced"));

    // And the same create against a candidate that is still doing its Store
    // reads, which has no registry entry to take.
    let pending = PendingCandidateGuard::begin(&playback_id, "a-pending-digest");
    assert_eq!(
        pending_candidate_for_playback(&playback_id).as_deref(),
        Some("a-pending-digest"),
    );
    settle_activation(&fixture, None, &successor)
        .await
        .expect("a create that names no predecessor settles immediately");
    assert!(
        pending.cancelled(),
        "the pending candidate must observe the supersession at its next await",
    );
    assert!(
        pending_candidate_for_playback(&playback_id).is_none(),
        "and must stop reading as `staging` at once, before its task has unwound",
    );
}

/// The window between a staging task's last await and its registration.
///
/// The guard's own `cancelled()` checks cannot cover it: in production there
/// is no suspension point there, so a supersession landing in it is
/// invisible until the registry names the successor. The flag is read once
/// more immediately after `register_active_preparation`, and that read is
/// the only thing standing between a superseded successor and a full prime.
///
/// The task is parked in that window by a `#[cfg(test)]` delay, because a
/// window with no await in it cannot otherwise be landed in; the
/// supersession itself goes through the ordinary cancel.
#[tokio::test]
async fn a_supersession_in_the_registration_window_still_frees_the_preparation() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("preparation-register-window");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback_id).await;
    fixture
        .state
        .transcode
        .vod_for_test()
        .install_http_test_session(&session_id, staged_source_file(), dir.path())
        .await;

    // The marker a real candidate would be holding at this point.
    let pending = PendingCandidateGuard::begin(&playback_id, "register-window-digest");
    delay_preparation_registration(
        &fixture.state,
        &playback_id,
        std::time::Duration::from_millis(800),
    );

    let superseded_before = cancelled_total("predecessor_superseded");
    let ownership_before = cancelled_total("ownership_cancelled");
    let state = fixture.state.clone();
    let staging_session = session_id.clone();
    let staging_route = route.clone();
    let candidate = crate::transcode::SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        playback_id: playback_id.clone(),
        ..staged_candidate_request()
    };
    let predecessor_recipe = staged_predecessor_recipe(&route);
    let staging = tokio::spawn(async move {
        stage_prepared_successor_with_prime(
            &state,
            &staging_session,
            &staging_route,
            &predecessor_recipe,
            &candidate,
            Some(&staged_source_file()),
            &state.node_id,
            PreparationPurpose::SelectionChange,
            AcceptedAsk {
                platform: None,
                prepared_proof: None,
                planning_registration: None,
                quality_intent: None,
                planning_cancellation: None,
                film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
                desired_digest: None,
            },
            true,
        )
        .await;
    });

    // Inside the parked window: after the task's last await, before it
    // registers. The real edge, not a hand-written cancellation.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    cancel_preparations_for_superseded_predecessor(&playback_id, None);
    staging.await.expect("the staging task finished");
    drop(pending);

    assert!(
        !has_active_preparation_for_ask(&playback_id, "register-window-digest"),
        "the successor registered in that window must not be left running",
    );
    assert!(
        fixture
            .state
            .store
            .staged_media_session_for_playback(&route.principal, &playback_id)
            .await
            .expect("ledger read")
            .is_none(),
        "and it must never have been reserved, let alone staged",
    );
    let superseded_after = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let now = cancelled_total("predecessor_superseded");
            if now > superseded_before {
                break now;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the post-registration read settled the successor as a supersession");
    assert!(superseded_after > superseded_before);
    assert_eq!(
        cancelled_total("ownership_cancelled"),
        ownership_before,
        "the supersession must be what tore it down, not a reservation guard \
             dropping after it had already gone on to reserve and prime",
    );
}

/// Retrying the same selection creates a new planning owner. A digest
/// comparison cannot distinguish it from the older cancelled candidate.
#[tokio::test]
async fn same_selection_retry_cannot_revive_cancelled_planning_at_registration() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("preparation-register-same-selection");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback_id).await;
    fixture
        .state
        .transcode
        .vod_for_test()
        .install_http_test_session(&session_id, staged_source_file(), dir.path())
        .await;

    // The marker a real candidate would be holding at this point.
    let pending = PendingCandidateGuard::begin(&playback_id, "register-window-digest");
    delay_preparation_registration(
        &fixture.state,
        &playback_id,
        std::time::Duration::from_millis(800),
    );

    let superseded_before = cancelled_total("predecessor_superseded");
    let ownership_before = cancelled_total("ownership_cancelled");
    let state = fixture.state.clone();
    let staging_session = session_id.clone();
    let staging_route = route.clone();
    let candidate = crate::transcode::SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        playback_id: playback_id.clone(),
        ..staged_candidate_request()
    };
    let predecessor_recipe = staged_predecessor_recipe(&route);
    let planning_cancellation = pending.cancellation_token();
    let staging = tokio::spawn(async move {
        stage_prepared_successor_with_prime(
            &state,
            &staging_session,
            &staging_route,
            &predecessor_recipe,
            &candidate,
            Some(&staged_source_file()),
            &state.node_id,
            PreparationPurpose::SelectionChange,
            AcceptedAsk {
                platform: None,
                prepared_proof: None,
                planning_registration: None,
                quality_intent: None,
                planning_cancellation: Some(planning_cancellation),
                film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
                desired_digest: Some("register-window-digest".to_owned()),
            },
            true,
        )
        .await;
    });

    // Inside the parked window: after the task's last await, before it
    // registers. The real edge, not a hand-written cancellation.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let newer = PendingCandidateGuard::begin(&playback_id, "register-window-digest");
    assert!(pending.cancelled());
    assert!(!newer.cancelled());
    staging.await.expect("the staging task finished");
    drop(pending);
    assert!(!newer.cancelled());

    assert!(
        !has_active_preparation_for_ask(&playback_id, "register-window-digest"),
        "the successor registered in that window must not be left running",
    );
    assert!(
        fixture
            .state
            .store
            .staged_media_session_for_playback(&route.principal, &playback_id)
            .await
            .expect("ledger read")
            .is_none(),
        "and it must never have been reserved, let alone staged",
    );
    let superseded_after = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let now = cancelled_total("predecessor_superseded");
            if now > superseded_before {
                break now;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the post-registration read settled the successor as a supersession");
    assert!(superseded_after > superseded_before);
    assert_eq!(
        cancelled_total("ownership_cancelled"),
        ownership_before,
        "the supersession must be what tore it down, not a reservation guard \
             dropping after it had already gone on to reserve and prime",
    );
}

/// A guard that drops late must not evict a newer claim.
///
/// There is one preparation slot per playback and a newer ask deliberately
/// overwrites an older one, so the two guards' lifetimes overlap by
/// construction. Without the claim comparison the older guard's destructor
/// would remove the newer candidate's entry, and every exchange for the ask
/// the viewer is actually waiting on would answer `none`.
#[test]
fn a_late_pending_preparation_guard_drop_leaves_the_newer_claim_alone() {
    let playback_id = unique_playback_id("preparation-guard-drop");
    let older = PendingCandidateGuard::begin(&playback_id, "older-digest");
    let newer = PendingCandidateGuard::begin(&playback_id, "newer-digest");

    assert!(
        older.cancelled(),
        "a guard whose entry is no longer its own reads as cancelled",
    );
    assert!(!newer.cancelled());

    drop(older);
    assert_eq!(
        pending_candidate_for_playback(&playback_id).as_deref(),
        Some("newer-digest"),
        "the older guard's destructor must leave the newer claim in place",
    );

    drop(newer);
    assert!(pending_candidate_for_playback(&playback_id).is_none());
}

/// Every cancellation reason this file passes must be attributable.
///
/// The list is scanned out of the source rather than written here, so a
/// cancellation edge added later with a reason nobody labelled is caught by
/// this test instead of quietly inflating `other`. `other` itself stays
/// reachable on purpose — it is what keeps the counter's sum equal to the
/// number of settlements — but a reason that reaches it from inside this
/// file is an attribution gap, and the one that does today is named.
#[test]
fn every_preparation_cancellation_reason_in_this_file_is_attributable() {
    // Split rather than written out, so this test's own source does not
    // match the scan it performs.
    let marker = concat!("_cancelled", "_preparation(");
    let source = hls_product_source();

    /// The argument list of a call whose opening parenthesis has just been
    /// consumed: balanced, and blind to parentheses inside string literals,
    /// so a reason that happens to contain one cannot truncate the parse.
    fn argument_list(rest: &str) -> Option<&str> {
        let mut depth = 1_usize;
        let mut in_string = false;
        let mut escaped = false;
        for (index, byte) in rest.bytes().enumerate() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    in_string = false;
                }
                continue;
            }
            match byte {
                b'"' => in_string = true,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&rest[..index]);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// The first string literal in an argument list, terminated by an
    /// unescaped quote rather than by the first quote of any kind.
    fn first_literal(arguments: &str) -> Option<&str> {
        let open = arguments.find('"')?;
        let rest = &arguments[open + 1..];
        let mut escaped = false;
        for (index, byte) in rest.bytes().enumerate() {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                return Some(&rest[..index]);
            }
        }
        None
    }

    /// The two shapes that legitimately carry a `&'static str` binding
    /// instead of a literal: the two function signatures, and the wrapper
    /// that forwards its own parameter. Anything else passing a binding is
    /// a cancellation edge whose reason this scan cannot read, and that is
    /// a failure rather than a skip — a reason the scan cannot see is a
    /// reason nobody had to label.
    const FORWARDING: [&str; 2] = [
        "active: ActivePreparedSuccessor, reason: &'static str",
        "active, reason",
    ];

    let mut reasons = std::collections::BTreeSet::new();
    for call in source.split(marker).skip(1) {
        let arguments = argument_list(call).expect("a balanced call argument list");
        match first_literal(arguments) {
            Some(reason) => {
                reasons.insert(reason.to_owned());
            }
            None => {
                // rustfmt gives a wrapped signature a trailing comma; the
                // shape is the same one either way.
                let normalized = arguments.split_whitespace().collect::<Vec<_>>().join(" ");
                let normalized = normalized.trim_end_matches(',');
                assert!(
                    FORWARDING.contains(&normalized),
                    "a settlement is passed a reason this scan cannot read: {normalized:?}. \
                         Pass the reason as a literal at the call site, or add the new \
                         forwarding shape here deliberately.",
                );
            }
        }
    }
    assert!(
        reasons.len() >= 9,
        "the scan found only {} reasons, which means it stopped matching the call \
             sites it is supposed to read: {reasons:?}",
        reasons.len(),
    );

    /// Reasons this file passes that no label maps, found by this test and
    /// reported rather than relabelled: choosing a bucket for a settlement
    /// changes what the metric means, and that is not a test's call.
    const UNLABELLED: [&str; 1] = ["planned relocation expired before commit"];
    for reason in &reasons {
        let label = crate::playback_control::preparation_cancelled_label(reason);
        assert!(
            crate::playback_control::PREPARATION_CANCELLED_REASONS.contains(&label),
            "{reason:?} maps to {label:?}, which is not a bucket the counter has",
        );
        if UNLABELLED.contains(&reason.as_str()) {
            assert_eq!(
                label, "other",
                "{reason:?} is recorded here as a known attribution gap; if it has \
                     been given a label, remove it from UNLABELLED",
            );
        } else {
            assert_ne!(
                label, "other",
                "{reason:?} is a cancellation edge whose teardowns are unattributable: \
                     give it a label, or add it to UNLABELLED with a reason",
            );
        }
    }
    for unlabelled in UNLABELLED {
        assert!(
            reasons.contains(unlabelled),
            "{unlabelled:?} is no longer passed anywhere in this file",
        );
    }

    assert_eq!(
        crate::playback_control::preparation_cancelled_label("a reason no build emits"),
        "other",
        "an unmapped reason must count as an unexplained teardown, never vanish",
    );
}

/// A control envelope that will be admitted for preparation: a client that
/// explicitly offers two pipelines and names the action. The throughput
/// value remains rollout evidence; it is not an admission gate.
fn preparing_control_request(
    route: &MediaSessionRoute,
) -> crate::playback_control::ControlRequestV1 {
    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec!["prepare_replacement".to_owned()]);
    request.observed_download_bps = Some(100_000_000);
    request.capabilities = Some(crate::playback_control::DynamicCapabilities {
        presentation_target: None,
        decoder_caps: None,
        platform: crate::playback_control::ClientPlatform::Apple,
        max_height: 2160,
        codecs: vec![crate::playback_control::CodecPolicy::H264],
        dynamic_ranges: vec![crate::playback_control::DynamicRangePolicy::Sdr],
        dual_player_preparation: true,
    });
    request
}

/// Sleep past the per-session control budget.
///
/// A second exchange inside `playback_control::MIN_CONTROL_INTERVAL` is
/// answered 429 and never reaches the selection engine, so a preparation
/// test that skipped this would assert an empty ledger against a request
/// the server declined to consider — and would read as "staging is broken".
///
/// 260 ms rather than the constant itself, because that constant is
/// private and the fifteen exchange-floor sleeps already in this module
/// all spell it this way. Widening a production constant's visibility for
/// one test helper, while leaving fifteen literals beside it, would buy a
/// second idiom rather than remove one. Migrating all sixteen is worth
/// doing — in a change that is not also correcting a resume.
async fn pace_control_exchanges() {
    tokio::time::sleep(std::time::Duration::from_millis(260)).await;
}

/// Wait for the detached candidate keyed to this exact predecessor.
///
/// Keyed rather than counted: the process-global in-flight count may still
/// be zero before the spawned future receives its first poll, so polling it
/// would let an assertion run against a ledger nothing had written yet.
async fn await_preparation_candidate(state: &AppState, route: &MediaSessionRoute) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if take_preparation_candidate_completion(state, &route.incarnation_id) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("detached preparation candidate completed");
}

/// A VOD session — which is what every public create actually is — has a
/// gate. The first version of this change resolved only the rolling
/// registry, so it staged nothing in production while its own tests
/// passed against a registry viewers never enter.
#[tokio::test]
async fn a_vod_session_resolves_a_preparation_gate() {
    let dir = crate::test_tempdir().expect("state dir");
    let (_app, state) = super::super::tests::test_app_with_state();
    let session_id = uuid::Uuid::new_v4().to_string();
    assert!(
        state
            .transcode
            .session_preparation_gate(&session_id)
            .await
            .is_none(),
        "a session neither engine knows has no slot to take"
    );

    state
        .transcode
        .vod_for_test()
        .install_http_test_session(&session_id, staged_source_file(), dir.path())
        .await;
    assert!(
        state
            .transcode
            .session_preparation_gate(&session_id)
            .await
            .is_some(),
        "the VOD engine serves every public session and must answer here"
    );
}

/// A plausible accepted playhead for the staging tests that are not about
/// *where* the successor resumes.
///
/// Deliberately nonzero: the fixture route starts at `media_origin_ms` 0
/// with nothing fetched, so a zero here would let a resume computed from
/// entirely the wrong quantity agree with the right one by accident.
const STAGED_ACCEPTED_FILM_TIME_MS: i64 = 30_000;

/// The fixture's own source row. The seam reads it, and staging refuses
/// without a snapshot — `0/0` is the sentinel that would refuse the
/// successor a takeover forever.
async fn staging_source(fixture: &HlsDeliveryFixture) -> plurx_core::domain::MediaFile {
    fixture
        .store
        .get_file(fixture.file_id())
        .await
        .expect("fixture file lookup")
        .expect("the fixture has a source")
}

/// A remote successor owner is asked to capture only when it says it can.
///
/// A peer built before first-preparation capture still advertises retained
/// receipts, accepts PREPARE and primes a full uncaptured attachment, which
/// `prepared_prime_is_ready` then refuses because the row is still pending.
/// Stamping capture for it spends the whole prime for nothing on every
/// routed change during a rolling upgrade.
#[tokio::test]
async fn a_peer_without_prepared_capture_is_primed_without_a_capture_reservation() {
    use crate::transcode::Presentation;
    let state = resolver_state();
    let local = state.node_id.clone();
    assert!(
        successor_owner_captures_output(&state, &local, Presentation::Vod, true).await,
        "this node seals its own capture"
    );
    assert!(!successor_owner_captures_output(&state, &local, Presentation::Vod, false).await);
    assert!(!successor_owner_captures_output(&state, &local, Presentation::Live, true).await);
    assert!(
        !successor_owner_captures_output(&state, "worker", Presentation::Vod, true).await,
        "an owner with no advertisement is an older peer"
    );
    let mut older = crate::media_pool::local_snapshot(&crate::media_pool::MediaPoolDeps::from(&state)).await;
    older.node_id = "worker".to_owned();
    older.retained_output_receipts = true;
    older.prepared_output_capture = false;
    let mut wire = serde_json::to_value(&older).expect("snapshot");
    wire.as_object_mut()
        .expect("snapshot object")
        .remove("prepared_output_capture");
    let older: crate::media_pool::MediaNodeSnapshot =
        serde_json::from_value(wire).expect("a pre-capture advertisement still parses");
    state
        .media_pool
        .cache_snapshot_for_test(older.clone())
        .await;
    assert!(state.media_pool.retained_output_receiver("worker").await);
    assert!(
        !successor_owner_captures_output(&state, "worker", Presentation::Vod, true).await,
        "retained receipts predate capture and do not imply it"
    );
    // The same decision drives the wire: an older peer denies unknown fields,
    // so its prime request must not carry the admitted predecessor epoch.
    let incarnation = uuid::Uuid::new_v4().to_string();
    let session = uuid::Uuid::new_v4().to_string();
    let request = |captures| {
        serde_json::to_value(remote_prepare_request(
            &incarnation,
            &session,
            7,
            3,
            captures,
        ))
        .expect("prepare request serializes")
    };
    let captures = successor_owner_captures_output(&state, "worker", Presentation::Vod, true).await;
    let to_older = request(captures);
    assert!(
        to_older.get("expected_predecessor_owner_epoch").is_none(),
        "an older peer's prime request carries no capture epoch: {to_older}"
    );
    let mut current = older;
    current.prepared_output_capture = true;
    state.media_pool.cache_snapshot_for_test(current).await;
    let captures = successor_owner_captures_output(&state, "worker", Presentation::Vod, true).await;
    assert!(captures);
    assert_eq!(
        request(captures)["expected_predecessor_owner_epoch"],
        3,
        "a capture receiver is fenced on the admitted predecessor epoch"
    );
}

fn staged_predecessor_recipe(route: &MediaSessionRoute) -> RemoteStartRequest {
    RemoteStartRequest {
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
        source_size: 4_096,
        source_mtime: 1_700_000_000,
        typeless_playlist: false,
        library_channel: None,
        request: staged_candidate_request(),
    }
}

/// The real source snapshot the seam reads. `0/0` is the codebase's
/// "this placement never saw the file" sentinel and would refuse the
/// successor a takeover forever, so the fixture carries a readable one.
fn staged_source_file() -> plurx_core::domain::MediaFile {
    plurx_core::domain::MediaFile { audio_equivalence: Vec::new(),
        downloaded_subtitles: Vec::new(),
        id: 11,
        item_id: 1,
        path: std::path::PathBuf::from("/library/staged.mkv"),
        size: 4_096,
        mtime: 1_700_000_000,
        duration_ms: Some(3_600_000),
        container: Some("mkv".into()),
        video_codec: Some("h264".into()),
        video_codec_tag: None,
        field_order: None,
        video_profile: None,
        width: Some(3840),
        height: Some(2160),
        bit_depth: Some(8),
        hdr: None,
        hdr_format: None,
        max_cll: None,
        max_fall: None,
        mastering_max_luminance: None,
        luminance_source: None,
        hdr10plus_authored: None,
        bitrate: Some(18_183_000),
        audio_streams: vec![],
        subtitle_streams: vec![],
        scanned_at: 0,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: Default::default(),
    }
}

fn staged_candidate_request() -> crate::transcode::SessionRequest {
    crate::transcode::SessionRequest {
        split_audio: false,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        source_telemetry: None,
        speaker_atmos_source: None,
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        control_sequence: None,
        file_id: 11,
        playback_id: "stage-player".to_owned(),
        request_id: None,
        automatic: true,
        previous_session_id: None,
        reopen_reason: None,
        kind: crate::transcode::SessionKind::Transcode { height: 1080 },
        start_seconds: 0.0,
        audio_index: None,
        audio_delivery: None,
        audio_claim: None,
        subtitle_burn: None,
        audio_offset_ms: 0,
        hdr10: false,
        presentation: crate::transcode::Presentation::Vod,
        block_budget_secs: None,
        transport: None,
    }
}

#[tokio::test]
async fn prepared_candidate_reuses_the_ordinary_plan_for_original_and_compound_changes() {
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "planning-unrelated").await;
    let route = MediaSessionRoute {
        response_json: "{}".to_owned(),
        ..crate::media_sessions::takeover_eligible_route(
            "planning-session",
            "00000000-0000-4000-8000-0000000000a1",
        )
    };
    let predecessor = staged_predecessor_recipe(&route);
    let source = staged_source_file();
    let caps = caps_v2(
        r#"{"v":2,"video":[{"codec":"h264","present":["sdr"],"max_height":2160}],"audio":["aac"],"containers":["mkv","mp4"]}"#,
    );
    let mut selection = crate::playback_control::ClientSelection {
        quality: crate::playback_control::QualitySelection::Original,
        audio_track: None,
        subtitle: crate::playback_control::SubtitleSelection {
            mode: crate::playback_control::SubtitleMode::Off,
            track: None,
        },
        audio_offset_ms: 0,
        codec: crate::playback_control::CodecPolicy::Auto,
        dynamic_range: crate::playback_control::DynamicRangePolicy::Auto,
    };
    let original = plan_preparation_candidate(
        &fixture.state,
        &predecessor,
        Some(&caps),
        None,
        &selection,
        &source,
        1080,
    )
    .await
    .expect("Original plan");
    assert!(matches!(
        original.kind,
        crate::transcode::SessionKind::Copy { .. }
    ));
    assert!(!original.automatic);

    let compound_caps = caps_v2(
        r#"{"v":2,"video":[{"codec":"h264","present":["sdr"],"max_height":2160},{"codec":"hevc","present":["hdr10"],"max_height":2160}],"audio":["aac"],"containers":["mkv","mp4"]}"#,
    );
    let mut hdr_source = source.clone();
    hdr_source.video_codec = Some("hevc".into());
    hdr_source.bit_depth = Some(10);
    hdr_source.hdr = Some("hdr10".into());
    selection.codec = crate::playback_control::CodecPolicy::H264;
    selection.dynamic_range = crate::playback_control::DynamicRangePolicy::Sdr;
    let converted_original = plan_preparation_candidate(
        &fixture.state,
        &predecessor,
        Some(&compound_caps),
        None,
        &selection,
        &hdr_source,
        1080,
    )
    .await
    .expect("Original plus explicit H.264/SDR policy");
    assert!(matches!(
        converted_original.kind,
        crate::transcode::SessionKind::Transcode { .. }
    ));
    assert!(!converted_original.hdr10);

    selection.codec = crate::playback_control::CodecPolicy::Hevc;
    selection.dynamic_range = crate::playback_control::DynamicRangePolicy::Hdr10;
    let matching_original = plan_preparation_candidate(
        &fixture.state,
        &predecessor,
        Some(&compound_caps),
        None,
        &selection,
        &hdr_source,
        1080,
    )
    .await
    .expect("matching Original policy");
    assert!(matches!(
        matching_original.kind,
        crate::transcode::SessionKind::Copy { .. }
    ));

    selection.codec = crate::playback_control::CodecPolicy::Hevc;
    selection.dynamic_range = crate::playback_control::DynamicRangePolicy::Auto;
    assert!(plan_preparation_candidate(
        &fixture.state,
        &predecessor,
        Some(&compound_caps),
        None,
        &selection,
        &source,
        1080,
    )
    .await
    .is_err());

    selection.quality = crate::playback_control::QualitySelection::Manual { height: 720 };
    selection.codec = crate::playback_control::CodecPolicy::Auto;
    selection.dynamic_range = crate::playback_control::DynamicRangePolicy::Auto;
    selection.audio_track = Some(1);
    selection.audio_offset_ms = 125;
    selection.subtitle = crate::playback_control::SubtitleSelection {
        mode: crate::playback_control::SubtitleMode::Burn,
        track: Some(2),
    };
    let compound = plan_preparation_candidate(
        &fixture.state,
        &predecessor,
        Some(&caps),
        None,
        &selection,
        &source,
        1080,
    )
    .await
    .expect("compound plan");
    assert_eq!(
        compound.kind,
        crate::transcode::SessionKind::Transcode { height: 720 }
    );
    assert_eq!(compound.audio_index, Some(1));
    assert_eq!(compound.audio_offset_ms, 125);
    assert_eq!(compound.subtitle_burn, Some(2));

    // A recovery incumbent: a VOD request whose prerequisite was refused,
    // sealed onto the rolling engine. Its request still says Vod; its
    // successor must stay rolling, and must not inherit the sealed layout,
    // whose soundtrack would override the one the change asked for.
    let mut recovery_predecessor = predecessor.clone();
    recovery_predecessor.request.seal_rolling_delivery(
        crate::transcode::RollingHlsLayout::SplitV1 {
            video: "a".repeat(64),
            audio: "b".repeat(64),
            audio_index: 0,
        },
        recovery_predecessor.request.kind,
        None,
    );
    assert_eq!(
        recovery_predecessor.request.presentation,
        crate::transcode::Presentation::Vod
    );
    let recovery = plan_preparation_candidate(
        &fixture.state,
        &recovery_predecessor,
        Some(&caps),
        None,
        &selection,
        &source,
        1080,
    )
    .await
    .expect("recovery plan");
    assert_eq!(recovery.presentation, crate::transcode::Presentation::Live);
    assert!(recovery.rolling_hls_layout.is_none());
    assert_eq!(recovery.audio_index, Some(1));
    // A rolling start skips the VOD attempt and with it the operator's
    // live-recovery switch, so preparation answers to that switch itself.
    fixture
        .state
        .store
        .put_setting(plurx_core::store::keys::VOD_LIVE_RECOVERY, "false")
        .await
        .expect("disable the fallback");
    let refused = plan_preparation_candidate(
        &fixture.state,
        &recovery_predecessor,
        Some(&caps),
        None,
        &selection,
        &source,
        1080,
    )
    .await
    .expect_err("no rolling successor while the engine is disabled");
    assert_eq!(refused.code(), Some("prepared_output_unsupported"));
    fixture
        .state
        .store
        .put_setting(plurx_core::store::keys::VOD_LIVE_RECOVERY, "true")
        .await
        .expect("restore the fallback");

    let mut rolling_predecessor = predecessor;
    rolling_predecessor.request.presentation = crate::transcode::Presentation::Live;
    let rolling = plan_preparation_candidate(
        &fixture.state,
        &rolling_predecessor,
        Some(&caps),
        None,
        &selection,
        &source,
        1080,
    )
    .await
    .expect("rolling plan");
    assert_eq!(rolling.presentation, crate::transcode::Presentation::Live);
}

#[test]
fn prepared_audio_inherits_the_snapshot_and_refuses_channel_changes() {
    use plurx_core::playback::audio::{AudioAction, AudioClaim, AudioDelivery, AudioSink};
    let mut source = staged_source_file();
    source.audio_streams = vec![
        plurx_core::domain::AudioStream {
            index: 0,
            codec: "aac".into(),
            channels: Some(6),
            sample_rate: Some(48_000),
            ..Default::default()
        },
        plurx_core::domain::AudioStream {
            index: 1,
            codec: "aac".into(),
            channels: Some(2),
            sample_rate: Some(48_000),
            ..Default::default()
        },
    ];
    let mut predecessor = staged_candidate_request();
    predecessor.audio_index = Some(0);
    predecessor.audio_claim = Some(AudioClaim { hls_truehd_sample_entry: None,
            muxed_copy: None,
        decoders: vec!["aac".into()],
        sinks: vec![AudioSink {
            limits: None,
            evidence: None,
            codec: "aac".into(),
            max_channels: 6,
            passthrough: false,
            sample_rates_hz: vec![48_000],
        }],
    });
    predecessor.audio_delivery = Some(AudioDelivery {
        source_index: None,
        action: AudioAction::Encode {
            codec: "aac".into(),
            channels: 6,
            layout: Some("5.1".into()),
            bitrate_kbps: 320,
            sample_rate: 48_000,
        },
        downmix: None,
        reason: "accepted route".into(),
    });
    let mut candidate = predecessor.clone();
    candidate.kind = crate::transcode::SessionKind::Transcode { height: 720 };
    preserve_prepared_audio(&predecessor, &mut candidate, &source)
        .expect("same audio at another video rung");
    assert_eq!(
        candidate
            .audio_delivery
            .as_ref()
            .expect("candidate audio")
            .byte_identity(),
        predecessor
            .audio_delivery
            .as_ref()
            .expect("incumbent audio")
            .byte_identity()
    );
    candidate.kind = crate::transcode::SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    preserve_prepared_audio(&predecessor, &mut candidate, &source)
        .expect("copy video retains encoded audio");
    assert!(matches!(
        candidate.kind,
        crate::transcode::SessionKind::Copy { aac: true, .. }
    ));
    candidate.audio_index = Some(1);
    assert!(preserve_prepared_audio(&predecessor, &mut candidate, &source).is_err());
    candidate = predecessor.clone();
    candidate.audio_claim.as_mut().expect("sink claim").sinks[0].max_channels = 2;
    assert!(preserve_prepared_audio(&predecessor, &mut candidate, &source).is_err());
}

#[test]
fn prepared_full_encode_successor_of_a_copied_stereo_track_stages() {
    use plurx_core::playback::audio::{AudioAction, AudioClaim, AudioDelivery, AudioSink};
    let mut source = staged_source_file();
    source.audio_streams = vec![plurx_core::domain::AudioStream {
        index: 0,
        profile: Some("LC".into()),
        codec: "aac".into(),
        channels: Some(2),
        sample_rate: Some(48_000),
        ..Default::default()
    }];
    let mut predecessor = staged_candidate_request();
    predecessor.kind = crate::transcode::SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    predecessor.presentation = crate::transcode::Presentation::Vod;
    predecessor.audio_index = Some(0);
    predecessor.audio_claim = Some(AudioClaim { hls_truehd_sample_entry: None,
            muxed_copy: None,
        decoders: vec!["aac".into()],
        sinks: vec![AudioSink {
            limits: None,
            evidence: None,
            codec: "aac".into(),
            max_channels: 2,
            passthrough: false,
            sample_rates_hz: vec![48_000],
        }],
    });
    predecessor.audio_delivery = Some(AudioDelivery {
        source_index: None,
        action: AudioAction::Copy {
            codec: "aac".into(),
            channels: 2,
        },
        downmix: None,
        reason: "copied".into(),
    });
    let mut candidate = predecessor.clone();
    candidate.kind = crate::transcode::SessionKind::Transcode { height: 720 };
    preserve_prepared_audio(&predecessor, &mut candidate, &source)
        .expect("stereo AAC copy to stereo AAC encode is decoder-identical");
    let audio = candidate
        .audio_delivery
        .as_ref()
        .expect("re-resolved audio");
    assert!(
        audio.transcodes(),
        "a full-encode VOD successor encodes its audio"
    );
    assert_eq!(audio.presentation_identity(), Some(("aac", 2)));

    source.audio_streams[0].profile = None;
    assert!(preserve_prepared_audio(&predecessor, &mut candidate, &source).is_err());
    source.audio_streams[0].profile = Some("HE-AAC".into());
    assert!(preserve_prepared_audio(&predecessor, &mut candidate, &source).is_err());
    source.audio_streams[0].profile = Some("LC".into());
    source.audio_streams[0].sample_rate = Some(44_100);
    assert!(preserve_prepared_audio(&predecessor, &mut candidate, &source).is_err());
    predecessor.split_audio = true;
    preserve_prepared_audio(&predecessor, &mut candidate, &source)
        .expect("the matching native companion preserves the decoder clock");
    assert!(candidate.audio_delivery.as_ref().expect("paired fallback").transcodes());
    assert_eq!(
        candidate.prepared_audio_delivery(&source).expect("reserved copy").action,
        predecessor.audio_delivery.as_ref().expect("incumbent").action
    );
    candidate.finite_bitrate_limit_bps = Some(3_000_000);
    assert!(preserve_prepared_audio(&predecessor, &mut candidate, &source).is_err());
}

#[test]
fn a_verified_peer_fel_may_change_the_incumbents_audio_and_an_unbuilt_fallback_may_not() {
    use crate::transcode::VodCopyLayout;
    use plurx_core::playback::audio::{AudioAction, AudioDelivery};
    let mut source = staged_source_file();
    source.audio_streams = vec![plurx_core::domain::AudioStream {
        index: 0,
        codec: "eac3".into(),
        channels: Some(6),
        sample_rate: Some(48_000),
        ..Default::default()
    }];
    let mut incumbent = staged_candidate_request();
    incumbent.presentation = crate::transcode::Presentation::Vod;
    incumbent.audio_index = Some(0);
    incumbent.audio_delivery = Some(AudioDelivery {
        source_index: None,
        action: AudioAction::Copy {
            codec: "eac3".into(),
            channels: 6,
        },
        downmix: None,
        reason: "copied".into(),
    });
    let encoded = AudioDelivery {
        source_index: None,
        action: AudioAction::Encode {
            codec: "aac".into(),
            channels: 6,
            layout: Some("5.1".into()),
            bitrate_kbps: 320,
            sample_rate: 48_000,
        },
        downmix: None,
        reason: "encoded".into(),
    };
    let mut pending = incumbent.clone();
    pending.kind = crate::transcode::SessionKind::Transcode { height: 2160 };
    pending.split_audio = true;
    pending.audio_delivery = Some(encoded.clone());
    pending.prepare_vod_copy_layout();
    assert_eq!(pending.vod_copy_layout, Some(VodCopyLayout::PendingEncodedV1));

    let mut unbuilt = pending.clone();
    assert_eq!(
        super::preparation::settle_uncaptured_layout(&incumbent, &mut unbuilt, &source, false),
        Err(super::preparation::PreparationStageRefusal::AudioConfigurationChanged)
    );
    assert_eq!(unbuilt.vod_copy_layout, Some(VodCopyLayout::PendingEncodedV1));

    super::preparation::settle_uncaptured_layout(&incumbent, &mut pending, &source, true)
        .expect("the peer rendered this soundtrack and the response names it");
    assert_eq!(pending.vod_copy_layout, None);
    assert!(!pending.split_audio);
    assert_eq!(
        pending.prepared_audio_delivery(&source),
        Some(encoded),
        "the response states the muxed soundtrack the peer verified"
    );
}

#[test]
fn create_cannot_accept_a_client_authored_audio_delivery() {
    let body: CreateSession = serde_json::from_value(serde_json::json!({"playback_id":"audio-authority", "audio_delivery":{"action":{"kind":"copy","codec":"eac3","channels":6},"reason":"forged"}})).expect("legacy-compatible unknown field handling");
    let request = body.into_request(1, 720);
    assert!(request.audio_delivery.is_none() && request.audio_claim.is_none());
}

/// Drive the **ingress** control gate, not the helper behind it.
///
/// That gate returns before `verify_authority` ever runs, so a version of
/// this test that called the classifier directly would pass with the gate
/// reverted to its old unconditional 425 — which is the one fact this
/// change turns on. An adversarial review found exactly that mutation
/// surviving, so this posts a real exchange at a durable route instead.
#[tokio::test]
async fn the_ingress_control_gate_answers_a_lost_owner_gone() {
    let dir = crate::test_tempdir().expect("state dir");
    let fixture = HlsDeliveryFixture::publish(dir.path(), "control-loss-unrelated").await;
    let user = fixture
        .store
        .create_user("control-loss", "hash", false)
        .await
        .expect("control-loss user");
    let session_id = uuid::Uuid::new_v4().to_string();
    let incarnation_id = uuid::Uuid::new_v4().to_string();
    activate_ready(
        &fixture.store,
        MediaSessionActivation {
            recovery_epoch: String::new(),
            expected_desired_revision: None,
            incarnation_id: incarnation_id.clone(),
            session_id: session_id.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: "control-loss".to_owned(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: false,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: "former-owner".to_owned(),
            // Active, long outside its lease, and serving EVENT — a
            // readable recipe that no takeover can ever act on, which is
            // the dominant real case rather than a malformed one. The
            // response is a real one too, because control admission needs
            // a bootstrap before it reaches the gate under test.
            lease_expires_at_ms: 2,
            recipe_json: crate::media_sessions::takeover_eligible_route(
                &session_id,
                &incarnation_id,
            )
            .recipe_json
            .replace("\"typeless_playlist\":true", "\"typeless_playlist\":false")
            .replace("\"user_id\":7", &format!("\"user_id\":{}", user.id)),
            response_json: serde_json::to_string(&StartResponse {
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
                session_id: session_id.clone(),
                playlist_url: format!("/api/v1/hls/{session_id}/index.m3u8"),
                duration_ms: Some(60_000),
                start_seconds: 0.0,
                media_origin_ms: Some(0),
                height: 720,
                encoder: "software".to_owned(),
                vod: false,
                startup_seek_ready_ms: None,
                ladder: vec![],
                prior_kbps: None,
                delivered_dynamic_range: Some("sdr".to_owned()),
                delivered_dolby_vision_profile: None,
                delivered_hdr10plus: None,
                control: crate::playback_control::ControlBootstrap::new(
                    &session_id,
                    &incarnation_id,
                    1,
                    crate::playback_control::ROLLING_LEASE_TIMEOUT_MS,
                ),
                plan_notes: Vec::new(),
            })
            .expect("start response"),
            publication_ready_at_ms: 0,
            media_origin_ms: 0,
            now_ms: 1,
        },
    )
    .await;

    let body = Bytes::from(
        serde_json::to_vec(&control_request(incarnation_id.clone())).expect("control request"),
    );
    let response = control_inner(
        fixture.state.clone(),
        session_id,
        body,
        unix_ms().saturating_add(4_000),
    )
    .await;

    assert_eq!(
        response.status(),
        StatusCode::GONE,
        "a control exchange against an owner nothing can replace must not ask for a retry"
    );
    let (_, body) = control_body(response).await;
    assert_eq!(body["code"], "owner_lost");
    assert!(
        body.get("retry_after_ms").is_none(),
        "a hint is what all three reporters read as an instruction to keep going"
    );
    assert_eq!(body["generation"], incarnation_id);
}

/// Its counterpart, through the same gate: a session a survivor can still
/// claim keeps the retryable answer and its hint.
#[tokio::test]
async fn the_ingress_control_gate_keeps_a_claimable_owner_retryable() {
    let route = {
        let mut route = eligible_owner_loss_route();
        route.lease_expires_at_ms = 1;
        route
    };
    let (status, body) = control_body(control_owner_answer(&route, Some(3), NOW_MS)).await;
    assert_eq!(status, StatusCode::TOO_EARLY);
    assert_eq!(body["code"], "owner_transition");
    assert_eq!(body["retry_after_ms"], 500);
    assert_eq!(
        body["control_epoch"], 3,
        "the client still needs the epoch it was fenced against"
    );
}

/// And the loss answer carries it too, when the caller has one.
#[tokio::test]
async fn the_loss_answer_reports_the_epoch_its_caller_was_fenced_against() {
    let mut route = untakeoverable_owner_loss_route();
    route.lease_expires_at_ms = 1;

    let (status, body) = control_body(control_owner_answer(&route, Some(3), NOW_MS)).await;
    assert_eq!(status, StatusCode::GONE);
    assert_eq!(body["code"], "owner_lost");
    assert_eq!(body["control_epoch"], 3);
    assert_eq!(body["generation"], route.incarnation_id);
}

/// The relay passes `owner_epoch` as an `Option`, and a peer's answer is
/// validated against a strict `(status, code)` allowlist before it reaches
/// a client — so the owner-side shape has to be a legal control body too.
#[tokio::test]
async fn the_relay_shaped_loss_answer_is_a_legal_control_body() {
    let mut route = untakeoverable_owner_loss_route();
    route.lease_expires_at_ms = 1;

    let (status, body) = control_body(control_owner_answer(&route, None, NOW_MS)).await;
    assert_eq!(status, StatusCode::GONE);
    let parsed: crate::playback_control::ControlErrorBody =
        serde_json::from_value(body).expect("the relay deserializes this exact shape");
    assert!(
        parsed.is_valid_for_status(status.as_u16()),
        "a body the relay would refuse never reaches the client at all"
    );
    assert_eq!(parsed.code, "owner_lost");
    assert!(parsed.retry_after_ms.is_none());
    assert!(
        parsed.control_epoch.is_none(),
        "the relay has no epoch to report and must not invent one"
    );
}

/// A committed replacement is pending publication with a live lease, so it
/// is a transition on this plane too — and its recipe, being a VOD
/// handle's, is one no takeover would ever accept. Classifying on the
/// recipe alone would end a session whose successor is alive.
#[tokio::test]
async fn a_publication_fence_with_a_live_lease_stays_retryable_on_the_control_plane() {
    let mut route = untakeoverable_owner_loss_route();
    route.lease_expires_at_ms = NOW_MS + 1;
    route.publication_ready_at_ms =
        NOW_MS + plurx_core::domain::MEDIA_SESSION_HANDOFF_SAFETY_WINDOW_MS;

    let (status, body) = control_body(control_owner_answer(&route, Some(3), NOW_MS)).await;
    assert_eq!(status, StatusCode::TOO_EARLY);
    assert_eq!(body["code"], "owner_transition");
}

/// The two blocked-GET caps answer a client differently, because they mean
/// different things to it.
///
/// Both used to answer `segment_wait_busy` with a message about "this
/// session", which was wrong for half of them: a node at its own ceiling is
/// not this player asking for too much, and a client told to slow its own
/// requests does the wrong thing about it. Both still answer 503 — the
/// retry ladder is unchanged — but the code and the sentence say which
/// limit was reached.
#[tokio::test]
async fn the_two_blocked_get_caps_answer_a_client_apart() {
    use crate::waitpool::WaitRefused;

    let (viewer_status, viewer) = error_body(vod_error(
        "sess-a",
        crate::vodserve::VodError::Busy(WaitRefused::SessionBusy),
    ))
    .await;
    assert_eq!(viewer_status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(viewer["code"], "segment_wait_busy");
    assert!(
        viewer["message"]
            .as_str()
            .expect("a message")
            .contains("this session"),
        "the per-viewer refusal says whose limit it was"
    );

    let (node_status, node) = error_body(vod_error(
        "sess-a",
        crate::vodserve::VodError::Busy(WaitRefused::PoolFull),
    ))
    .await;
    assert_eq!(
        node_status,
        StatusCode::SERVICE_UNAVAILABLE,
        "still retryable — the ladder does not change"
    );
    assert_eq!(node["code"], "node_wait_capacity");
    assert_ne!(
        node["code"], viewer["code"],
        "a client cannot act on a distinction it cannot see"
    );
    assert!(
        node["message"]
            .as_str()
            .expect("a message")
            .contains("server"),
        "and the node refusal does not blame the player for it"
    );
}

/// S-02: the three verdicts an expired materialize deadline can return
/// answer a client as three different things. A rendition that never got an
/// encoder permit is the retryable segment wait every client already reads
/// as "not yet" on an attached playback (`segment_pending`, in the
/// contract's `segment_503_not_yet` row), with the capacity classification
/// carried in its body — not the terminal 502 `producer_failed`.
#[tokio::test]
async fn expired_materialize_verdicts_answer_capacity_producer_and_publication_apart() {
    let (capacity_status, capacity) = error_body(vod_error(
        "sess-a",
        crate::vodserve::VodError::CapacityUnavailable {
            reason: "waiting for an encoder permit".into(),
            retry_after: std::time::Duration::from_secs(2),
        },
    ))
    .await;
    assert_eq!(capacity_status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(capacity["code"], "segment_pending");
    assert_eq!(capacity["cause"], "transcode_capacity_pending");
    assert!(
        capacity["message"]
            .as_str()
            .is_some_and(|message| message.contains("waiting for an encoder permit")),
        "{capacity}"
    );
    let contract: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/playback/playback-surface-contract.json"),
        )
        .expect("read the surface contract"),
    )
    .expect("surface contract");
    let segment_not_yet = contract["sources"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == "segment_503_not_yet"))
        .expect("segment_503_not_yet row");
    assert!(
        segment_not_yet["codes"]
            .as_array()
            .is_some_and(|codes| codes.iter().any(|code| *code == capacity["code"])),
        "a capacity wait on a segment must carry a code clients retry: {segment_not_yet}"
    );

    let (producer_status, producer) = error_body(vod_error(
        "sess-a",
        crate::vodserve::VodError::ProducerFailed("no fragment".into()),
    ))
    .await;
    assert_eq!(producer_status, StatusCode::BAD_GATEWAY);
    assert_eq!(producer["code"], "producer_failed");

    let (publication_status, publication) = error_body(vod_error(
        "sess-a",
        crate::vodserve::VodError::PublicationFailed("delivered, not published".into()),
    ))
    .await;
    assert_eq!(publication_status, StatusCode::BAD_GATEWAY);
    assert_eq!(publication["code"], "segment_publication_failed");
}

/// A failure while a stream plays, as the producer records it, with what a
/// client may not read: a media tool's own log, or one of the server's files.
fn private_playback_failures() -> [(String, &'static str); 3] {
    [
        (
            crate::transcode::with_helper_log(
                "DV window refused before publication: DV encoder failed: exit status: 1",
                Some("[hevc_nvenc @ 0x55d0a1] Cannot load libcuda.so.1"),
            ),
            "DV encoder failed: exit status: 1",
        ),
        (
            "sink refused: writing /var/cache/plurx/vod/ab12/seg00004.m4s: disk full".to_owned(),
            "",
        ),
        (
            crate::transcode::with_helper_log(
                "opening /srv/media/Film.mkv failed",
                Some("[matroska] EBML header parsing failed"),
            ),
            "",
        ),
    ]
}

fn assert_public_failure(answer: &str, kept: &str) {
    for private in ["libcuda", "0x55d0a1", "helper log", "/var", "/srv", "Film.mkv", "EBML"] {
        assert!(!answer.contains(private), "{private}: {answer}");
    }
    assert!(!answer.trim().is_empty(), "a refusal still says something");
    assert!(answer.contains(kept), "{kept}: {answer}");
}

/// A stream that fails while it plays answers its client's next request with
/// the recorded cause. The tool's log and the server's paths stay in the log.
#[tokio::test]
async fn a_failed_stream_never_shows_the_client_a_tool_log_or_a_server_path() {
    use crate::vodserve::VodError;

    for (reason, kept) in private_playback_failures() {
        let retry_after = std::time::Duration::from_secs(2);
        for (error, http, code) in [
            (
                vod_error("sess-a", VodError::ProducerFailed(reason.clone())),
                StatusCode::BAD_GATEWAY,
                "producer_failed",
            ),
            (
                vod_error("sess-a", VodError::PublicationFailed(reason.clone())),
                StatusCode::BAD_GATEWAY,
                "segment_publication_failed",
            ),
            (
                vod_error(
                    "sess-a",
                    VodError::CapacityUnavailable {
                        reason: reason.clone(),
                        retry_after,
                    },
                ),
                StatusCode::SERVICE_UNAVAILABLE,
                "segment_pending",
            ),
            (
                playlist_error("sess-a", PlaylistError::SessionFailed(reason.clone())),
                StatusCode::BAD_GATEWAY,
                "session_failed",
            ),
            (
                response_publication_rejection(
                    crate::transcode::MediaResponsePublicationRejection::ProducerEnded(
                        reason.clone(),
                    ),
                ),
                StatusCode::BAD_GATEWAY,
                "producer_ended",
            ),
        ] {
            let (status, body) = error_body(error).await;
            assert_eq!(status, http, "{body}");
            assert_eq!(body["code"], code);
            let message = body["message"].as_str().expect("a message");
            assert_public_failure(message, kept);
            if code == "producer_ended" && !kept.is_empty() {
                assert!(
                    message.ends_with("media already listed remains available"),
                    "{message}"
                );
            }
        }
    }
}

/// A finite failure's body is serialized before the edge sees it. One a client
/// may read is sent as it is; any other keeps its status, code and cause.
#[tokio::test]
async fn a_finite_failure_with_private_words_is_answered_without_them() {
    use super::segment::public_finite_failure;

    let bad_gateway = StatusCode::BAD_GATEWAY;
    assert!(public_finite_failure(
        bad_gateway,
        "producer_failed",
        "producer_failed",
        "the producer started at entry 3 and delivered nothing",
    )
    .is_none());

    for (reason, kept) in private_playback_failures() {
        let answer =
            public_finite_failure(bad_gateway, "producer_failed", "producer_failed", &reason)
                .expect("private words are not sent");
        let (status, body) = error_body(answer).await;
        assert_eq!((status, &body["code"]), (bad_gateway, &"producer_failed".into()));
        assert!(body.get("cause").is_none(), "{body}");
        assert_public_failure(body["message"].as_str().expect("a message"), kept);

        let answer = public_finite_failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "segment_pending",
            "transcode_capacity_pending",
            &reason,
        )
        .expect("private words are not sent");
        let (status, body) = error_body(answer).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["code"], "segment_pending");
        assert_eq!(body["cause"], "transcode_capacity_pending");
        let message = body["message"].as_str().expect("a message");
        assert_public_failure(message, kept);
        assert!(message.ends_with("; retry shortly"), "{message}");
    }
}

/// The detail object is data. A route that somehow carried a `code` field
/// must not be able to rename the error a client dispatches on.
#[tokio::test]
async fn typed_detail_cannot_shadow_the_code_a_client_dispatches_on() {
    let error = ApiError::typed_detail(
        StatusCode::GONE,
        "media_owner_lost",
        "message",
        serde_json::json!({ "code": "not_found", "message": "spoofed", "extra": 1 }),
    );
    let (status, body) = error_body(error).await;

    assert_eq!(status, StatusCode::GONE);
    assert_eq!(body["code"], "media_owner_lost");
    assert_eq!(body["message"], "message");
    assert_eq!(body["extra"], 1);
}

#[test]
fn delayed_resolved_replay_rechecks_the_current_lease_boundary() {
    let mut route = MediaSessionRoute {
        recovery_epoch: String::new(),
        incarnation_id: "00000000-0000-4000-8000-0000000000d1".to_owned(),
        session_id: "00000000-0000-4000-8000-0000000000d2".to_owned(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        playback_id: "replay-player".to_owned(),
        request_fingerprint: "d".repeat(64),
        owner_node_id: "node-d".to_owned(),
        owner_epoch: 1,
        lease_expires_at_ms: 2_001,
        state: "active".to_owned(),
        terminal_reason: None,
        publication_ready_at_ms: 0,
        recipe_json: "{}".to_owned(),
        response_json: "{}".to_owned(),
        produced_playable_through_ms: 0,
        fetched_through_ms: 0,
        media_origin_ms: 0,
        media_sequence: 0,
        discontinuity_sequence: 0,
        updated_at_ms: 1,
        drain_deadline_ms: None,
    };
    assert!(resolved_replay_is_live(&route, 1_000));
    route.publication_ready_at_ms = 1_001;
    assert!(
        !resolved_replay_is_live(&route, 1_000),
        "a durable predecessor-handoff fence blocks idempotent replay"
    );
    route.publication_ready_at_ms = 0;
    assert!(!resolved_replay_is_live(&route, 1_001));
    route.lease_expires_at_ms = 1_000;
    assert!(
        !resolved_replay_is_live(&route, 1_000),
        "a read that returns after exact expiry must never answer a replay"
    );
}

#[test]
fn activation_confirmation_rejects_a_takeover_epoch_with_reused_ids() {
    let incarnation_id = "00000000-0000-4000-8000-0000000000e1";
    let session_id = "00000000-0000-4000-8000-0000000000e2";
    let fingerprint = "e".repeat(64);
    let recipe_json = "{}".to_owned();
    let response_json = r#"{"session":"confirmed"}"#.to_owned();
    let activation = MediaSessionActivation {
        recovery_epoch: String::new(),
        expected_desired_revision: None,
        incarnation_id: incarnation_id.to_owned(),
        session_id: session_id.to_owned(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        playback_id: "activation-confirmation".to_owned(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: false,
        request_id: None,
        request_fingerprint: fingerprint.clone(),
        owner_node_id: "node-e".to_owned(),
        recipe_json: recipe_json.clone(),
        response_json: response_json.clone(),
        publication_ready_at_ms: 0,
        media_origin_ms: 0,
        now_ms: unix_ms(),
        lease_expires_at_ms: unix_ms() + 60_000,
    };
    let mut route = MediaSessionRoute {
        recovery_epoch: String::new(),
        incarnation_id: incarnation_id.to_owned(),
        session_id: session_id.to_owned(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        playback_id: "activation-confirmation".to_owned(),
        request_fingerprint: fingerprint,
        owner_node_id: "node-e".to_owned(),
        owner_epoch: 1,
        lease_expires_at_ms: unix_ms() + 60_000,
        state: "active".to_owned(),
        terminal_reason: None,
        publication_ready_at_ms: 0,
        recipe_json,
        response_json,
        produced_playable_through_ms: 0,
        fetched_through_ms: 0,
        media_origin_ms: 0,
        media_sequence: 0,
        discontinuity_sequence: 0,
        updated_at_ms: unix_ms(),
        drain_deadline_ms: None,
    };
    assert!(route_matches_activation(&route, &activation));
    route.owner_epoch = 2;
    assert!(
        !route_matches_activation(&route, &activation),
        "a delayed epoch-one confirmation cannot adopt a same-id takeover"
    );
}

#[test]
fn adopted_route_matches_its_attempt_ordinal_epoch_not_the_legacy_one() {
    use plurx_core::store::adaptive_resource_attempts::{AttemptKey, RequestKey};
    let key = AttemptKey {
        request: RequestKey {
            request_id: "adaptive-retry".to_owned(),
            request_incarnation_id: uuid::Uuid::new_v4(),
        },
        attempt_id: uuid::Uuid::new_v4(),
        route_incarnation_id: uuid::Uuid::new_v4(),
        session_id: uuid::Uuid::new_v4(),
        worker_node_id: "node-e".to_owned(),
        owner_epoch: 2,
        ordinal: 2,
    };
    let fingerprint = "e".repeat(64);
    let response_json = r#"{"session":"adopted"}"#.to_owned();
    let activation = MediaSessionActivation {
        recovery_epoch: String::new(),
        expected_desired_revision: None,
        incarnation_id: key.route_incarnation_id.to_string(),
        session_id: key.session_id.to_string(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        playback_id: "adaptive-adoption".to_owned(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: true,
        request_id: Some("adaptive-retry".to_owned()),
        request_fingerprint: fingerprint.clone(),
        owner_node_id: "node-e".to_owned(),
        recipe_json: "{}".to_owned(),
        response_json: response_json.clone(),
        publication_ready_at_ms: MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms: unix_ms(),
        lease_expires_at_ms: unix_ms() + 60_000,
    };
    let mut route = MediaSessionRoute {
        recovery_epoch: String::new(),
        incarnation_id: activation.incarnation_id.clone(),
        session_id: activation.session_id.clone(),
        principal: activation.principal.clone(),
        playback_id: activation.playback_id.clone(),
        request_fingerprint: fingerprint,
        owner_node_id: "node-e".to_owned(),
        owner_epoch: 2,
        lease_expires_at_ms: unix_ms() + 60_000,
        state: "active".to_owned(),
        terminal_reason: None,
        publication_ready_at_ms: 0,
        recipe_json: "{}".to_owned(),
        response_json,
        produced_playable_through_ms: 0,
        fetched_through_ms: 0,
        media_origin_ms: 0,
        media_sequence: 0,
        discontinuity_sequence: 0,
        updated_at_ms: unix_ms(),
        drain_deadline_ms: None,
    };
    assert!(
        route_matches_adoption(&route, &activation, &key),
        "a retried candidate is adopted at its ordinal epoch"
    );
    assert!(
        !route_matches_activation(&route, &activation),
        "the legacy predicate still mints only epoch 1"
    );
    for wrong in [1, 3] {
        route.owner_epoch = wrong;
        assert!(
            !route_matches_adoption(&route, &activation, &key),
            "epoch {wrong} is not this attempt's route"
        );
    }
    route.owner_epoch = 2;
    let mut other = key.clone();
    other.worker_node_id = "node-f".to_owned();
    assert!(
        !route_matches_adoption(&route, &activation, &other),
        "another worker's key cannot adopt this route"
    );
    route.state = "ended".to_owned();
    assert!(!route_matches_adoption(&route, &activation, &key));
}

#[test]
fn idempotent_publication_replay_accepts_the_current_takeover_epoch() {
    let now_ms = unix_ms();
    let observed = MediaSessionRoute {
        recovery_epoch: String::new(),
        incarnation_id: "00000000-0000-4000-8000-0000000000e3".to_owned(),
        session_id: "00000000-0000-4000-8000-0000000000e4".to_owned(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        playback_id: "publication-replay".to_owned(),
        request_fingerprint: "f".repeat(64),
        owner_node_id: "departed-owner".to_owned(),
        owner_epoch: 1,
        lease_expires_at_ms: now_ms + 30_000,
        state: "active".to_owned(),
        terminal_reason: None,
        publication_ready_at_ms: 0,
        recipe_json: r#"{"recipe":1}"#.to_owned(),
        response_json: r#"{"session":"ready"}"#.to_owned(),
        produced_playable_through_ms: 0,
        fetched_through_ms: 0,
        media_origin_ms: 0,
        media_sequence: 0,
        discontinuity_sequence: 0,
        updated_at_ms: now_ms,
        drain_deadline_ms: None,
    };
    let mut published = observed.clone();
    published.owner_node_id = "surviving-owner".to_owned();
    published.owner_epoch = 2;
    published.lease_expires_at_ms = now_ms + 60_000;
    published.discontinuity_sequence = 1;
    published.updated_at_ms = now_ms + 1;
    assert!(
        replay_publication_matches(&published, &observed),
        "takeover may advance only mutable ownership/progress coordinates"
    );
    published.response_json = r#"{"session":"different"}"#.to_owned();
    assert!(
        !replay_publication_matches(&published, &observed),
        "replay still requires the exact persisted response identity"
    );
}

#[tokio::test]
async fn delayed_start_abort_cannot_reap_takeover_or_unmapped_vod() {
    let dir = crate::test_tempdir().expect("state dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let incarnation_id = uuid::Uuid::new_v4().to_string();
    let fixture =
        HlsDeliveryFixture::publish_takeover(dir.path(), &session_id, &incarnation_id, 2).await;

    abort_started_session(
        &fixture.state,
        &fixture.state.node_id,
        &incarnation_id,
        &session_id,
    )
    .await;
    assert!(
        fixture.worker_is_registered(&session_id).await,
        "the epoch-one call-site composition must leave a same-id epoch-two worker alive"
    );
    assert!(
        fixture
            .state
            .transcode
            .stop_session_for_owner(&incarnation_id, &session_id, 2, "test cleanup",)
            .await
    );

    let vod_session = uuid::Uuid::new_v4().to_string();
    let unmapped_incarnation = uuid::Uuid::new_v4().to_string();
    let _vod_owner = install_vod_http_session(&fixture, dir.path(), &vod_session).await;
    assert!(
        fixture
            .state
            .transcode
            .vod_owns_or_preparing(&vod_session)
            .await
    );
    assert!(
        !fixture
            .state
            .transcode
            .stop_vod_session_for_request(
                &unmapped_incarnation,
                &vod_session,
                "delayed start abort",
            )
            .await,
        "a real VOD capability without the exact request mapping cannot be reaped"
    );
    assert!(
        fixture
            .state
            .transcode
            .vod_owns_or_preparing(&vod_session)
            .await,
        "the rejected VOD cleanup leaves the capability intact"
    );
    fixture
        .state
        .transcode
        .begin_session_terminal(
            &vod_session,
            crate::vodserve::Terminal::Replaced,
            "test cleanup",
        )
        .await;
}

/// A split child logs under its parent's target. `playlist_error` moved to
/// `http/hls/playlist.rs`, a `#[path]` child whose default target is
/// `plurxd::http::hls::playlist`; the console, journald and the log view
/// label the line with the target, and a move does not change a log line.
#[test]
fn a_line_logged_by_an_hls_child_keeps_the_hls_target() {
    use tracing_subscriber::prelude::*;
    let logs = std::sync::Arc::new(crate::logbuf::LogBuffer::new(8));
    let guard = crate::test_tracing_default(
        tracing_subscriber::registry()
            .with(crate::logbuf::BufferLayer(std::sync::Arc::clone(&logs))),
    );
    let _ = playlist_error("sess-target", PlaylistError::SessionGone);
    drop(guard);
    let refused = logs
        .tail("trace", 8)
        .into_iter()
        .find(|entry| entry.message.contains("HLS playlist request refused"))
        .expect("the refusal is logged");
    assert_eq!(refused.target, "plurxd::http::hls");
}

#[tokio::test]
async fn continuous_family_quality_does_not_stage_a_legacy_successor() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("continuous-single-owner");
    let (fixture, _, mut route) = staging_fixture_for_playback(dir.path(), &playback_id).await;
    fixture.set_delivered_bps_for_test(10_000_000);
    let mut recipe: RemoteStartRequest =
        serde_json::from_str(&route.recipe_json).expect("fixture recipe");
    let video = [(720, 1280, "a", "1"), (1080, 1920, "b", "2")].map(
        |(height, width, digest, candidate)| {
            serde_json::json!({"candidate_id":candidate.repeat(32),"rendition_id":digest.repeat(64),
                "init_id":"c".repeat(64),"width":width,"height":height,"codec":"avc1.640032",
                "timescale":24,"frame_ticks":1,"segment_ticks":48,"peak_bps":1000000,
                "playlist":format!("video/{}/index.m3u8",digest.repeat(64))})
        },
    );
    recipe.request.continuous_media = Some(Box::new(
        serde_json::from_value(serde_json::json!({
            "version":1,"controlled":true,"family_generation":route.incarnation_id,
            "role":"video","family_descriptor":{"version":1,"family_id":"d".repeat(64),
                "mode":"controlled","master":"master.m3u8","video":video,"audio":null}
        }))
        .expect("continuous fixture media"),
    ));
    route.recipe_json = serde_json::to_string(&recipe).expect("fixture recipe serialization");
    let mut request = preparing_control_request(&route);
    request.selection.audio_track = recipe.request.audio_index;
    request.selection.audio_offset_ms = recipe.request.audio_offset_ms;
    let opening = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(preparation_state(&opening), "none");
    pace_control_exchanges().await;
    request.sequence = 2;
    request.capabilities = None;
    request.selection.quality = crate::playback_control::QualitySelection::Manual { height: 1080 };
    let selected = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(
        preparation_state(&selected),
        "none",
        "the rendition transaction owns this switch"
    );
    assert!(pending_candidate_for_playback(&playback_id).is_none());
    assert!(fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &playback_id)
        .await
        .expect("prepared ledger")
        .is_none());
    assert!(super::continuous_family_owns_quality(
        &recipe,
        &request.selection
    ));
    request.selection.quality = crate::playback_control::QualitySelection::Manual { height: 2160 };
    assert!(!super::continuous_family_owns_quality(
        &recipe,
        &request.selection
    ));
    request.selection.quality = crate::playback_control::QualitySelection::Manual { height: 720 };
    request.selection.audio_offset_ms += 100;
    assert!(!super::continuous_family_owns_quality(
        &recipe,
        &request.selection
    ));
}

/// A v2 controlled family publishes its primary alone (revision 1). Its
/// bootstrap companion is not yet a family row, but the VOD owner directs
/// it from the accepted selection: `/control` must not also dispatch a
/// legacy prepared successor, which would be a second VOD session.
#[tokio::test]
async fn pending_v2_companion_quality_does_not_stage_a_legacy_successor() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback_id = unique_playback_id("continuous-pending-companion");
    let (fixture, _, mut route) = staging_fixture_for_playback(dir.path(), &playback_id).await;
    fixture.set_delivered_bps_for_test(10_000_000);
    let mut recipe: RemoteStartRequest =
        serde_json::from_str(&route.recipe_json).expect("fixture recipe");
    let mut companion =
        crate::transcode::continuous_test_candidate_context(
            plurx_core::playback::candidate::CandidateId([0; 16]),
            [10; 32],
            720,
        )
        .selected_candidate;
    companion.id =
        plurx_core::playback::candidate::CandidateId::for_recipe_digest(companion.recipe_digest);
    let companion_id = companion.id;
    let primary = serde_json::json!({"candidate_id":"2".repeat(32),"rendition_id":"b".repeat(64),
        "init_id":"c".repeat(64),"width":1920,"height":1080,"codec":"avc1.640032",
        "timescale":24,"frame_ticks":1,"segment_ticks":48,"peak_bps":1000000,
        "playlist":format!("video/{}/index.m3u8","b".repeat(64))});
    let mut media: crate::transcode::ContinuousMediaRequest =
        serde_json::from_value(serde_json::json!({
            "version":2,"controlled":true,"family_generation":route.incarnation_id,
            "role":"video","family_descriptor":{"version":2,"family_revision":1,
                "family_id":"d".repeat(64),"mode":"controlled","master":"master.m3u8",
                "video":[primary],"audio":null}
        }))
        .expect("continuous fixture media");
    media.autonomous_companion = Some(companion_id);
    media.companion_catalog = Some(Box::new(companion));
    recipe.request.continuous_media = Some(Box::new(media));
    route.recipe_json = serde_json::to_string(&recipe).expect("fixture recipe serialization");
    let mut request = preparing_control_request(&route);
    request.selection.audio_track = recipe.request.audio_index;
    request.selection.audio_offset_ms = recipe.request.audio_offset_ms;
    let opening = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(preparation_state(&opening), "none");
    pace_control_exchanges().await;
    request.sequence = 2;
    request.capabilities = None;
    request.selection.quality = crate::playback_control::QualitySelection::Manual { height: 720 };
    assert!(
        super::continuous_family_owns_quality(&recipe, &request.selection),
        "the bootstrap companion is owned before its family row exists"
    );
    let selected = accepted_exchange(&fixture, &route, &request).await;
    assert_eq!(
        preparation_state(&selected),
        "none",
        "the VOD owner's pending companion owns this switch"
    );
    assert!(pending_candidate_for_playback(&playback_id).is_none());
    assert!(fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &playback_id)
        .await
        .expect("prepared ledger")
        .is_none());
    let by_candidate = crate::playback_control::QualitySelection::Auto {
        height: None,
        candidate_id: Some(companion_id),
    };
    let mut selection = request.selection.clone();
    selection.quality = by_candidate;
    assert!(super::continuous_family_owns_quality(&recipe, &selection));
    selection.quality = crate::playback_control::QualitySelection::Manual { height: 480 };
    assert!(
        !super::continuous_family_owns_quality(&recipe, &selection),
        "a height outside the family remains legacy control's"
    );
    selection.quality = crate::playback_control::QualitySelection::Manual { height: 720 };
    let mut legacy = recipe.clone();
    let media = legacy.request.continuous_media.as_mut().expect("media");
    media.autonomous_companion = None;
    media.companion_catalog = None;
    assert!(
        !super::continuous_family_owns_quality(&legacy, &selection),
        "without a bound companion the family owns only its published rows"
    );
}

/// A planned successor of a split copy keeps the negotiated soundtrack
/// alternates, so a language change never re-plans into a muxed recipe that
/// would cross the audio axis and stage a replacement session.
#[test]
fn a_split_copy_successor_keeps_its_soundtrack_alternates() {
    let mut source = staged_source_file();
    source.audio_streams = (0..2)
        .map(|index| plurx_core::domain::AudioStream {
            index,
            codec: "aac".into(),
            channels: Some(2),
            sample_rate: Some(48_000),
            ..Default::default()
        })
        .collect();
    let copy = crate::transcode::SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    let mut predecessor = staged_candidate_request();
    predecessor.kind = copy;
    predecessor.audio_index = Some(0);
    predecessor.split_audio = true;
    let mut candidate = predecessor.clone();
    candidate.split_audio = false; // a re-planned successor has no negotiation of its own
    candidate.audio_index = Some(1);
    let _ = preserve_prepared_audio(&predecessor, &mut candidate, &source);
    assert!(candidate.split_audio);
    candidate.kind = crate::transcode::SessionKind::Transcode { height: 720 };
    let _ = preserve_prepared_audio(&predecessor, &mut candidate, &source);
    assert!(candidate.split_audio);
    assert_eq!(candidate.vod_copy_layout, Some(crate::transcode::VodCopyLayout::PendingEncodedV1));

    predecessor.split_audio = false;
    preserve_prepared_audio(&predecessor, &mut candidate, &source).expect("preserved explicit muxed choice");
    assert!(!candidate.split_audio);
    assert!(candidate.vod_copy_layout.is_none());
}

/// A FLAC bed planned for a player before players declared their lossless
/// receipts is not inherited by a prepared successor: the claim re-resolves
/// under today's rules, and an undeclared player's lossy audio cannot splice
/// onto the FLAC incumbent, so the successor reopens instead.
#[test]
fn a_prepared_successor_does_not_inherit_an_undeclared_lossless_encode() {
    use plurx_core::playback::audio::{
        AudioAction, AudioClaim, AudioDelivery, AudioSink, AudioSinkEvidence,
    };
    let mut source = staged_source_file();
    source.audio_streams = vec![plurx_core::domain::AudioStream {
        index: 0,
        codec: "truehd".into(),
        channels: Some(8),
        channel_layout: Some("7.1".into()),
        sample_rate: Some(48_000),
        ..Default::default()
    }];
    let sink = |codec: &str| AudioSink {
        limits: None,
        evidence: Some(AudioSinkEvidence {
            decode: true,
            ..AudioSinkEvidence::default()
        }),
        codec: codec.into(),
        max_channels: 8,
        passthrough: false,
        sample_rates_hz: vec![48_000],
    };
    let mut predecessor = staged_candidate_request();
    predecessor.kind = crate::transcode::SessionKind::Copy {
        aac: true,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    predecessor.presentation = crate::transcode::Presentation::Vod;
    predecessor.audio_index = Some(0);
    predecessor.audio_claim = Some(AudioClaim {
        hls_truehd_sample_entry: None,
        muxed_copy: None,
        decoders: vec!["aac".into(), "eac3".into(), "flac".into()],
        sinks: vec![sink("aac"), sink("eac3"), sink("flac")],
    });
    predecessor.audio_delivery = Some(AudioDelivery {
        source_index: None,
        action: AudioAction::Encode {
            codec: "flac".into(),
            channels: 8,
            layout: Some("7.1".into()),
            bitrate_kbps: 9_216,
            sample_rate: 48_000,
        },
        downmix: None,
        reason: "planned before players declared lossless receipts".into(),
    });
    let mut candidate = predecessor.clone();
    assert!(
        preserve_prepared_audio(&predecessor, &mut candidate, &source).is_err(),
        "an undeclared player must reopen rather than keep FLAC"
    );
    assert_ne!(
        candidate.audio_delivery.as_ref().and_then(|audio| audio.codec()),
        Some("flac")
    );
}
