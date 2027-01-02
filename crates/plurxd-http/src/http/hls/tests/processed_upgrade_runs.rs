// Review 3 S9: the processed upgrade's own decisions around its trial,
// driven through `run_upgrade_with` on a real route and a live local worker
// (`staging_fixture_for_playback`), with the trial supplied by the test so no
// renderer is needed.

use crate::http::hls::processed_upgrade::RemoteUpgradeOwner;

#[tokio::test]
async fn remote_owned_original_arms_on_publication_and_waits_for_its_rendering_exchange() {
    use super::processed_upgrade::{
        is_waiting, register_confirmed_remote, take_on_first_frame, take_on_rendering,
        RemoteUpgrade, RemoteUpgradeStart,
    };
    use plurx_core::{
        domain::CredentialGeneration,
        store::{PlaybackPlanningSnapshot, ViewSource},
        transcode::OutputGrade,
    };

    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("remote-original-upgrade");
    let session = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session).await;
    let (fixture, session, mut route) =
        staging_route_with_recovery_on(fixture, session, &playback, None, true).await;
    let user_id = route.principal.local_user_id().expect("local viewer");
    let mut user = fixture
        .store
        .get_user(user_id)
        .await
        .expect("read the staging user")
        .expect("staging user exists");
    let mut file = fixture
        .store
        .get_file(fixture.file_id())
        .await
        .expect("read the staging source")
        .expect("staging source exists");
    file.height = Some(2160);
    let plan = super::start_plan::StartPlan::new(
        PlaybackPlanningSnapshot {
            file: file.clone(),
            probe_json: None,
            settings: Default::default(),
            capacity: plurx_core::store::PlanningCapacity::unverified(&Default::default()),
            generation: 1,
            item_title: None,
        },
        ViewSource::Authority,
    );
    let mut start: RemoteStartRequest =
        serde_json::from_str(&route.recipe_json).expect("decode the ordinary route recipe");
    let caps = caps_v2(r#"{"v":2,"video":[{"codec":"hevc","dv_profiles":[8],"present":["pq"]}],"transports":["hls"],"dv_transport":"hls"}"#);
    start.request.accepted_processed_ask = Some(Box::new(crate::transcode::ProcessedUpgradeAsk::accepted(
        caps.clone(),
        2160,
        OutputGrade::Sdr,
        true,
        crate::media_pool::QualityCatalogRequest {
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            caps,
            audio_index: None,
            audio_offset_ms: 0,
            audio_claim: None,
            audio_delivery: None,
            subtitle_burn: None,
            presentation: start.request.presentation,
            copy_contract: Some((false, true, true)),
        },
    )));
    let generation = CredentialGeneration::derive(user.id, user.created_at, &user.password_hash);
    let network = crate::telemetry::NetworkIdentity {
        client_class: "android".to_owned(),
        network_fingerprint: "192.0.2.0/24".to_owned(),
        credential_generation: Some(generation.clone()),
        user_id: Some(user_id),
    };
    let upgrade = RemoteUpgrade::from_ingress(&start.request, false, false, Some(&network), None, None)
        .expect("ingress keeps the accepted Original upgrade");
    let wire = serde_json::to_string(&RemoteUpgradeStart { start: &start, upgrade })
        .expect("encode the signed START body");
    assert!(!wire.contains(generation.as_str()), "worker derives the actual credential key");
    assert!(!route.recipe_json.contains(&network.network_fingerprint));
    let decoded: RemoteUpgradeStart =
        serde_json::from_str(&wire).expect("decode the signed START body");
    assert!(decoded.start.request.processed_upgrade_ask().is_none(), "legacy START omits the ask");
    let mut pending = Some(decoded.upgrade.clone().for_owner(&decoded.start, &plan, &user, &session)
        .expect("owner restores the bound ask before confirming the route"));
    user.password_hash.push_str("-replaced");
    assert!(decoded.upgrade.for_owner(&decoded.start, &plan, &user, &session).is_none());
    let owner = fixture.state.node_id.clone();
    route.publication_ready_at_ms = plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED;
    register_confirmed_remote(&mut pending, &route, &owner);
    assert!(pending.is_some() && !is_waiting(&session));
    route.publication_ready_at_ms = 0;
    register_confirmed_remote(&mut pending, &route, "another-owner");
    assert!(pending.is_some() && !is_waiting(&session));
    register_confirmed_remote(&mut pending, &route, &owner);
    assert!(pending.is_none() && is_waiting(&session));
    assert!(take_on_first_frame(user_id, &session).is_none(), "an ingress TTFF is not owner presentation");
    assert!(take_on_rendering(user_id, &session, "stale").is_none());
    let (intent, run) = take_on_rendering(user_id, &session, &route.incarnation_id)
        .expect("exact owner rendering takes the Original upgrade");
    assert_eq!(intent.request.processed_ask_target_height(), Some(2160));
    assert_eq!(intent.network.as_ref(), Some(&network));
    register_confirmed_remote(&mut pending, &route, &owner);
    assert!(take_on_rendering(user_id, &session, &route.incarnation_id).is_none());
    drop(run);
}

#[tokio::test]
async fn original_processed_upgrade_reads_bound_recovery_without_an_incumbent_candidate() {
    use super::candidate_recovery::{
        incumbent, processed_candidate_recovery_evidence, ProcessedRecoveryEvidence,
    };
    use plurx_core::{
        playback::candidate::{CandidateId, CandidateRoute, QualityCandidate},
        store::{CandidateRecoveryCause, CandidateRecoveryObservation},
        transcode::OutputGrade,
    };

    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("original-processed-recovery");
    let session = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session).await;
    let (fixture, session, route) =
        staging_route_with_recovery_on(fixture, session, &playback, None, true).await;
    let user_id = route.principal.local_user_id().expect("local viewer");
    let user = fixture
        .store
        .get_user(user_id)
        .await
        .expect("user query")
        .expect("user");
    let file = fixture
        .store
        .get_file(fixture.file_id())
        .await
        .expect("file query")
        .expect("file");
    let socket = "192.0.2.8:12345".parse().expect("peer");
    let mut network =
        crate::http::network::identity(&HeaderMap::new(), Some(socket)).expect("network");
    network.user_id = Some(user_id);
    network.client_class = "android".to_owned();
    network.credential_generation = Some(plurx_core::domain::CredentialGeneration::derive(
        user_id,
        user.created_at,
        &user.password_hash,
    ));
    let recipe_digest = [0x8a; 32];
    let processed = QualityCandidate {
        id: CandidateId::for_recipe_digest(recipe_digest),
        recipe_digest,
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
    let deadline = || tokio::time::Instant::now() + std::time::Duration::from_secs(4);
    let evidence = || {
        processed_candidate_recovery_evidence(
            &fixture.state,
            Some(&network),
            &file,
            &playback,
            &processed,
            Some(&route),
            deadline(),
        )
    };

    assert!(matches!(
        evidence().await,
        ProcessedRecoveryEvidence::Admissible
    ));
    assert!(
        incumbent(
            &fixture.state,
            &network,
            &file,
            &playback,
            Some(&session),
            deadline()
        )
        .await
        .is_none(),
        "candidate-based callers still require a selected candidate"
    );

    let scope = super::link_receipts::SourceLinkIdentity::capture(&network, &file)
        .await
        .expect("source fence")
        .recovery_scope(&playback, &route.recovery_epoch);
    let memory = fixture
        .store
        .observe_candidate_recovery(
            &CandidateRecoveryObservation {
                scope,
                route: route.clone(),
                recipe_digest,
                event_id: "processed-recipe-rejected".to_owned(),
                cause: CandidateRecoveryCause::Decode,
                quality_step: false,
            },
            unix_ms(),
        )
        .await
        .expect("write recovery observation")
        .expect("recovery observation stored");
    assert!(memory.rejected_recipes.contains(&recipe_digest));
    assert!(matches!(
        evidence().await,
        ProcessedRecoveryEvidence::Rejected
    ));
}

/// A taken upgrade for the fixture's session, as a first frame would take it,
/// after one accepted control exchange reporting the viewer at `position_ms`.
async fn upgrade_after_playing_to(
    fixture: &HlsDeliveryFixture,
    session_id: &str,
    route: &MediaSessionRoute,
    position_ms: i64,
) -> (
    Box<super::processed_upgrade::UpgradeIntent>,
    super::processed_upgrade::UpgradeRun,
    crate::playback_control::ControlRequestV1,
) {
    let mut request = control_request(route.incarnation_id.clone());
    request.position_ms = position_ms;
    request.buffered_from_ms = Some(position_ms.saturating_sub(2_000));
    request.buffered_through_ms = position_ms.saturating_add(20_000);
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
    assert_eq!(status, StatusCode::OK, "the viewer's exchange: {body}");
    let recipe: RemoteStartRequest =
        serde_json::from_str(&route.recipe_json).expect("the route's recipe");
    let user_id = route.principal.local_user_id().expect("a local viewer");
    super::processed_upgrade::register(super::processed_upgrade::UpgradeIntent {
        user_id,
        playback_id: route.playback_id.clone(),
        session_id: session_id.to_owned(),
        incarnation_id: route.incarnation_id.clone(),
        request: recipe.request,
        hdr10_intent: false,
        auto_policy: false,
        network: None,
        network_prior: None,
        incumbent_receipt: None,
    });
    let (intent, run) = super::processed_upgrade::take_on_first_frame(user_id, session_id)
        .expect("the session's first frame takes its upgrade");
    (intent, run, request)
}

/// B1: the create started the film at 0 s and the viewer is ten minutes in.
/// The trial verifies its window at the viewer, never at the create's start
/// (the old code handed it the create's request unchanged, so a successor
/// began fifteen to thirty seconds behind a viewer of a fresh start and the
/// client's alignment refused it), and the successor is staged at that
/// window, never behind the viewer.
#[tokio::test]
async fn the_upgrade_positions_its_trial_and_stage_at_the_viewer_not_the_start() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("upgrade-position");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, _) = upgrade_after_playing_to(&fixture, &session_id, &route, 600_000).await;
    assert_eq!(intent.request.start_seconds, 0.0, "the create started at 0 s");
    let asked = std::sync::Mutex::new(None);
    let outcome = super::processed_upgrade::run_upgrade_with(
        &fixture.state,
        &intent,
        &run,
        |request, _recovery| {
            *asked.lock().expect("asked") = Some(request.start_seconds);
            std::future::ready(Err("test trial".to_owned()))
        },
    )
    .await;
    assert_eq!(outcome, "declined");
    let asked = asked
        .lock()
        .expect("asked")
        .expect("the trial was reached");
    assert!(
        (600.0..=640.0).contains(&asked),
        "the trial's window starts at the viewer (600 s) plus at most its budget, not at \
         the create's start: {asked} s"
    );

}

/// 2026-12-23: an iPhone's first-frame report started its upgrade 6 s before
/// its first control exchange named the client. The trial began 8 s ahead
/// instead of 12 s, so the viewer passed the successor's start before its
/// private runway was rendered and the ordinary picture stayed.
#[tokio::test]
async fn an_upgrade_started_before_the_first_exchange_leaves_the_runway_lead() {
    use plurx_core::scan::dv_title::{TitleConstant, TitleElKind};
    let asked = trial_start_after_late_runways(TitleConstant::Consistent(TitleElKind::Fel), 0).await;
    assert!(
        (12.0..20.0).contains(&asked),
        "the trial's 8 s budget and the 4 s runway lead: {asked} s"
    );
}

/// 2027-01-01: a server rendering near playback speed missed its switch. The
/// next trial must begin further ahead even where no title scan ever recorded
/// the enhancement layer: the late runway itself proved there is one.
#[tokio::test]
async fn a_trial_after_a_late_runway_starts_further_ahead_without_a_title_scan() {
    use plurx_core::scan::dv_title::TitleConstant;
    let asked = trial_start_after_late_runways(TitleConstant::Unknown, 1).await;
    assert!(
        (20.0..28.0).contains(&asked),
        "one more trial budget than the first attempt's 12 s: {asked} s"
    );
}

/// Where, in seconds ahead of a viewer at the film's start, a trial begins
/// once `late` earlier ones had their runway rendered too late.
async fn trial_start_after_late_runways(
    el_kind: plurx_core::scan::dv_title::TitleConstant<plurx_core::scan::dv_title::TitleElKind>,
    late: u8,
) -> f64 {
    use super::preparation::{PreparationStageOutcome, PreparationStageRefusal};
    use plurx_core::scan::dv_title::{DvTitleStats, TitleConstant};
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("upgrade-unnamed-client");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    super::hooks::prime_prepared_successors(&fixture.state, true);
    let file = fixture
        .store
        .get_file(fixture.file_id())
        .await
        .expect("source read")
        .expect("the fixture's source");
    let stats = DvTitleStats {
        schema: plurx_core::scan::dv_title::SCHEMA,
        complete: true,
        decoded_frames: 1,
        valid_l1_frames: 1,
        missing_l1_frames: 0,
        invalid_l1_frames: 0,
        max_l1_pq: Some(2_000),
        mastering_luminance: TitleConstant::Unknown,
        mastering_primaries: TitleConstant::Unknown,
        el_kind,
    };
    let mut probe = plurx_core::domain::ProbeResult {
        duration_ms: file.duration_ms,
        container: file.container.clone(),
        video_codec: file.video_codec.clone(),
        width: file.width,
        height: file.height,
        audio_streams: file.audio_streams.clone(),
        raw_json: Some(
            serde_json::json!({ (plurx_core::scan::dv_title::PROBE_FIELD): stats }).to_string(),
        ),
        ..Default::default()
    };
    probe.dolby_vision.profile = Some(7);
    // A new row: saving over an existing one drops its recorded title scan.
    let measured = fixture
        .store
        .upsert_file(
            file.item_id,
            "/media/measured-fel.mkv",
            file.size,
            file.mtime,
            &probe,
        )
        .await
        .expect("a title measured as full enhancement layer");
    let recipe: RemoteStartRequest =
        serde_json::from_str(&route.recipe_json).expect("the route's recipe");
    let mut request = recipe.request;
    request.file_id = measured;
    let user_id = route.principal.local_user_id().expect("a local viewer");
    super::processed_upgrade::register(super::processed_upgrade::UpgradeIntent {
        user_id,
        playback_id: route.playback_id.clone(),
        session_id: session_id.clone(),
        incarnation_id: route.incarnation_id.clone(),
        request,
        hdr10_intent: false,
        auto_policy: false,
        network: None,
        network_prior: None,
        incumbent_receipt: None,
    });
    for _ in 0..late {
        let (intent, run) = super::processed_upgrade::take_on_first_frame(user_id, &session_id)
            .expect("the upgrade runs");
        let outcome = run.finish_staging(PreparationStageOutcome::Refused(
            PreparationStageRefusal::FelRunwayLate,
        ));
        super::processed_upgrade::finish_upgrade_run(intent, run, outcome);
    }
    let (intent, run) = super::processed_upgrade::take_on_first_frame(user_id, &session_id)
        .expect("the first frame takes the upgrade");
    let asked = std::sync::Mutex::new(None);
    let outcome = super::processed_upgrade::run_upgrade_with(
        &fixture.state,
        &intent,
        &run,
        |request, _recovery| {
            *asked.lock().expect("asked") = Some(request.start_seconds);
            std::future::ready(Err("test trial".to_owned()))
        },
    )
    .await;
    assert_eq!(outcome, "declined");
    let asked = asked.lock().expect("asked").expect("the trial was reached");
    asked
}

/// The exchange that names the client also decides whether its runway may be
/// rendered now. Staging's budget is fixed, so a paused
/// viewer, a far one and a client that never waits keep the ordinary wait.
#[tokio::test]
async fn a_client_named_after_the_trial_starts_its_runway_only_while_playing_toward_it() {
    use crate::playback_control::{ClientPlatform, PlaybackDemand, RenderState};
    let playing = (PlaybackDemand::Active, RenderState::Rendering);
    let paused = (PlaybackDemand::Hold, RenderState::Rendering);
    for (case, platform, (demand, render_state), floor_ms, starts) in [
        ("apple", ClientPlatform::Apple, playing, 40_000, true),
        ("android", ClientPlatform::Android, playing, 40_000, true),
        ("web", ClientPlatform::Web, playing, 40_000, true),
        ("linux", ClientPlatform::Linux, playing, 40_000, false),
        ("paused", ClientPlatform::Apple, paused, 40_000, false),
        ("far", ClientPlatform::Apple, playing, 90_000, false),
    ] {
        let dir = crate::test_tempdir().expect("state dir");
        let playback = unique_playback_id("upgrade-named-late");
        let (fixture, session_id, route) =
            staging_fixture_for_playback(dir.path(), &playback).await;
        super::hooks::prime_prepared_successors(&fixture.state, true);
        let mut request = control_request(route.incarnation_id.clone());
        request.position_ms = 30_000;
        request.buffered_from_ms = Some(28_000);
        request.buffered_through_ms = 50_000;
        request.demand = demand;
        request.render_state = render_state;
        request
            .capabilities
            .as_mut()
            .expect("the exchange's capabilities")
            .platform = platform;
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
        assert_eq!(status, StatusCode::OK, "{case}: {body}");
        let recipe: RemoteStartRequest =
            serde_json::from_str(&route.recipe_json).expect("the route's recipe");
        let intent = super::processed_upgrade::UpgradeIntent {
            user_id: route.principal.local_user_id().expect("a local viewer"),
            playback_id: route.playback_id.clone(),
            session_id,
            incarnation_id: route.incarnation_id.clone(),
            request: recipe.request,
            hdr10_intent: false,
            auto_policy: false,
            network: None,
            network_prior: None,
            incumbent_receipt: None,
        };
        let limit = std::time::Duration::from_secs(if starts { 20 } else { 1 });
        let started = tokio::time::timeout(
            limit,
            super::processed_upgrade::await_named_runway_client(
                &fixture.state,
                &intent,
                &route,
                floor_ms,
                12_000,
            ),
        )
        .await
        .ok();
        assert_eq!(started, starts.then_some(floor_ms), "{case}");
    }
}

#[tokio::test]
async fn a_trial_without_an_eligible_stream_reports_its_decline() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("upgrade-no-stream");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, _) = upgrade_after_playing_to(&fixture, &session_id, &route, 30_000).await;
    let outcome = super::processed_upgrade::run_upgrade_with(
        &fixture.state,
        &intent,
        &run,
        |_request, _recovery| std::future::ready(Ok(None)),
    )
    .await;
    assert_eq!(outcome, "not_applicable");
    super::processed_upgrade::finish_upgrade_run(intent, run, outcome);
    let status = super::processed_upgrade::enhancement_status(&session_id, &route.incarnation_id)
        .expect("the actual session receives the terminal stage");
    assert_eq!(status.stage, "declined");
    assert!(status.reason.is_some());
    super::processed_upgrade::cancel_for_session(&session_id);
}

/// A worker whose one reconstruction slot is busy with another playback has
/// not judged this session. The upgrade waits for a later rendering exchange,
/// the way a held preparation slot does, instead of being skipped for good.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_busy_reconstruction_slot_leaves_the_upgrade_waiting() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("upgrade-slot-busy");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, _) = upgrade_after_playing_to(&fixture, &session_id, &route, 30_000).await;
    let outcome = super::processed_upgrade::run_upgrade_with(
        &fixture.state,
        &intent,
        &run,
        |_request, _recovery| {
            std::future::ready(Err(
                crate::transcode::TranscodeManager::reconstruction_slot_busy_for_test(),
            ))
        },
    )
    .await;
    assert_eq!(outcome, "slot_held");
    let completed = super::processed_upgrade::finish_upgrade_run(intent, run, outcome);
    assert_eq!(completed, "displaced");
    assert!(super::processed_upgrade::is_waiting(&session_id));
    assert!(
        super::processed_upgrade::processing_skip(&session_id, &route.incarnation_id).is_none()
    );
}

/// 2026-12-05: Knives Out qualified on Apple TV, then its trial's planning
/// read missed the 2 s create-stage deadline while the cluster's replicated
/// reads were fencing, and the play kept the ordinary stream for good with
/// "catalog_input_unavailable: planning revalidation deadline". A store that
/// did not answer has not judged the session: the upgrade waits for a later
/// rendering exchange, as it does for a held slot.
#[tokio::test]
async fn a_planning_store_that_did_not_answer_leaves_the_upgrade_waiting() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("upgrade-store-unavailable");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, _) = upgrade_after_playing_to(&fixture, &session_id, &route, 30_000).await;
    let outcome = super::processed_upgrade::run_upgrade_with(
        &fixture.state,
        &intent,
        &run,
        |_request, _recovery| {
            std::future::ready(Err(crate::transcode::planning_store_deadline_error()))
        },
    )
    .await;
    assert_eq!(outcome, "store_unavailable");
    let completed = super::processed_upgrade::finish_upgrade_run(intent, run, outcome);
    assert_eq!(completed, "displaced");
    assert!(super::processed_upgrade::is_waiting(&session_id));
    assert!(
        super::processed_upgrade::processing_skip(&session_id, &route.incarnation_id).is_none()
    );
    super::processed_upgrade::cancel_for_session(&session_id);
}

/// A trial that fails leaves the ordinary session exactly as it was: the same
/// durable route, its worker's preparation gate, no staged successor, the
/// playback's one preparation slot free again, and the session still
/// accepting the viewer's exchanges.
#[tokio::test]
async fn a_failed_trial_leaves_the_predecessors_route_and_actor_untouched() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("upgrade-trial-failure");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, mut request) =
        upgrade_after_playing_to(&fixture, &session_id, &route, 30_000).await;
    let before = fixture
        .state
        .store
        .media_session_route_by_incarnation(&route.incarnation_id)
        .await
        .expect("route read")
        .expect("the predecessor's route");
    let outcome = super::processed_upgrade::run_upgrade_with(
        &fixture.state,
        &intent,
        &run,
        |_request, _recovery| std::future::ready(Err("the renderer refused the window".to_owned())),
    )
    .await;
    assert_eq!(outcome, "declined");
    drop(run);
    let after = fixture
        .state
        .store
        .media_session_route_by_incarnation(&route.incarnation_id)
        .await
        .expect("route read")
        .expect("the predecessor's route");
    assert_eq!(
        (
            &after.session_id,
            &after.state,
            after.owner_epoch,
            &after.owner_node_id,
            &after.recipe_json,
            &after.response_json,
        ),
        (
            &before.session_id,
            &before.state,
            before.owner_epoch,
            &before.owner_node_id,
            &before.recipe_json,
            &before.response_json,
        ),
        "the predecessor's route is untouched"
    );
    assert!(
        fixture
            .state
            .transcode
            .session_preparation_gate(&session_id)
            .await
            .is_some(),
        "the predecessor's worker still holds its gate"
    );
    assert!(
        fixture
            .state
            .store
            .staged_media_session_for_playback(&route.principal, &route.playback_id)
            .await
            .expect("ledger read")
            .is_none(),
        "nothing was staged"
    );
    assert!(
        super::preparation::begin_processed_upgrade(
            &route.playback_id,
            &tokio_util::sync::CancellationToken::new()
        )
        .is_some(),
        "the playback's preparation slot was released"
    );
    assert!(!super::processed_upgrade::is_waiting(&session_id));
    assert!(!super::processed_upgrade::is_running(&session_id));
    // The real exchange cadence, as the control tests honour it.
    tokio::time::sleep(std::time::Duration::from_millis(260)).await;
    request.sequence = 2;
    request.position_ms = 31_000;
    request.buffered_from_ms = Some(29_000);
    request.buffered_through_ms = 50_000;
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
    assert_eq!(status, StatusCode::OK, "the session still serves its viewer: {body}");
    let response = super::control::public_control_processing(
        super::control::with_current_processing_header(
            &fixture.state,
            &route,
            Json(body).into_response(),
        )
        .await,
    )
    .await;
    let bytes = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .expect("control body");
    let public: serde_json::Value = serde_json::from_slice(&bytes).expect("public control");
    assert_eq!(
        public["processing_skip"]["generation"],
        route.incarnation_id
    );
    assert_eq!(
        public["processing_skip"]["reason"],
        "the renderer refused the window"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn auto_fel_refusal_reports_when_peer_selection_never_started() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("fel-peer-not-checked");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (mut intent, run, _) =
        upgrade_after_playing_to(&fixture, &session_id, &route, 30_000).await;
    let mut create = bare_create();
    create.intent = Some(envelope(
        1,
        plurx_core::playback::DesiredQuality::Auto {
            height: None,
            candidate_id: None,
        },
    ));
    intent.auto_policy = create.candidate_auto_policy();
    assert!(intent.auto_policy);
    let before = fixture
        .state
        .store
        .media_session_route_by_incarnation(&route.incarnation_id)
        .await
        .expect("route read");
    let local_reason =
        crate::transcode::TranscodeManager::reconstruction_slot_busy_for_test();
    let refusal = crate::transcode::vod_refusal_error(
        crate::media_sessions::ADAPTIVE_PROCESSED_CAPACITY_REFUSED,
        &local_reason,
    );
    let outcome = super::processed_upgrade::run_upgrade_with(
        &fixture.state,
        &intent,
        &run,
        |_request, _recovery| {
            let refusal = refusal.clone();
            async move {
                tokio::time::pause();
                tokio::time::advance(crate::transcode::PROCESSED_UPGRADE_TRIAL_BUDGET).await;
                tokio::time::resume();
                Err(refusal)
            }
        },
    )
    .await;
    assert_eq!(outcome, "capacity_busy");
    assert_eq!(
        super::processed_upgrade::finish_upgrade_run(intent, run, outcome),
        "displaced"
    );
    assert!(super::processed_upgrade::is_waiting(&session_id));
    let status =
        super::processed_upgrade::enhancement_status(&session_id, &route.incarnation_id)
            .expect("the current ordinary generation has the viewer-safe reason");
    assert_eq!(
        status.reason.expect("reason"),
        format!(
            "{local_reason}. No eligible peer advertised same-quality FEL preparation."
        )
    );
    assert_eq!(
        fixture
            .state
            .store
            .media_session_route_by_incarnation(&route.incarnation_id)
            .await
            .expect("ordinary route read after the refusal"),
        before
    );
    assert!(fixture
        .state
        .store
        .staged_media_session_for_playback(&route.principal, &route.playback_id)
        .await
        .expect("prepared route read")
        .is_none());
}

/// A pending first-frame trial leaves only a bounded continuation. A later
/// accepted exchange may resume it with a newly planned full binding, not the
/// startup context whose probe metadata the completed receipt changed.
#[tokio::test]
async fn a_late_qualification_resumes_once_with_fresh_authority_and_keeps_its_reason() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("late-fel-receipt");
    let (fixture, session, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (mut intent, run, control) = upgrade_after_playing_to(&fixture, &session, &route, 40_000).await;
    let snapshot = fixture.state.store.playback_planning_snapshot(intent.request.file_id,
        &crate::transcode::QUALITY_PLANNING_KEYS).await.expect("snapshot").expect("source");
    let mut before_receipt = snapshot.clone();
    before_receipt.probe_json = Some("{\"qualification_fixture\":\"before\"}".into());
    let old_binding = crate::media_pool::PlanningBinding::from_snapshot(&before_receipt);
    let fresh_binding = crate::media_pool::PlanningBinding::from_snapshot(&snapshot);
    assert_ne!(old_binding, fresh_binding, "metadata changes invalidate the full startup binding");
    let mut context = crate::transcode::continuous_test_candidate_context(
        plurx_core::playback::candidate::CandidateId::for_recipe_digest([0x74;32]),[0x74;32],1080);
    context.planning_binding=Some(old_binding);
    intent.request.candidate_context=Some(Box::new(context));
    let pending = super::processed_upgrade::pending_qualification_fixture(intent.request.file_id,
        snapshot.file.size,snapshot.file.mtime,snapshot.generation,"metadata:fixture");
    let encoded = crate::transcode::pending_fel_qualification_error(pending);
    assert_eq!(super::processed_upgrade::run_upgrade_with(&fixture.state,&intent,&run,
        move |_,_| std::future::ready(Err(encoded.clone()))).await,"qualification_pending");
    drop(run);
    assert!(fixture.state.transcode.validate_candidate_planning_binding(&intent.request,None,None).await.is_err(),
        "reusing the old intent would fail normal binding validation");
    let recipe: RemoteStartRequest=serde_json::from_str(&route.recipe_json).expect("recipe");
    let delivered=crate::media_sessions::effective_selection_from_recipe(&recipe,1080,Some("dolby_vision".into()));
    let observed=std::sync::Arc::new(std::sync::Mutex::new(None));
    let resumed=observed.clone();
    let base=recipe.request.clone();
    let expected=fresh_binding.clone();
    super::processed_upgrade::exercise_check(&fixture.state,&route,&recipe,&control.selection,&delivered,
        move |state,wait| async move {
            let current=state.store.playback_planning_snapshot(wait.file_id,&crate::transcode::QUALITY_PLANNING_KEYS)
                .await.expect("fresh authority").expect("source");
            let mut fresh=base;
            let mut context=crate::transcode::continuous_test_candidate_context(
                plurx_core::playback::candidate::CandidateId::for_recipe_digest([0x75;32]),[0x75;32],1080);
            context.planning_binding=Some(crate::media_pool::PlanningBinding::from_snapshot(&current));
            fresh.candidate_context=Some(Box::new(context));
            assert!(state.transcode.validate_candidate_planning_binding(&fresh,None,None).await.is_ok());
            Ok(Some(fresh))
        },
        move |intent,run,pending| {
            let context=intent.request.candidate_context.as_ref().expect("fresh context");
            assert_eq!(context.planning_binding,Some(expected));
            assert!(context.requires_fel_qualification_for_test(),"the resumed trial is restricted to its exact receipt");
            assert!(super::processed_upgrade::processing_skip(&intent.session_id,&intent.incarnation_id)
                .expect("explanation until replacement").reason.contains("until replacement"));
            *resumed.lock().expect("resumed")=Some(intent.request);
            drop(pending);drop(run);
        }).await;
    assert!(observed.lock().expect("observed").is_some());
    // Another accepted exchange cannot run the same completed continuation.
    super::processed_upgrade::exercise_check(&fixture.state,&route,&recipe,&control.selection,&delivered,
        |_,_| async { panic!("duplicate control must not resolve or measure again") },
        |_,_,_| panic!("duplicate continuation")).await;
    super::processed_upgrade::cancel_for_session(&session);
}

#[tokio::test]
async fn a_viewer_change_cancels_a_pending_receipt_check_before_it_can_resume() {
    let dir=crate::test_tempdir().expect("state dir");
    let playback=unique_playback_id("late-fel-cancel");
    let (fixture,session,route)=staging_fixture_for_playback(dir.path(),&playback).await;
    let (intent,run,control)=upgrade_after_playing_to(&fixture,&session,&route,10_000).await;
    let snapshot=fixture.state.store.playback_planning_snapshot(intent.request.file_id,&crate::transcode::QUALITY_PLANNING_KEYS)
        .await.expect("snapshot").expect("source");
    let encoded=crate::transcode::pending_fel_qualification_error(super::processed_upgrade::pending_qualification_fixture(
        intent.request.file_id,snapshot.file.size,snapshot.file.mtime,snapshot.generation,"metadata:fixture"));
    assert_eq!(super::processed_upgrade::run_upgrade_with(&fixture.state,&intent,&run,
        move |_,_|std::future::ready(Err(encoded.clone()))).await,"qualification_pending");drop(run);
    let recipe:RemoteStartRequest=serde_json::from_str(&route.recipe_json).expect("recipe");
    let delivered=crate::media_sessions::effective_selection_from_recipe(&recipe,1080,Some("dolby_vision".into()));
    let (started_tx,started_rx)=tokio::sync::oneshot::channel();
    let state=fixture.state.clone();let route_for_check=route.clone();let selection=control.selection.clone();
    let check=tokio::spawn(async move {
        super::processed_upgrade::exercise_check(&state,&route_for_check,&recipe,&selection,&delivered,
            |_,_| async move {
                let _=started_tx.send(());
                std::future::pending::<Result<Option<crate::transcode::SessionRequest>,String>>().await
            },|_,_,_|panic!("a viewer-cancelled check cannot stage an enhancement")).await;
    });
    started_rx.await.expect("check claimed its preparation slot");
    let viewer=super::preparation::PendingCandidateGuard::begin(&playback,"new-viewer-selection");
    tokio::time::timeout(std::time::Duration::from_secs(2),check).await.expect("bounded cancellation").expect("check task");
    assert!(!viewer.cancelled(),"the upgrade never cancels the viewer's request");
    assert!(super::processed_upgrade::processing_skip(&session,&route.incarnation_id).is_some(),
        "cancellation never clears the truthful ordinary-delivery explanation");
    drop(viewer);super::processed_upgrade::cancel_for_session(&session);
}


#[tokio::test]
async fn an_ordinary_fallback_reports_the_reason_without_private_qualification_data() {
    let dir=crate::test_tempdir().expect("state dir");
    let playback=unique_playback_id("private-fel-token");
    let (fixture,_,_)=staging_fixture_for_playback(dir.path(),&playback).await;
    let mut file=fixture.store.get_file(fixture.file_id()).await.expect("file read").expect("source");
    file.hdr=Some("dolby_vision".into());
    file.dolby_vision.profile=Some(7);file.dolby_vision.el_present=Some(true);
    let wait=super::processed_upgrade::pending_qualification_fixture(file.id,file.size,file.mtime,0,"private-held-object");
    let private=crate::transcode::pending_fel_qualification_error(wait);
    // What the upgrade reports while it waits: the explanation, never the token.
    let public=crate::transcode::pending_fel_qualification(&private).expect("token").reason().to_owned();
    let kind=crate::transcode::SessionKind::Copy {aac:false,preserve_dolby_vision:true,
        convert_dolby_vision:true,dual_layer_as_copied:false};
    let enhancement=session_enhancement(Some(&file),&kind,plurx_core::transcode::OutputGrade::Hdr10,
        None,None,None,None,Some(&public)).expect("DV explanation");
    let wire=serde_json::to_string(&enhancement).expect("public enhancement");
    assert!(wire.contains("quality measurement (queued or running)"));
    for private in ["private-held-object","source_object_version","settings_generation","backend_identity","fel_qualification_pending"] {
        assert!(!wire.contains(private),"private continuation data must not enter Playback Info: {wire}");
    }
}

/// A repeat upgrade of the same playback: this node described the processed
/// recipe on an earlier trial, and nothing is producing it now, so the
/// description carries no production proof. That is what the trial measures,
/// so it never refuses the trial; Auto's link evidence alone decides before
/// it (Avatar on the Google TV: every resume after the first upgrade was
/// refused as "link evidence" before any trial ran).
#[tokio::test]
async fn a_description_without_production_proof_still_reaches_the_trial() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("upgrade-repeat-description");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (mut intent, run, _) = upgrade_after_playing_to(&fixture, &session_id, &route, 60_000).await;
    // A 4K source: the projection only describes a source with a height.
    let unprobed = fixture
        .store
        .get_file(intent.request.file_id)
        .await
        .expect("file read")
        .expect("source");
    fixture
        .store
        .upsert_file(
            unprobed.item_id,
            unprobed.path.to_str().expect("fixture source path"),
            unprobed.size,
            unprobed.mtime,
            &plurx_core::domain::ProbeResult {
                duration_ms: unprobed.duration_ms,
                width: Some(3840),
                height: Some(2160),
                ..plurx_core::domain::ProbeResult::default()
            },
        )
        .await
        .expect("probe the fixture's source");
    let source = fixture
        .store
        .get_file(intent.request.file_id)
        .await
        .expect("file read")
        .expect("source");
    let height = 2160;
    assert_eq!(source.height, Some(2160));
    intent.auto_policy = true;
    intent.request.candidate_context = Some(Box::new(
        crate::transcode::continuous_test_candidate_context(
            plurx_core::playback::candidate::CandidateId::for_recipe_digest([0x31; 32]),
            [0x31; 32],
            height,
        ),
    ));
    let mut described = crate::transcode::continuous_test_candidate_context(
        plurx_core::playback::candidate::CandidateId::for_recipe_digest([0x32; 32]),
        [0x32; 32],
        height,
    )
    .selected_candidate;
    described.processed_dv = true;
    described.planned_codec = Some("hevc".into());
    described.complete_cache = false;
    described.sustainable = false;
    assert!(
        !crate::http::hls::processed_candidate_kept(
            std::slice::from_ref(&described),
            &described
        ).is_some_and(|row| row.playable()),
        "the description has no current production proof"
    );
    intent.request.quality_catalog = Some(std::sync::Arc::new(
        crate::media_pool::QualityCatalogResult {
            candidates: vec![crate::media_pool::WorkerQualityCandidate {
                node_id: fixture.state.node_id.clone(),
                candidate: described,
                binding: None,
                partial: false,
                dispatch_supported: true,
            }],
            authority_refused: false,
            complete: true,
            causes: Vec::new(),
            local_measurements: None,
        },
    ));
    assert!(
        super::processed_upgrade::projected_processed_candidate(&fixture.state, &intent, &source)
            .is_some(),
        "the admission before the trial sees the description"
    );
    let reached = std::sync::atomic::AtomicBool::new(false);
    let outcome = super::processed_upgrade::run_upgrade_with(
        &fixture.state,
        &intent,
        &run,
        |_request, _recovery| {
            reached.store(true, std::sync::atomic::Ordering::SeqCst);
            std::future::ready(Err("test trial".to_owned()))
        },
    )
    .await;
    assert_eq!(outcome, "declined", "the trial decides, not the missing proof");
    assert!(reached.load(std::sync::atomic::Ordering::SeqCst));
}

/// Scheduling a future prepared window happens before client overlap, and
/// remains owned by the predecessor's ordinary cancellation lifecycle.
#[tokio::test]
async fn a_scheduled_processed_handoff_is_cancelled_with_its_predecessor() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("upgrade-scheduled-cancel");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, _) = upgrade_after_playing_to(&fixture, &session_id, &route, 600_000).await;
    let pending = super::preparation::begin_processed_upgrade(&playback, run.cancelled())
        .expect("the upgrade holds the preparation slot");
    let window = 620_000..622_000;
    let scheduling = super::processed_upgrade::await_successor_start(
        &fixture.state, &intent, &run, &pending, Some(&window), None,
    );
    tokio::pin!(scheduling);
    assert!(tokio::time::timeout(std::time::Duration::from_millis(20), &mut scheduling)
        .await.is_err(), "a future entry waits instead of staging earlier media");
    super::processed_upgrade::cancel_for_session(&session_id);
    assert_eq!(tokio::time::timeout(std::time::Duration::from_secs(1), &mut scheduling)
        .await.expect("cancellation wakes the scheduler"), Err("cancelled"));
}

#[tokio::test]
async fn a_scheduled_processed_handoff_meets_the_actual_prepared_entry() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("upgrade-scheduled-entry");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, mut request) =
        upgrade_after_playing_to(&fixture, &session_id, &route, 600_000).await;
    let pending = super::preparation::begin_processed_upgrade(&playback, run.cancelled())
        .expect("the upgrade holds the preparation slot");
    let window = 620_000..622_000;
    let scheduling = super::processed_upgrade::await_successor_start(
        &fixture.state, &intent, &run, &pending, Some(&window), None,
    );
    tokio::pin!(scheduling);
    assert!(tokio::time::timeout(std::time::Duration::from_millis(20), &mut scheduling)
        .await.is_err());
    // Honour the real control exchange cadence, then let the ordinary
    // incumbent approach the prepared entry before opening client overlap.
    tokio::time::sleep(std::time::Duration::from_millis(260)).await;
    request.sequence = 2;
    request.position_ms = 616_000;
    request.buffered_from_ms = Some(614_000);
    request.buffered_through_ms = 640_000;
    let (status, body) = control_body(control_local_inner(
        &fixture.state, &route, request, unix_ms().saturating_add(4_000),
    ).await).await;
    assert_eq!(status, StatusCode::OK, "the incumbent keeps playing: {body}");
    let (position, waited) = tokio::time::timeout(std::time::Duration::from_secs(2), &mut scheduling)
        .await.expect("the incumbent reached the handoff lead").expect("the session is current");
    assert_eq!(position, window.start, "staging uses produced media, not an earlier clamp");
    assert!(waited);
}

/// Exercise the real priming arm after its final planning awaits. An accepted
/// incumbent wait cancels only the pending child; releasing the session cancels
/// the parent too. The stage must preserve that distinction through the same
/// completion path production uses, without reserving or priming a successor.
#[tokio::test]
async fn a_late_staging_cancellation_rearms_only_a_live_processed_upgrade() {
    use super::preparation::{
        AcceptedAsk, PreparationPurpose, PreparationStageOutcome, StagedSuccessorIds,
    };
    for release_parent in [false, true] {
        let dir = crate::test_tempdir().expect("state dir");
        let playback = unique_playback_id("upgrade-late-stage-cancel");
        let (fixture, session_id, route) =
            staging_fixture_for_playback(dir.path(), &playback).await;
        let (intent, run, mut control) =
            upgrade_after_playing_to(&fixture, &session_id, &route, 30_000).await;
        let pending = super::preparation::begin_processed_upgrade(&playback, run.cancelled())
            .expect("the trial owns the pending claim");
        let cancellation = pending.cancellation_token();
        let registration = pending.registration();
        let source = staging_source(&fixture).await;
        let predecessor: RemoteStartRequest =
            serde_json::from_str(&route.recipe_json).expect("predecessor recipe");
        let candidate = intent.request.clone();
        let ids = StagedSuccessorIds::mint();
        let staged_incarnation = ids.incarnation_id.clone();
        super::hooks::prime_prepared_successors(&fixture.state, true);
        let pause = super::hooks::pause_before_preparation_registered(&fixture.state, &playback);
        let state = fixture.state.clone();
        let staging_route = route.clone();
        let staging_session = session_id.clone();
        let staging = tokio::spawn(async move {
            super::preparation::stage_prepared_successor_as(
                &state,
                &staging_session,
                &staging_route,
                &predecessor,
                &candidate,
                Some(&source),
                &state.node_id,
                PreparationPurpose::SelectionChange,
                AcceptedAsk {
                    platform: None,
                    prepared_proof: None,
                    film_time_ms: 30_000,
                    desired_digest: None,
                    planning_cancellation: Some(cancellation),
                    planning_registration: Some(registration),
                    quality_intent: None,
                },
                true,
                ids,
            )
            .await
        });
        let held = tokio::time::timeout(Duration::from_secs(2), pause.reached())
            .await
            .expect("the real stage reached its registration seam");
        if release_parent {
            super::processed_upgrade::cancel_for_session(&session_id);
        } else {
            // Honour the real control cadence. This is an accepted wait from
            // the same generation, not a direct test-only token cancellation.
            tokio::time::sleep(Duration::from_millis(260)).await;
            control.sequence += 1;
            control.render_state = crate::playback_control::RenderState::Waiting;
            let (status, body) = control_body(
                control_local_inner(
                    &fixture.state,
                    &route,
                    control,
                    unix_ms().saturating_add(4_000),
                )
                .await,
            )
            .await;
            assert_eq!(
                status,
                StatusCode::OK,
                "the incumbent wait was accepted: {body}"
            );
        }
        assert!(pending.cancelled(), "the pending claim lost its owner");
        assert_eq!(run.cancelled().is_cancelled(), release_parent);
        held.release();
        let staged = tokio::time::timeout(Duration::from_secs(2), staging)
            .await
            .expect("staging finishes")
            .expect("staging task");
        assert_eq!(staged, PreparationStageOutcome::Cancelled);
        assert!(super::preparation::active_preparation(&staged_incarnation).is_none());
        assert!(
            fixture
                .store
                .media_session_route_by_incarnation(&staged_incarnation)
                .await
                .expect("successor read")
                .is_none(),
            "cancelled before reservation"
        );
        assert!(fixture
            .store
            .staged_media_session_for_playback(&route.principal, &playback)
            .await
            .expect("ledger read")
            .is_none());
        let current = fixture
            .store
            .media_session_route_for_playback(&route.principal, &playback)
            .await
            .expect("pointer read")
            .expect("the incumbent remains");
        assert_eq!(current.incarnation_id, route.incarnation_id);
        assert_eq!(current.owner_epoch, route.owner_epoch);
        assert!(fixture
            .state
            .transcode
            .session_preparation_gate(&session_id)
            .await
            .is_some());
        let outcome = run.finish_staging(staged);
        assert_eq!(outcome, "cancelled");
        drop(pending);
        let completed = super::processed_upgrade::finish_upgrade_run(intent, run, outcome);
        assert_eq!(
            completed,
            if release_parent {
                "cancelled"
            } else {
                "displaced"
            }
        );
        assert!(
            super::processed_upgrade::processing_skip(&session_id, &route.incarnation_id).is_none()
        );
        assert_eq!(
            super::processed_upgrade::is_waiting(&session_id),
            !release_parent
        );
        if !release_parent {
            // This is the exact take hook invoked by the next accepted
            // Rendering exchange. It can take this generation once only.
            let user = route.principal.local_user_id().expect("local viewer");
            let (_, next_run) = super::processed_upgrade::take_on_rendering(
                user,
                &session_id,
                &route.incarnation_id,
            )
            .expect("the live generation may try again when rendering");
            assert!(
                super::processed_upgrade::take_on_rendering(
                    user,
                    &session_id,
                    &route.incarnation_id,
                )
                .is_none(),
                "no duplicate rendering run"
            );
            super::processed_upgrade::cancel_for_session(&session_id);
            drop(next_run);
        }
    }
}

/// Cleanup cancels the pending child after a real reservation refusal too.
/// That later cancellation must never turn the refused stage into a retry.
#[tokio::test]
async fn a_refused_upgrade_reservation_is_not_rearmed_by_its_cleanup() {
    use super::preparation::{
        AcceptedAsk, PreparationPurpose, PreparationStageOutcome, PreparationStageRefusal,
        StagedSuccessorIds,
    };
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("upgrade-stage-refused");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, _) = upgrade_after_playing_to(&fixture, &session_id, &route, 30_000).await;
    let pending = super::preparation::begin_processed_upgrade(&playback, run.cancelled())
        .expect("the trial owns the pending claim");
    let source = staging_source(&fixture).await;
    let predecessor: RemoteStartRequest = serde_json::from_str(&route.recipe_json).expect("recipe");
    let mut stale_owner = route.clone();
    stale_owner.owner_epoch += 1;
    let ids = StagedSuccessorIds::mint();
    let staged_incarnation = ids.incarnation_id.clone();
    let staged = super::preparation::stage_prepared_successor_as(
        &fixture.state,
        &session_id,
        &stale_owner,
        &predecessor,
        &intent.request,
        Some(&source),
        &fixture.state.node_id,
        PreparationPurpose::SelectionChange,
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            film_time_ms: 30_000,
            desired_digest: None,
            planning_cancellation: Some(pending.cancellation_token()),
            planning_registration: Some(pending.registration()),
            quality_intent: None,
        },
        true,
        ids,
    )
    .await;
    // The existing five-second phase includes cleanup of the refused owner.
    // Either its known refusal or its settlement deadline stays terminal; a
    // cleanup token must not turn either result into a rendering retry.
    assert!(matches!(
        staged,
        PreparationStageOutcome::Refused(
            PreparationStageRefusal::ReservationRefused
                | PreparationStageRefusal::ReservationSettlementDeadline
        )
    ));
    assert!(
        pending.cancelled(),
        "the detached refusal owner performs its cleanup"
    );
    assert!(
        !run.cancelled().is_cancelled(),
        "the predecessor did not end"
    );
    assert!(super::preparation::active_preparation(&staged_incarnation).is_none());
    assert!(fixture
        .store
        .media_session_route_by_incarnation(&staged_incarnation)
        .await
        .expect("successor read")
        .is_none());
    let current = fixture
        .store
        .media_session_route_for_playback(&route.principal, &playback)
        .await
        .expect("pointer read")
        .expect("the incumbent remains");
    assert_eq!(current.incarnation_id, route.incarnation_id);
    assert_eq!(
        current.owner_epoch, route.owner_epoch,
        "stale staging changed no owner fence"
    );
    let outcome = run.finish_staging(staged);
    assert_eq!(outcome, "not_staged");
    drop(pending);
    assert_eq!(
        super::processed_upgrade::finish_upgrade_run(intent, run, outcome),
        "not_staged"
    );
    assert!(!super::processed_upgrade::is_waiting(&session_id));
    assert!(
        super::processed_upgrade::processing_skip(&session_id, &route.incarnation_id).is_some()
    );
    assert!(
        super::processed_upgrade::take_on_rendering(
            route.principal.local_user_id().expect("local viewer"),
            &session_id,
            &route.incarnation_id,
        )
        .is_none(),
        "a real refusal has no rendering retry"
    );
    super::processed_upgrade::cancel_for_session(&session_id);
}

/// The Air (Profile 5) path end to end through the upgrade: the trial is
/// refused for capacity its own viewer's incumbent holds (6 threads + slot of
/// an 11-thread, 2-slot node, trial 9 + slot), the upgrade claims that permit,
/// and only with it reserved runs the trial again, which then admits through
/// the same `admit_processed_trial` the create path calls — with no pool
/// waiter at any point.
#[tokio::test]
async fn a_trial_refused_by_its_own_incumbent_is_retried_with_that_permit() {
    use crate::admission::{Admissions, Priority, TranscodeResourceEstimate};
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("upgrade-incumbent-claim");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, _) = upgrade_after_playing_to(&fixture, &session_id, &route, 600_000).await;
    let admissions = Admissions::new();
    let trial = TranscodeResourceEstimate { hardware_slot: true, cpu_threads: 9, decoder_threads: Some(1) };
    let incumbent = std::sync::Arc::new(std::sync::Mutex::new(Some(
        admissions
            .try_admit_bundle(2, 11, &TranscodeResourceEstimate {
                hardware_slot: true, cpu_threads: 6, decoder_threads: None }, Priority::Live)
            .expect("the viewer's encoded incumbent"),
    )));
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let admitted = std::sync::Arc::new(std::sync::Mutex::new(None));
    let outcome = super::processed_upgrade::run_upgrade_with_incumbent(
        &fixture.state,
        &intent,
        &run,
        |_request, _recovery| {
            let call = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let (admissions, admitted) = (admissions.clone(), std::sync::Arc::clone(&admitted));
            async move {
                let result = crate::vodencode::admit_processed_trial(&admissions, 2, 11, &trial,
                    std::time::Instant::now() + std::time::Duration::from_secs(1)).await;
                assert_eq!(admissions.snapshot().live_waiting, 0, "call {call}: no pool waiter");
                match result {
                    Ok(permit) => {
                        *admitted.lock().expect("admitted") = Some(permit);
                        Err("the test stops after admission".to_owned())
                    }
                    Err(_) => Err("DV processing needs a GPU slot and 9 CPU threads that other work holds".to_owned()),
                }
            }
        },
        |_incarnation, needed| {
            assert_eq!(needed, trial, "the claim asks for exactly the refused bundle");
            let (admissions, incumbent) = (admissions.clone(), std::sync::Arc::clone(&incumbent));
            async move {
                // The incumbent's driver yields and reserves its capacity.
                drop(incumbent.lock().expect("incumbent").take());
                let token = admissions.reserve_for_handoff(&needed, std::time::Duration::from_secs(5));
                Some(crate::vodserve::IncumbentPermitClaim::detached_for_test(
                    crate::vodserve::TrialClaim::reserved_for_test(token), admissions))
            }
        },
    )
    .await;
    assert_eq!(outcome, "declined", "the test's own stop after admission");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2, "refused, then retried once");
    assert!(admitted.lock().expect("admitted").is_some(), "the retry admitted with the claim");
    assert_eq!(admissions.snapshot().reservations, 0, "the reservation was consumed");
}

/// Capacity another play holds is the node's state, so the upgrade waits; a
/// bundle larger than the node's whole budget can never be admitted, so it
/// is declined. Both refusals carry the same capacity code.
#[tokio::test]
async fn held_capacity_leaves_the_upgrade_waiting_and_a_small_budget_declines_it() {
    use crate::admission::{Admissions, Priority, TranscodeResourceEstimate};
    let trial = TranscodeResourceEstimate { hardware_slot: true, cpu_threads: 10, decoder_threads: Some(1) };
    for (budget, expected, completed) in [(11, "capacity_busy", "displaced"), (8, "declined", "declined")] {
        let dir = crate::test_tempdir().expect("state dir");
        let playback = unique_playback_id("upgrade-held-capacity");
        let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
        let (intent, run, _) = upgrade_after_playing_to(&fixture, &session_id, &route, 600_000).await;
        assert!(!intent.auto_policy, "no peer is asked");
        let admissions = Admissions::new();
        let _other_play = admissions
            .try_admit_bundle(2, budget, &TranscodeResourceEstimate {
                hardware_slot: false, cpu_threads: 3, decoder_threads: None }, Priority::Live)
            .expect("another play");
        let outcome = super::processed_upgrade::run_upgrade_with_incumbent(
            &fixture.state,
            &intent,
            &run,
            |_request, _recovery| {
                let admissions = admissions.clone();
                async move {
                    crate::vodencode::admit_processed_trial(&admissions, 2, budget, &trial,
                        std::time::Instant::now() + std::time::Duration::from_secs(1)).await
                        .map(|_| None)
                        .map_err(|_| crate::transcode::vod_refusal_error(
                            crate::media_sessions::ADAPTIVE_PROCESSED_CAPACITY_REFUSED,
                            "the threads are not available"))
                }
            },
            // This viewer's own stream cannot free enough.
            |_incarnation, _needed| std::future::ready(None),
        )
        .await;
        assert_eq!(outcome, expected, "budget {budget}");
        assert_eq!(super::processed_upgrade::finish_upgrade_run(intent, run, outcome), completed);
        assert_eq!(super::processed_upgrade::is_waiting(&session_id), budget == 11);
        let status = super::processed_upgrade::enhancement_status(&session_id, &route.incarnation_id)
            .expect("the viewer reads why");
        assert_eq!(status.stage, if budget == 11 { "preparing" } else { "declined" });
        assert_eq!(status.reason.as_deref(), Some("the threads are not available"));
        super::processed_upgrade::cancel_for_session(&session_id);
    }
}

/// A node whose CPU threads another play holds, and what its Automatic FEL
/// upgrade needs: the real pool, limits and admission, with no renderer.
struct FullNode {
    fixture: HlsDeliveryFixture,
    session: String,
    route: MediaSessionRoute,
    user_id: i64,
    other_play: Option<crate::admission::TranscodePermit>,
    asked: std::sync::Arc<std::sync::Mutex<Vec<Vec<String>>>>,
    /// Where each local trial was positioned.
    trials: std::sync::Arc<std::sync::Mutex<Vec<f64>>>,
    /// How long this node takes to refuse a trial.
    refusal_takes: std::time::Duration,
}

impl FullNode {
    const TRIAL: crate::admission::TranscodeResourceEstimate =
        crate::admission::TranscodeResourceEstimate {
            hardware_slot: true, cpu_threads: 9, decoder_threads: Some(1) };

    async fn new(dir: &std::path::Path, name: &str) -> Self {
        use plurx_core::store::keys;
        let playback = unique_playback_id(name);
        let (fixture, session, route) = staging_fixture_for_playback(dir, &playback).await;
        for (key, value) in [(keys::SW_POOL_THREADS, "11"), (keys::MAX_HW_SESSIONS, "2")] {
            fixture.store.put_setting(key, value).await.expect("limit");
        }
        let other_play = fixture.state.transcode.admissions()
            .try_admit_bundle(2, 11, &crate::admission::TranscodeResourceEstimate {
                hardware_slot: true, cpu_threads: 6, decoder_threads: None },
                crate::admission::Priority::Live)
            .expect("another play");
        let user_id = route.principal.local_user_id().expect("a local viewer");
        Self { fixture, session, route, user_id, other_play: Some(other_play),
            asked: Default::default(), trials: Default::default(),
            refusal_takes: std::time::Duration::ZERO }
    }

    async fn advertise(&self, node: &str, worker: uuid::Uuid, threads_used: u32) {
        let mut peer = crate::media_pool::local_snapshot(
            &crate::media_pool::MediaPoolDeps::from(&self.fixture.state)).await;
        peer.node_id = node.into();
        peer.encoders = vec![serde_json::from_value(serde_json::json!({
            "family": "vaapi", "max_target_height": 2160, "decoders": ["hevc"]}))
            .expect("encoder offer")];
        peer.adaptive_fel_stage = true;
        peer.background_active = false;
        (peer.hardware_slots_used, peer.hardware_slots_max) = (0, 2);
        (peer.software_threads_used, peer.software_threads_max) = (threads_used, 12);
        peer.adaptive_worker_quote = Some(crate::media_pool::AdaptiveWorkerQuote {
            version: 1, owner_id: worker, serving_generation: 1 });
        self.fixture.state.media_pool.cache_snapshot_for_test(peer).await;
    }

    /// One rendering exchange of the session, run to its end. `None` when it
    /// took no upgrade.
    async fn exchange(&self, answer: super::processed_upgrade::tests::PeerAnswer)
        -> Option<&'static str> {
        let (mut intent, run) = super::processed_upgrade::take_on_rendering(
            self.user_id, &self.session, &self.route.incarnation_id)?;
        intent.auto_policy = true;
        let state = &self.fixture.state;
        let outcome = super::processed_upgrade::run_upgrade_with_peers(state, &intent, &run,
                |request, _recovery| {
                    self.trials.lock().expect("trials").push(request.start_seconds);
                    async move {
                        tokio::time::sleep(self.refusal_takes).await;
                        // The admission `prepare_processed_upgrade` calls.
                        state.transcode.admit_processed_bundle(&Self::TRIAL, 4, true,
                            std::time::Instant::now() + std::time::Duration::from_secs(1)).await?;
                        Err("the test stops after admission".to_owned())
                    }
                }, &super::processed_upgrade::tests::AnsweringPeers { answer, asked: &self.asked }).await;
        if outcome == "staged" {
            // The successor the peer step's answer stands for.
            let (successor, _, _) =
                registered_preparation(&self.fixture, &self.session, &self.route).await;
            super::preparation::mark_test_preparation_processed_upgrade(&successor.incarnation_id);
        }
        let _ = super::processed_upgrade::finish_upgrade_run(intent, run, outcome);
        Some(outcome)
    }

    async fn play_to(&self, position_ms: i64) -> crate::playback_control::ControlRequestV1 {
        // Registers the waiting upgrade; the run it takes is put back.
        let (intent, run, control) =
            upgrade_after_playing_to(&self.fixture, &self.session, &self.route, position_ms).await;
        assert_eq!(super::processed_upgrade::finish_upgrade_run(intent, run, "cancelled"),
            "displaced");
        control
    }

    fn reason_code(&self) -> Option<String> {
        super::processed_upgrade::enhancement_status(&self.session, &self.route.incarnation_id)
            .and_then(|status| status.reason_code)
    }

    fn look_again(&self) {
        super::processed_upgrade::tests::make_look_due(&self.session);
    }

    fn asked(&self) -> Vec<Vec<String>> {
        self.asked.lock().expect("asked").clone()
    }

    fn local_trials(&self) -> usize {
        self.trials.lock().expect("trials").len()
    }
}

#[tokio::test]
async fn a_recovery_read_deadline_leaves_the_same_peer_eligible_on_the_next_exchange() {
    use super::processed_upgrade::tests::PeerAnswer;
    let dir = crate::test_tempdir().expect("state dir");
    let node = FullNode::new(dir.path(), "peer-recovery-deadline").await;
    node.advertise("a-peer", uuid::Uuid::new_v4(), 0).await;
    node.play_to(30_000).await;
    assert_eq!(node.exchange(PeerAnswer::RecoveryDeadline).await, Some("store_unavailable"));
    assert_eq!(node.exchange(PeerAnswer::Staged).await, Some("staged"));
    assert_eq!(node.asked(), [["a-peer"], ["a-peer"]]);
    assert_eq!(node.local_trials(), 1);
    super::processed_upgrade::cancel_for_session(&node.session);
}

#[tokio::test]
async fn a_peer_that_missed_the_switch_has_only_the_two_runway_retries() {
    use super::processed_upgrade::tests::PeerAnswer;
    let dir = crate::test_tempdir().expect("state dir");
    let node = FullNode::new(dir.path(), "peer-late-runway").await;
    node.advertise("a-peer", uuid::Uuid::new_v4(), 0).await;
    node.play_to(30_000).await;
    for _ in 0..2 {
        assert_eq!(node.exchange(PeerAnswer::RunwayLate).await, Some("runway_late"));
        assert!(super::processed_upgrade::is_waiting(&node.session));
    }
    assert_eq!(node.exchange(PeerAnswer::RunwayLate).await, Some("not_staged"));
    assert_eq!(node.asked(), [["a-peer"], ["a-peer"], ["a-peer"]]);
    assert!(!super::processed_upgrade::is_waiting(&node.session));
    super::processed_upgrade::cancel_for_session(&node.session);
}

/// The node is out of threads. The upgrade waits while every peer is busy,
/// spends no second trial on that, and goes to the peer that becomes free;
/// the viewer's status follows.
#[tokio::test]
async fn a_free_peer_takes_the_upgrade_a_full_node_was_waiting_with() {
    use super::processed_upgrade::tests::PeerAnswer;
    let dir = crate::test_tempdir().expect("state dir");
    let node = FullNode::new(dir.path(), "full-node-takeover").await;
    let (first, second) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    node.advertise("a-peer", first, 8).await;
    node.play_to(30_000).await;
    assert_eq!(node.exchange(PeerAnswer::Staged).await, Some("capacity_busy"));
    assert_eq!((node.local_trials(), node.asked().len()), (1, 0), "a busy peer is not asked");
    assert_eq!(node.reason_code().as_deref(), Some("capacity_busy"));
    assert_eq!(node.exchange(PeerAnswer::Staged).await, None, "not due yet");

    node.look_again();
    assert_eq!(node.exchange(PeerAnswer::Staged).await, Some("capacity_busy"));
    assert_eq!((node.local_trials(), node.asked().len()), (1, 0), "a look costs no trial");

    // The free peer is asked, though the busy one sorts before it by name.
    node.advertise("b-peer", second, 0).await;
    node.look_again();
    assert_eq!(node.exchange(PeerAnswer::Staged).await, Some("staged"));
    assert_eq!(node.asked(), [["b-peer"]]);
    assert_eq!(node.local_trials(), 1, "the full node does not try itself again");
    assert!(super::processed_upgrade::enhancement_status(
        &node.session, &node.route.incarnation_id).is_none(), "the wait's reason is gone");
    super::processed_upgrade::cancel_for_session(&node.session);
}

/// Busy, then free: the node itself takes the upgrade once the other play
/// ends, at the position the viewer has moved to meanwhile.
#[tokio::test]
async fn a_node_that_frees_up_tries_the_upgrade_where_the_viewer_now_is() {
    use super::processed_upgrade::tests::PeerAnswer;
    let dir = crate::test_tempdir().expect("state dir");
    let mut node = FullNode::new(dir.path(), "full-node-frees").await;
    let mut seek = node.play_to(30_000).await;
    assert_eq!(node.exchange(PeerAnswer::Staged).await, Some("capacity_busy"));

    // The viewer seeks during the wait.
    seek.sequence += 1;
    seek.position_ms = 1_200_000;
    seek.buffered_from_ms = Some(1_198_000);
    seek.buffered_through_ms = 1_220_000;
    pace_control_exchanges().await;
    let (status, body) = control_body(control_local_inner(&node.fixture.state, &node.route, seek,
        unix_ms().saturating_add(4_000)).await).await;
    assert_eq!(status, StatusCode::OK, "the seek's exchange: {body}");
    assert_eq!(node.reason_code().as_deref(), Some("capacity_busy"), "the seek keeps the wait");

    drop(node.other_play.take());
    node.look_again();
    assert_eq!(node.exchange(PeerAnswer::Staged).await, Some("declined"),
        "admitted, then the test's own stop");
    let trials = node.trials.lock().expect("trials").clone();
    assert_eq!(trials.len(), 2);
    assert!(trials[0] < 100.0 && trials[1] >= 1_200.0, "{trials:?}");
    assert!(node.asked().is_empty());
}

/// A peer that did not produce the recipe is asked once more, after the
/// longest spacing, and then not again by this session. The wait goes on for
/// this node and the other peers.
#[tokio::test]
async fn a_peer_that_could_not_verify_the_recipe_gets_one_more_try() {
    use super::processed_upgrade::tests::{time_passes, PeerAnswer};
    let dir = crate::test_tempdir().expect("state dir");
    let node = FullNode::new(dir.path(), "full-node-unverified").await;
    let long = std::time::Duration::from_secs(300);
    node.advertise("a-peer", uuid::Uuid::new_v4(), 0).await;
    node.play_to(30_000).await;
    let refuse = || node.exchange(PeerAnswer::RecipeUnverified);
    assert_eq!(refuse().await, Some("capacity_busy"));
    node.look_again();
    assert_eq!(refuse().await, Some("capacity_busy"));
    assert_eq!(node.asked(), [["a-peer"]], "not on the next look");
    time_passes(&node.session, long);
    assert_eq!(refuse().await, Some("capacity_busy"));
    assert_eq!(node.asked(), [["a-peer"], ["a-peer"]], "a slow cold trial is not final");
    time_passes(&node.session, long);
    assert_eq!(refuse().await, Some("capacity_busy"));
    assert_eq!(node.asked().len(), 2, "a second one is");
    // Another peer, and the same one restarted as another worker.
    node.advertise("b-peer", uuid::Uuid::new_v4(), 0).await;
    node.look_again();
    assert_eq!(refuse().await, Some("capacity_busy"));
    node.advertise("a-peer", uuid::Uuid::new_v4(), 0).await;
    node.look_again();
    assert_eq!(refuse().await, Some("capacity_busy"));
    assert_eq!(node.asked()[2..], [["b-peer"], ["a-peer"]]);
    super::processed_upgrade::cancel_for_session(&node.session);
}

/// A peer that refuses what it advertises is asked at a growing spacing, also
/// when it was busy in between.
#[tokio::test]
async fn a_peer_that_refuses_its_advertised_room_is_not_asked_on_every_look() {
    use super::processed_upgrade::tests::PeerAnswer;
    let dir = crate::test_tempdir().expect("state dir");
    let node = FullNode::new(dir.path(), "full-node-flapping").await;
    let worker = uuid::Uuid::new_v4();
    node.play_to(30_000).await;
    let mut asked = Vec::new();
    for look in 0..9 {
        node.advertise("a-peer", worker, if look % 2 == 0 { 0 } else { 8 }).await;
        assert_eq!(node.exchange(PeerAnswer::Refused).await, Some("capacity_busy"));
        asked.push(node.asked().len());
        node.look_again();
    }
    // Free at 0, 30, 60, 90 and 120 s; asked at 0, 30, 60 and 120 s.
    assert_eq!(asked, [1, 1, 2, 2, 3, 3, 3, 3, 4]);
    super::processed_upgrade::cancel_for_session(&node.session);
}

/// A slow refusal here must not cost the peer its trial: the peer is asked on
/// the next look, with a budget of its own.
#[tokio::test]
async fn a_slow_local_refusal_leaves_the_peer_to_the_next_look() {
    use super::processed_upgrade::tests::PeerAnswer;
    let dir = crate::test_tempdir().expect("state dir");
    let mut node = FullNode::new(dir.path(), "full-node-slow").await;
    node.refusal_takes = std::time::Duration::from_millis(2_100);
    node.advertise("a-peer", uuid::Uuid::new_v4(), 0).await;
    node.play_to(30_000).await;
    assert_eq!(node.exchange(PeerAnswer::Staged).await, Some("capacity_busy"));
    assert_eq!((node.local_trials(), node.asked().len()), (1, 0));
    node.look_again();
    assert_eq!(node.exchange(PeerAnswer::Staged).await, Some("staged"));
    assert_eq!((node.local_trials(), node.asked().len()), (1, 1));
    super::processed_upgrade::cancel_for_session(&node.session);
}

/// An attempt that was not confirmed closed may still hold a peer's capacity,
/// so no peer is asked until its request expires. This node still is.
#[tokio::test]
async fn an_unconfirmed_peer_attempt_blocks_the_next_one_until_it_expires() {
    use super::processed_upgrade::tests::{time_passes, PeerAnswer};
    let dir = crate::test_tempdir().expect("state dir");
    let node = FullNode::new(dir.path(), "full-node-held").await;
    node.advertise("a-peer", uuid::Uuid::new_v4(), 0).await;
    node.play_to(30_000).await;
    let open = PeerAnswer::LeftOpen(node.route.principal.clone());
    assert_eq!(node.exchange(open.clone()).await, Some("capacity_busy"));
    node.look_again();
    assert_eq!(node.exchange(open.clone()).await, Some("capacity_busy"));
    assert_eq!(node.asked().len(), 1, "the earlier attempt may still be running");
    // The attempt's own deadline is not yet the end of its cleanup.
    time_passes(&node.session, std::time::Duration::from_secs(60));
    assert_eq!(node.exchange(open.clone()).await, Some("capacity_busy"));
    assert_eq!(node.asked().len(), 1, "the worker may still be cleaning up");
    time_passes(&node.session, std::time::Duration::from_secs(30));
    assert_eq!(node.exchange(open).await, Some("capacity_busy"));
    assert_eq!(node.asked().len(), 2);
    super::processed_upgrade::cancel_for_session(&node.session);
}

/// The two refusals no released permit answers, through the node's own
/// limits and the admission the create path calls: the trial's scope reaches
/// it, and the upgrade is declined instead of waiting for good.
#[tokio::test]
async fn limits_that_can_never_admit_the_trial_decline_the_upgrade() {
    use plurx_core::store::keys;
    use super::processed_upgrade::tests::PeerAnswer;
    for (key, value, said) in [
        (keys::MAX_HW_SESSIONS, "0", "hardware transcode limit is 0"),
        (keys::SW_POOL_THREADS, "8", "software encoder budget is 8"),
    ] {
        let dir = crate::test_tempdir().expect("state dir");
        let node = FullNode::new(dir.path(), "never-fits").await;
        node.fixture.store.put_setting(key, value).await.expect("limit");
        node.play_to(30_000).await;
        assert_eq!(node.exchange(PeerAnswer::Staged).await, Some("declined"), "{key}");
        assert!(!super::processed_upgrade::is_waiting(&node.session));
        let status = super::processed_upgrade::enhancement_status(
            &node.session, &node.route.incarnation_id).expect("declined");
        assert_eq!(status.stage, "declined");
        assert!(status.reason.is_some_and(|reason| reason.contains(said)), "{key}");
    }
}

/// A claim that closes during the retried trial (a seek past the incumbent's
/// runway) drops the trial at once, so its capacity goes back now rather than
/// at the trial's own deadline.
#[tokio::test]
async fn a_claim_closed_mid_trial_drops_the_retried_trial() {
    use crate::admission::{Admissions, Priority, TranscodeResourceEstimate};
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("upgrade-incumbent-closed");
    let (fixture, session_id, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, _) = upgrade_after_playing_to(&fixture, &session_id, &route, 600_000).await;
    let admissions = Admissions::new();
    let trial = TranscodeResourceEstimate { hardware_slot: true, cpu_threads: 9, decoder_threads: Some(1) };
    let _incumbent = admissions
        .try_admit_bundle(2, 11, &TranscodeResourceEstimate {
            hardware_slot: true, cpu_threads: 6, decoder_threads: None }, Priority::Live)
        .expect("incumbent");
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let claimed = std::sync::Arc::new(std::sync::Mutex::new(None));
    let upgrade = super::processed_upgrade::run_upgrade_with_incumbent(
        &fixture.state,
        &intent,
        &run,
        |_request, _recovery| {
            let first = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            let admissions = admissions.clone();
            async move {
                if first {
                    let _ = crate::vodencode::admit_processed_trial(&admissions, 2, 11, &trial,
                        std::time::Instant::now() + std::time::Duration::from_secs(1)).await;
                    Err("refused".to_owned())
                } else {
                    std::future::pending().await
                }
            }
        },
        |_incarnation, _needed| {
            let (admissions, claimed) = (admissions.clone(), std::sync::Arc::clone(&claimed));
            async move {
                let claim = crate::vodserve::TrialClaim::reserved_for_test(0);
                *claimed.lock().expect("claimed") = Some(std::sync::Arc::clone(&claim));
                Some(crate::vodserve::IncumbentPermitClaim::detached_for_test(claim, admissions))
            }
        },
    );
    let closer = async {
        loop {
            if calls.load(std::sync::atomic::Ordering::SeqCst) == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        claimed.lock().expect("claimed").as_ref().expect("claim").close_for_test();
    };
    let (outcome, ()) = tokio::time::timeout(std::time::Duration::from_secs(10),
        async { tokio::join!(upgrade, closer) }).await.expect("the closed claim ends the trial");
    assert_eq!(outcome, "declined");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

struct ProcessedStage {
    _dir: tempfile::TempDir,
    fixture: HlsDeliveryFixture,
    session: String,
    route: MediaSessionRoute,
    source: plurx_core::domain::MediaFile,
    caps: plurx_core::playback::DeviceCaps,
    processed: crate::transcode::SessionRequest,
}

/// A Profile 7 title with E-AC-3 and text subtitles, an ordinary incumbent,
/// and the processed successor's request: its soundtrack is encoded to AAC.
async fn processed_stage(profile81: bool) -> ProcessedStage {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    use plurx_core::transcode::{dv_processing::DvDestination, OutputGrade};
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("staged-processing-delivery");
    let (fixture, session, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let old = fixture
        .store
        .get_file(fixture.file_id())
        .await
        .expect("source read")
        .expect("fixture source");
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
                hdr: Some("dolby_vision".into()),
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
                subtitle_streams: vec![plurx_core::domain::SubtitleStream {
                    index: 0,
                    codec: "subrip".into(),
                    language: Some("eng".into()),
                    title: None,
                    default: false,
                    forced: false,
                    hearing_impaired: false,
                }],
                ..Default::default()
            },
        )
        .await
        .expect("source DV metadata");
    fixture
        .store
        .put_setting(plurx_core::store::keys::DV_HDR_PROCESSING, "1")
        .await
        .expect("processing enabled");
    let snapshot = fixture
        .store
        .playback_planning_snapshot(fixture.file_id(), &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .expect("planning read")
        .expect("planning snapshot");
    let source = &snapshot.file;
    assert_eq!(
        source.dolby_vision.profile,
        Some(7),
        "typed source DV facts survived the store round trip"
    );
    let caps = caps_v2(
        r#"{"v":2,"video":[{"codec":"hevc","profiles":["main10"],"dv_profiles":[8],"present":["sdr","pq"],"max_width":3840,"max_height":2160,"max_frame_rate":{"numerator":24,"denominator":1}}],
        "containers":["mkv","mp4"],"transports":["hls"],"dv_transport":"hls","hls_hevc_sample_entries":["hvc1"],"audio":["aac","eac3"],
        "audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]},
            {"codec":"eac3","max_channels":6,"sample_rates_hz":[48000],"passthrough":true}]}"#,
    );
    let body = CreateSession {
        playback_id: playback.clone(),
        copy: Some(true),
        audio: Some(2),
        caps: Some(caps.clone()),
        ..bare_create()
    };
    let query = body.selection_catalog_request(source, &caps, body.reviewed_copy_scope(None), true);
    let candidate = QualityCandidate {
        id: CandidateId::for_recipe_digest([0x8a; 32]),
        recipe_digest: [0x8a; 32],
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
    let mut context = crate::transcode::TranscodeManager::candidate_context(&candidate);
    context.catalog_query = Some(query);
    context.canonical_caps = Some(caps.clone());
    context.planning_binding = Some(crate::media_pool::PlanningBinding::from_snapshot(&snapshot));
    context.planning_snapshot = Some(Arc::new(snapshot.clone()));
    let claim = plurx_core::playback::audio::AudioClaim::from_caps(&caps)
        .expect("audio caps")
        .expect("audio claim");
    let audio = plurx_core::playback::audio::resolve_audio(
        source.audio_streams.first(),
        &claim.profile(),
        plurx_core::playback::audio::AudioRoute::EncodedVod,
        0,
    );
    let processed = crate::transcode::SessionRequest {
        file_id: source.id,
        playback_id: playback.clone(),
        kind: crate::transcode::SessionKind::Transcode { height: 2160 },
        audio_index: Some(2),
        audio_claim: Some(claim),
        audio_delivery: Some(audio),
        hdr10: true,
        dv_processing_destination: Some(if profile81 {
            DvDestination::Profile81
        } else {
            DvDestination::Hdr10
        }),
        candidate_context: Some(Box::new(context)),
        ..staged_candidate_request()
    };
    ProcessedStage {
        _dir: dir,
        source: source.clone(),
        fixture,
        session,
        route,
        caps,
        processed,
    }
}

/// Exercise the actual staging/reservation and announcement boundary. The
/// optional processing facts are the root owner's input to this boundary;
/// descriptive candidates and requested destinations are deliberately identical
/// in the negative case and cannot replace that input.
async fn staged_processing_delivery_round_trip(profile81: bool, verified: bool) {
    use super::preparation::{
        AcceptedAsk, PreparationPurpose, PreparationStageOutcome, StagedProcessingDelivery,
        StagedSuccessorIds,
    };
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute};
    let ProcessedStage {
        _dir,
        fixture,
        session,
        route,
        source,
        caps,
        processed,
    } = processed_stage(profile81).await;
    let source = &source;
    fixture
        .state
        .transcode
        .remember_processed_candidate(&processed);
    let decoder = crate::playback_control::DecoderCapsSnapshot::from_device_caps(&caps, 1)
        .expect("decoder snapshot");
    let mut request = control_request(route.incarnation_id.clone());
    request.supported_actions = Some(vec![
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.to_owned(),
    ]);
    let capabilities = request.capabilities.as_mut().expect("dynamic capabilities");
    capabilities.decoder_caps = Some(decoder.clone());
    capabilities.max_height = 2160;
    capabilities.codecs = vec![crate::playback_control::CodecPolicy::Hevc];
    capabilities.dynamic_ranges = vec![
        crate::playback_control::DynamicRangePolicy::Hdr10,
        crate::playback_control::DynamicRangePolicy::DolbyVision,
    ];
    capabilities.dual_player_preparation = true;
    if profile81 && verified {
        capabilities.platform = crate::playback_control::ClientPlatform::Android;
        let mut first = request.clone();
        first.supported_actions = None;
        let (status, reply) = control_body(
            control_local_inner(
                &fixture.state,
                &route,
                first,
                unix_ms().saturating_add(4_000),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        request.sequence += 1;
    }
    let mut predecessor = staged_predecessor_recipe(&route);
    predecessor.decoder_caps = Some(decoder.clone());
    let ids = StagedSuccessorIds::mint();
    let incarnation = ids.incarnation_id.clone();
    let successor_session = ids.session_id.clone();
    let outcome = super::preparation::stage_prepared_successor_with_delivery_as(
        &fixture.state,
        &session,
        &route,
        &predecessor,
        &processed,
        Some(source),
        &fixture.state.node_id,
        PreparationPurpose::SelectionChange,
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
            desired_digest: None,
            planning_cancellation: None,
            planning_registration: None,
            quality_intent: None,
        },
        false,
        ids,
        verified.then_some(StagedProcessingDelivery {
            dolby_vision_profile: profile81.then_some(8),
            fel: Some(true),
            may_wait_for_private_runway: false,
            viewer: None,
        }),
        None,
    )
    .await;
    assert_eq!(outcome, PreparationStageOutcome::Staged);
    let successor = fixture
        .store
        .media_session_route_by_incarnation(&incarnation)
        .await
        .expect("route read")
        .expect("the exact minted successor was reserved");
    assert_eq!(successor.session_id, successor_session);
    let serialized: RemoteStartRequest =
        serde_json::from_str(&successor.recipe_json).expect("durable route-v1 recipe");
    assert!(
        serialized.is_valid(),
        "the actual announcement requires a valid negotiated recipe"
    );
    assert_eq!(serialized.request.file_id, fixture.file_id());
    assert!(matches!(
        serialized.request.kind,
        crate::transcode::SessionKind::Transcode { height: 2160 }
    ));
    let start: StartResponse =
        serde_json::from_str(&successor.response_json).expect("durable StartResponse");
    let delivered = if profile81 && verified {
        "dolby_vision"
    } else {
        "hdr10"
    };
    let expected_profile = (profile81 && verified).then_some(8);
    assert_eq!(start.delivered_dynamic_range.as_deref(), Some(delivered));
    assert_eq!(start.delivered_dolby_vision_profile, expected_profile);
    assert!(
        start.enhancement.is_none(),
        "general StartResponse replay must not deserialize persisted enhancement authority"
    );
    let stored: serde_json::Value =
        serde_json::from_str(&successor.response_json).expect("raw durable StartResponse");
    if profile81 && verified {
        assert_eq!(
            stored[super::PREPARED_PLAYLIST_SHAPE_FIELD],
            super::PREPARED_SINGLE_VARIANT_SHAPE,
            "automatic processing stages the Android wrapper from the accepted predecessor platform"
        );
        assert!(start.playlist_url.ends_with(&format!(
            "?native={}",
            crate::media_sessions::PREPARED_VOD_NATIVE_MODE
        )));
    }
    let enhancement: plurx_core::playback::enhancement::PlaybackEnhancement =
        serde_json::from_value(stored["enhancement"].clone())
            .expect("persisted DV enhancement metadata");
    assert_eq!(
        enhancement
            .active
            .contains(&plurx_core::playback::enhancement::EnhancementBadge::Fel),
        verified,
        "source FEL and candidate.processed_dv never invent an admitted processing plan"
    );
    assert_eq!(
        enhancement.requires_effective_processing,
        !verified || !profile81
    );
    // The exact processed recipe and proof from this staging can upgrade
    // the named ordinary Auto recipe at the same rung, but without a live
    // FEL witness the actual offer must leave the transition absent.
    let mut named_predecessor = serialized.clone();
    let incumbent = &mut named_predecessor
        .candidate_catalog
        .as_mut()
        .expect("staged candidate catalog")
        .candidate;
    incumbent.recipe_digest = [0x8b; 32];
    incumbent.id = CandidateId::for_recipe_digest(incumbent.recipe_digest);
    incumbent.route = CandidateRoute::Remux;
    incumbent.processed_dv = false;
    let incumbent_id = incumbent.id;
    named_predecessor.candidate_id = Some(incumbent_id);
    let effective = crate::media_sessions::effective_selection_from_recipe(
        &serialized,
        start.height,
        start.delivered_dynamic_range.clone(),
    );
    let transition = super::control::processed_candidate_transition(
        &named_predecessor,
        &serialized,
        &effective,
        expected_profile,
        Some(&enhancement),
    );
    if profile81 && verified {
        let transition = transition.expect("verified same-rung processed upgrade");
        assert_eq!(transition.predecessor_candidate_id, incumbent_id);
        assert_eq!(Some(transition.successor_candidate.id), effective.candidate_id);
        assert_ne!(transition.successor_candidate.id, incumbent_id);
        let mut different_rung = named_predecessor.clone();
        different_rung
            .candidate_catalog
            .as_mut()
            .expect("same-title candidate catalogue")
            .candidate
            .target_height = 1080;
        assert!(super::control::processed_candidate_transition(
            &different_rung, &serialized, &effective, expected_profile, Some(&enhancement),
        ).is_none());
        assert!(super::control::processed_candidate_transition(
            &named_predecessor, &serialized, &effective, expected_profile, None,
        ).is_none());
        tokio::time::sleep(std::time::Duration::from_millis(260)).await;
    } else {
        assert!(transition.is_none());
    }
    let (status, offer) = control_body(
        control_local_inner(
            &fixture.state,
            &route,
            request,
            unix_ms().saturating_add(4_000),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{offer}");
    assert_eq!(offer["action"]["type"], "prepare", "{offer}");
    assert_eq!(offer["action"]["session_id"], successor_session);
    assert_eq!(
        offer["action"]["effective_selection"]["dynamic_range"],
        delivered
    );
    assert_eq!(
        offer["action"]
            .get("delivered_dolby_vision_profile")
            .and_then(serde_json::Value::as_u64),
        expected_profile.map(u64::from)
    );
    assert!(
        offer["action"]["enhancement"].is_null(),
        "unprimed staging has no attached successor owner and cannot revive persisted enhancement metadata"
    );
    assert!(offer["action"]["processed_transition"].is_null());

    // The served-window report must bind to the staged generation AND its
    // authoritative delivered carrier when public control projects the owner
    // header. Reconstructed P81 evidence must not disappear as HDR10-E.
    let report = serde_json::json!({"generation":incarnation,"hdr10_enhanced":!profile81,
        "profile81_reconstructed":profile81,"fel_contributed":true,
        "applied_operations":["RpuColorConversion","TargetMapping","LinearNlqResidual"]});
    let mut response = Json(serde_json::json!({"generation":incarnation,
        "effective_selection":{"dynamic_range":delivered}}))
    .into_response();
    response.headers_mut().insert(
        "x-plurx-dv-processing",
        axum::http::HeaderValue::from_str(&report.to_string()).expect("owner header"),
    );
    let projected = super::control::public_control_processing(response).await;
    let bytes = axum::body::to_bytes(projected.into_body(), 65536)
        .await
        .expect("public body");
    let projected: serde_json::Value = serde_json::from_slice(&bytes).expect("public control");
    assert_eq!(
        projected.get("effective_processing").is_some(),
        verified || !profile81,
        "a current HDR10 owner receipt is valid without an earlier root marker; a P81 receipt still needs its DV carrier"
    );
    if !verified {
        assert!(
            enhancement.details.is_empty(),
            "pending metadata cannot contradict a later owner receipt"
        );
        assert!(
            enhancement.active.is_empty(),
            "without a verified root, no processing badge is active before its owner receipt"
        );
        assert!(
            !enhancement
                .active
                .contains(&plurx_core::playback::enhancement::EnhancementBadge::Fel)
        );
    }
    if verified || !profile81 {
        assert_eq!(
            projected["effective_processing"]["profile81_reconstructed"]
                .as_bool()
                .unwrap_or(false),
            profile81
        );
        assert_eq!(projected["effective_processing"]["fel_contributed"], true);
    }
}

const STAGED_FEL: super::preparation::StagedProcessingDelivery =
    super::preparation::StagedProcessingDelivery {
        dolby_vision_profile: Some(8),
        fel: Some(true),
        may_wait_for_private_runway: false,
        viewer: None,
    };

fn staged_ask(
    platform: Option<crate::playback_control::ClientPlatform>,
) -> super::preparation::AcceptedAsk {
    super::preparation::AcceptedAsk {
        platform,
        prepared_proof: None,
        film_time_ms: STAGED_ACCEPTED_FILM_TIME_MS,
        desired_digest: None,
        planning_cancellation: None,
        planning_registration: None,
        quality_intent: None,
    }
}

/// What the worker that verified `stage`'s FEL says it will deliver.
fn verified_fel_preview(
    stage: &ProcessedStage,
    session_id: &str,
) -> crate::media_sessions::RemoteStartResponse {
    crate::media_sessions::RemoteStartResponse {
        vod_copy_layout: None,
        rolling_hls_layout: None,
        processed_dv_profile: Some(8),
        processed_fel: Some(true),
        hdr10plus_carried: Some(false),
        hdr10plus_generated: Some(false),
        retained_output: None,
        audio_delivery: stage.processed.audio_delivery.clone(),
        session_id: session_id.to_owned(),
        playlist_url: format!("/api/v1/hls/{session_id}/index.m3u8"),
        duration_ms: stage.source.duration_ms,
        start_seconds: STAGED_ACCEPTED_FILM_TIME_MS as f64 / 1_000.0,
        media_origin_seconds: 0.0,
        target_height: 2160,
        kind: crate::transcode::SessionKind::Transcode { height: 2160 },
        encoder: "fixture".into(),
        grade: plurx_core::transcode::OutputGrade::Hdr10,
        vod: true,
        control_lease_timeout_ms: crate::playback_control::VOD_LEASE_TIMEOUT_MS,
        activation_generation: Some(1),
    }
}

/// 2027-01-01: the worker compared the staged playlist with its own bare one,
/// so it would have refused every successor staged for an Apple or an Android
/// client. Each response here is the one real staging writes.
#[tokio::test]
async fn a_peer_accepts_the_fel_response_staged_for_each_kind_of_client() {
    use super::preparation::{PreparationPurpose, PreparationStageOutcome, StagedSuccessorIds};
    use crate::playback_control::ClientPlatform;
    use crate::transcode::session_description::deferred_fel_stage_mismatch;
    for (platform, native_master, query) in [
        (ClientPlatform::Web, false, ""),
        (ClientPlatform::Android, false, "?native=2"),
        (ClientPlatform::Apple, true, "?native=2&acquisition_start_ms="),
    ] {
        let mut stage = processed_stage(true).await;
        if native_master {
            let mut response: serde_json::Value =
                serde_json::from_str(&stage.route.response_json).expect("incumbent response");
            response[super::PREPARED_PLAYLIST_SHAPE_FIELD] = super::PREPARED_SUBTITLE_SHAPE.into();
            response[super::PREPARED_SUBTITLE_CATALOG_FIELD] = serde_json::json!(
                super::PreparedSubtitleCatalog::capture(&stage.source).expect("text subtitles")
            );
            stage.route.response_json = response.to_string();
        }
        let ids = StagedSuccessorIds::mint();
        let (incarnation, session) = (ids.incarnation_id.clone(), ids.session_id.clone());
        let outcome = super::preparation::stage_prepared_successor_with_delivery_as(
            &stage.fixture.state,
            &stage.session,
            &stage.route,
            &staged_predecessor_recipe(&stage.route),
            &stage.processed,
            Some(&stage.source),
            &stage.fixture.state.node_id,
            PreparationPurpose::SelectionChange,
            staged_ask(Some(platform)),
            false,
            ids,
            Some(STAGED_FEL),
            None,
        )
        .await;
        assert_eq!(outcome, PreparationStageOutcome::Staged, "{platform:?}");
        let staged = stage
            .fixture
            .store
            .media_session_route_by_incarnation(&incarnation)
            .await
            .expect("route read")
            .expect("staged successor");
        let recipe: RemoteStartRequest =
            serde_json::from_str(&staged.recipe_json).expect("staged recipe");
        let mut response: serde_json::Value =
            serde_json::from_str(&staged.response_json).expect("staged response");
        assert!(
            response["playlist_url"]
                .as_str()
                .expect("playlist")
                .starts_with(&format!("/api/v1/hls/{session}/index.m3u8{query}")),
            "{platform:?}: {response}"
        );
        // The marker only a peer's stage carries.
        response["deferred_fel_stage"] = true.into();
        let mismatch = |response: &serde_json::Value| {
            deferred_fel_stage_mismatch(
                &response.to_string(),
                &verified_fel_preview(&stage, &session),
                recipe.candidate_id,
                crate::playback_control::ControlBootstrap::new(
                    &session,
                    &incarnation,
                    1,
                    crate::playback_control::VOD_LEASE_TIMEOUT_MS,
                ),
                &stage.source,
                None,
            )
        };
        assert_eq!(mismatch(&response), None, "{platform:?}: {response}");
        let mut silent = response.clone();
        silent["delivered_audio"] = serde_json::Value::Null;
        assert_eq!(mismatch(&silent), Some("audio"));
        response["playlist_url"] = format!("/api/v1/hls/{session}/master.m3u8").into();
        assert_eq!(mismatch(&response), Some("playlist"));
    }
}

/// 2027-01-01: a peer's verified FEL was thrown away because its AAC
/// soundtrack was not the incumbent's E-AC-3. Only an unbuilt successor's
/// muxed fallback has to match.
#[tokio::test]
async fn staging_a_peers_fel_does_not_refuse_its_soundtrack() {
    use super::preparation::{
        DeferredFelStage, PreparationPurpose, PreparationStageOutcome, PreparationStageRefusal,
        StagedSuccessorIds,
    };
    use plurx_core::playback::audio::{AudioAction, AudioDelivery};
    for (peer, refusal) in [
        (false, PreparationStageRefusal::AudioConfigurationChanged),
        // No store holds this request, so the worker cannot be reached: the
        // origin got past its own checks and asked for the adoption.
        (true, PreparationStageRefusal::ReservationRefused),
    ] {
        let mut stage = processed_stage(true).await;
        stage.processed.split_audio = true;
        let mut predecessor = staged_predecessor_recipe(&stage.route);
        predecessor.request.audio_index = Some(2);
        predecessor.request.audio_delivery = Some(AudioDelivery {
            source_index: None,
            action: AudioAction::Copy {
                codec: "eac3".into(),
                channels: 6,
            },
            downmix: None,
            reason: "copied".into(),
        });
        let ids = StagedSuccessorIds::mint();
        let deferred = peer.then(|| DeferredFelStage {
            recipe_json: serde_json::to_string(&predecessor).expect("recipe"),
            request_fingerprint: "a".repeat(64),
            cancellation_key: "b".repeat(64),
            desired_revision: None,
            duration_ms: stage.source.duration_ms.expect("duration"),
            owner_epoch: 1,
            #[cfg(target_os = "linux")]
            prepared: super::create::AdaptiveOriginPrepared::unclaimed_for_test(
                verified_fel_preview(&stage, &ids.session_id),
                stage.route.principal.clone(),
                "peer",
            ),
            #[cfg(target_os = "linux")]
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(5),
        });
        let outcome = super::preparation::stage_prepared_successor_with_delivery_as(
            &stage.fixture.state,
            &stage.session,
            &stage.route,
            &predecessor,
            &stage.processed,
            Some(&stage.source),
            "peer",
            PreparationPurpose::SelectionChange,
            staged_ask(None),
            peer,
            ids,
            Some(STAGED_FEL),
            deferred.as_ref(),
        )
        .await;
        assert_eq!(
            outcome,
            PreparationStageOutcome::Refused(refusal),
            "from a peer: {peer}"
        );
    }
}

#[tokio::test]
async fn verified_profile81_staged_delivery_survives_durable_start_prepare_and_control_projection()
{
    staged_processing_delivery_round_trip(true, true).await;
}

#[tokio::test]
async fn verified_hdr10_staged_delivery_keeps_its_effective_processing_requirement() {
    staged_processing_delivery_round_trip(false, true).await;
}

#[tokio::test]
async fn a_processed_candidate_without_verified_root_does_not_claim_profile81_or_fel() {
    staged_processing_delivery_round_trip(true, false).await;
}

#[tokio::test]
async fn a_processed_hdr10_candidate_without_verified_root_accepts_its_current_owner_receipt() {
    staged_processing_delivery_round_trip(false, false).await;
}

/// A session whose processed upgrade registered a staged successor and has
/// not finished its run yet.
async fn staged_upgrade_successor(
    fixture: &HlsDeliveryFixture,
    session: &str,
    route: &MediaSessionRoute,
) -> (
    Box<super::processed_upgrade::UpgradeIntent>,
    super::processed_upgrade::UpgradeRun,
    String,
) {
    let (intent, run, _) = upgrade_after_playing_to(fixture, session, route, 40_000).await;
    let (preparation, _, _) = registered_preparation(fixture, session, route).await;
    super::preparation::mark_test_preparation_processed_upgrade(&preparation.incarnation_id);
    (intent, run, preparation.incarnation_id)
}

/// The client may never have been offered a successor the server takes back,
/// so only the server can end the "preparing" stage it reported.
#[tokio::test]
async fn a_staged_upgrade_the_server_takes_back_is_reported_as_declined() {
    use super::processed_upgrade::{cancel_for_session, enhancement_status, finish_upgrade_run};
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("staged-upgrade-withdrawn");
    let (fixture, session, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, _) = staged_upgrade_successor(&fixture, &session, &route).await;
    assert_eq!(finish_upgrade_run(intent, run, "staged"), "staged");
    assert!(
        enhancement_status(&session, &route.incarnation_id).is_none(),
        "a staged successor is the prepare action's to report"
    );
    super::preparation::cancel_preparations_for_incumbent_wait(&playback, None);
    let status = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(status) = enhancement_status(&session, &route.incarnation_id) {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the withdrawn upgrade is reported");
    assert_eq!(status.stage, "declined");
    assert_eq!(status.reason_code.as_deref(), Some("declined"));
    assert!(status
        .reason
        .as_deref()
        .is_some_and(|reason| reason.contains("current stream was waiting for video")));
    assert!(enhancement_status(&session, "another-generation").is_none());
    cancel_for_session(&session);
}

/// The same withdrawal landing before the run records that it staged.
#[tokio::test]
async fn a_successor_taken_back_before_its_run_finishes_is_still_declined() {
    use super::processed_upgrade::{cancel_for_session, enhancement_status, finish_upgrade_run};
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("staged-upgrade-withdrawn-early");
    let (fixture, session, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, staged) = staged_upgrade_successor(&fixture, &session, &route).await;
    let active = super::preparation::take_active_preparation(&staged).expect("staged successor");
    super::preparation::settle_cancelled_preparation(active, "prepared successor expired").await;
    finish_upgrade_run(intent, run, "staged");
    let status = enhancement_status(&session, &route.incarnation_id).expect("declined");
    assert_eq!(status.stage, "declined");
    assert!(status
        .reason
        .is_some_and(|reason| reason.contains("withdrawn")));
    cancel_for_session(&session);
}

/// Neither an earlier attempt's late settlement nor the session's own release
/// declines the upgrade.
#[tokio::test]
async fn only_the_upgrades_current_successor_can_decline_it() {
    use super::processed_upgrade::{cancel_for_session, enhancement_status, finish_upgrade_run};
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("staged-upgrade-unrelated");
    let (fixture, session, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, staged) = staged_upgrade_successor(&fixture, &session, &route).await;
    finish_upgrade_run(intent, run, "staged");
    super::processed_upgrade::report_withdrawn_successor(
        &route.incarnation_id,
        "prepared successor expired",
    );
    assert!(
        enhancement_status(&session, &route.incarnation_id).is_none(),
        "the successor registered now is still staged"
    );
    cancel_for_session(&session);
    let active = super::preparation::take_active_preparation(&staged).expect("staged successor");
    super::preparation::settle_cancelled_preparation(active, "incumbent released before commit")
        .await;
    assert!(enhancement_status(&session, &route.incarnation_id).is_none());
}

/// The control exchange itself aborts a staged successor whose durable row no
/// longer passes its checks, before any client was offered it.
#[tokio::test]
async fn a_staged_upgrade_that_fails_its_own_checks_is_reported_as_declined() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("staged-upgrade-invalid");
    let (fixture, session, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, mut control) =
        upgrade_after_playing_to(&fixture, &session, &route, 40_000).await;
    let executor = preparation_executor(&fixture, &session, &route).await;
    let mut preparation = preparation_row(&fixture, &route, &uuid::Uuid::new_v4().to_string());
    preparation.response_json = "{}".into();
    assert!(executor.stage(&preparation).await.expect("stage the row"));
    register_test_preparation(
        fixture.state.clone(),
        executor,
        preparation.clone(),
        PreparationPurpose::SelectionChange,
    );
    super::preparation::mark_test_preparation_processed_upgrade(&preparation.incarnation_id);
    super::processed_upgrade::finish_upgrade_run(intent, run, "staged");
    pace_control_exchanges().await;
    control.sequence += 1;
    control.supported_actions = Some(vec![
        crate::playback_control::PREPARE_REPLACEMENT_ACTION.to_owned(),
    ]);
    accepted_exchange(&fixture, &route, &control).await;
    assert!(active_preparation(&preparation.incarnation_id).is_none());
    let status =
        super::processed_upgrade::enhancement_status(&session, &route.incarnation_id)
            .expect("the aborted upgrade is reported");
    assert_eq!(status.stage, "declined");
    super::processed_upgrade::cancel_for_session(&session);
}

/// Staging with a processing delivery registers the successor as an upgrade's;
/// without that mark every staged upgrade would read as withdrawn.
#[tokio::test]
async fn staging_a_processing_delivery_registers_an_upgrade_successor() {
    use super::preparation::{AcceptedAsk, StagedProcessingDelivery, StagedSuccessorIds};
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("staged-upgrade-mark");
    let (fixture, session, route) = staging_fixture_for_playback(dir.path(), &playback).await;
    let (intent, run, _) = upgrade_after_playing_to(&fixture, &session, &route, 30_000).await;
    let source = staging_source(&fixture).await;
    let predecessor: RemoteStartRequest =
        serde_json::from_str(&route.recipe_json).expect("predecessor recipe");
    let staging = super::preparation::stage_prepared_successor_with_delivery_as(
        &fixture.state,
        &session,
        &route,
        &predecessor,
        &intent.request,
        Some(&source),
        &fixture.state.node_id,
        PreparationPurpose::SelectionChange,
        AcceptedAsk {
            platform: None,
            prepared_proof: None,
            film_time_ms: 30_000,
            desired_digest: None,
            planning_cancellation: None,
            planning_registration: None,
            quality_intent: None,
        },
        true,
        StagedSuccessorIds::mint(),
        Some(StagedProcessingDelivery {
            dolby_vision_profile: None,
            fel: None,
            may_wait_for_private_runway: false,
            viewer: None,
        }),
        None,
    );
    let registered = async {
        while !super::preparation::upgrade_successor_registered(&route.incarnation_id) {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        biased;
        () = registered => {}
        outcome = staging => panic!("staging ended unregistered: {outcome:?}"),
    }
    super::processed_upgrade::cancel_for_session(&session);
    drop(run);
}

/// A client's last word to a committed predecessor is an ordinary accepted
/// exchange that says it is rendering. It must not start the upgrade that
/// session was still waiting for: the viewer has already left it.
#[tokio::test]
async fn a_draining_predecessors_last_exchange_starts_no_upgrade() {
    let dir = crate::test_tempdir().expect("state dir");
    let playback = unique_playback_id("upgrade-draining");
    let (fixture, session_id, mut route) =
        staging_fixture_for_playback(dir.path(), &playback).await;
    let recipe: RemoteStartRequest =
        serde_json::from_str(&route.recipe_json).expect("the route's recipe");
    super::processed_upgrade::register(super::processed_upgrade::UpgradeIntent {
        user_id: route.principal.local_user_id().expect("a local viewer"),
        playback_id: route.playback_id.clone(),
        session_id: session_id.clone(),
        incarnation_id: route.incarnation_id.clone(),
        request: recipe.request,
        hdr10_intent: false,
        auto_policy: false,
        network: None,
        network_prior: None,
        incumbent_receipt: None,
    });
    route.drain_deadline_ms = Some(unix_ms().saturating_add(10_000));
    super::processed_upgrade::note_rendering(&fixture.state, &route);
    assert!(
        super::processed_upgrade::is_waiting(&session_id),
        "a session the viewer has left starts no trial"
    );
    // The same exchange on a session that is not draining does start it.
    route.drain_deadline_ms = None;
    super::processed_upgrade::note_rendering(&fixture.state, &route);
    assert!(!super::processed_upgrade::is_waiting(&session_id));
    super::processed_upgrade::cancel_for_session(&session_id);
}
