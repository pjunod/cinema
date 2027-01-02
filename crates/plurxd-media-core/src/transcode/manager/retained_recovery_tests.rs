use super::*;

#[cfg(all(test, target_os = "linux"))]
fn ready_native_fel_request() -> SessionRequest {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};

    let route = crate::media_sessions::takeover_eligible_route(
        "native-fel-admission",
        "00000000-0000-4000-8000-0000000000a1",
    );
    let start: crate::media_sessions::RemoteStartRequest =
        serde_json::from_str(&route.recipe_json).expect("durable fixture");
    let mut req = start.request;
    req.presentation = Presentation::Vod;
    req.kind = SessionKind::Copy {
        aac: true,
        preserve_dolby_vision: true,
        convert_dolby_vision: true,
        dual_layer_as_copied: false,
    };
    req.automatic = true;
    req.start_seconds = 0.0;
    req.audio_offset_ms = 0;
    req.audio_delivery = None;
    req.transport = Some("native".into());
    let digest = [42; 32];
    let mut context = TranscodeManager::candidate_context(&QualityCandidate {
        id: CandidateId::for_recipe_digest(digest),
        recipe_digest: digest,
        route: CandidateRoute::Remux,
        planned_codec: Some("hevc".into()),
        processed_dv: false,
        normalized_geometry: false,
        width: 3840,
        height: 2160,
        target_height: 2160,
        average_bps: None,
        peak_bps: None,
        grade: OutputGrade::Hdr10,
        decoder_compatible: true,
        complete_cache: true,
        sustainable: true,
    });
    context.canonical_caps = Some(
        serde_json::from_value(serde_json::json!({
            "v": 2, "video": [{"codec": "hevc", "profiles": ["main10"], "present": ["pq"]}],
            "containers": ["mp4"], "transports": ["hls"], "audio": ["aac"],
            "hls_hevc_sample_entries": ["hvc1", "hev1"]
        }))
        .expect("native HLS caps"),
    );
    req.candidate_context = Some(Box::new(context));
    req.previous_session_id = None;
    req.reopen_reason = None;
    req.control_sequence = None;
    req
}

#[cfg(target_os = "linux")]
#[test]
fn ready_native_fel_admission_is_limited_to_the_original_auto_copy() {
    let req = ready_native_fel_request();
    assert!(may_prefer_prepared_native_fel(&req));

    let mut resume = req.clone();
    resume.start_seconds = 592.252;
    assert!(may_start_native_fel(&resume));
    assert!(!may_prefer_prepared_native_fel(&resume));

    let mut negotiated = resume;
    negotiated
        .candidate_context
        .as_mut()
        .and_then(|context| context.canonical_caps.as_mut())
        .expect("native HLS capabilities")
        .transports
        .push("hls-split-av-v1".into());
    assert!(!negotiated.split_audio);
    assert!(!may_start_native_fel(&negotiated));
    negotiated.start_seconds = 0.0;
    assert!(!may_prefer_prepared_native_fel(&negotiated));
    negotiated.split_audio = true;
    assert!(may_prefer_prepared_native_fel(&negotiated));

    use plurx_core::playback::audio::{AudioAction, AudioDelivery};
    let mut eac3 = negotiated.clone();
    eac3.candidate_context
        .as_mut()
        .and_then(|context| context.canonical_caps.as_mut())
        .expect("native HLS capabilities")
        .audio
        .push("eac3".into());
    eac3.audio_delivery = Some(AudioDelivery {
        action: AudioAction::Encode {
            codec: "eac3".to_owned(),
            channels: 6,
            layout: Some("5.1".to_owned()),
            bitrate_kbps: 640,
            sample_rate: 48_000,
        },
        downmix: None,
        source_index: None,
        reason: String::new(),
    });
    assert!(may_start_native_fel(&eac3));
    assert!(!may_prefer_prepared_native_fel(&eac3), "AAC warm head");
    eac3.start_seconds = 3533.785;
    assert!(may_start_native_fel(&eac3), "native E-AC-3 resume");
    eac3.split_audio = false;
    assert!(!may_start_native_fel(&eac3), "explicit muxed retry");

    // Safari's lossless claim resolves TrueHD and DTS-HD MA to these encodes.
    let mut lossless = eac3.clone();
    lossless.split_audio = true;
    let mut encode = |codec: &str, channels, layout: &str, sample_rate| {
        lossless
            .audio_delivery
            .as_mut()
            .expect("selected encode")
            .action = AudioAction::Encode {
            codec: codec.to_owned(),
            channels,
            layout: Some(layout.to_owned()),
            bitrate_kbps: 9_216,
            sample_rate,
        };
        (
            may_start_native_fel(&lossless),
            may_prefer_prepared_native_fel(&lossless),
        )
    };
    assert_eq!(encode("flac", 8, "7.1", 48_000), (true, false));
    assert_eq!(encode("flac", 6, "5.1(side)", 48_000), (true, false));
    assert_eq!(encode("flac", 2, "stereo", 48_000), (false, false));
    assert_eq!(encode("flac", 8, "7.1", 96_000), (false, false));
    assert_eq!(encode("alac", 6, "5.1", 48_000), (false, false));
    // The live render of TrueHD Atmos is spliced too; other PCM is not.
    assert_eq!(encode("pcm_s24le", 12, "7.1.4", 48_000), (true, false));
    assert_eq!(encode("pcm_s24le", 8, "7.1", 48_000), (false, false));

    let exclusions: [fn(&mut SessionRequest); 8] = [
        |req| req.vod_only = true,
        |req| req.passive_vod = true,
        |req| req.start_seconds = 1.0,
        |req| req.audio_offset_ms = 1,
        |req| req.automatic = false,
        |req| req.transport = Some("hlsjs".into()),
        |req| req.control_sequence = Some(1),
        |req| {
            req.candidate_context
                .as_mut()
                .expect("native FEL request candidate")
                .selected_candidate
                .processed_dv = true
        },
    ];
    for exclude in exclusions {
        let mut changed = req.clone();
        exclude(&mut changed);
        assert!(!may_prefer_prepared_native_fel(&changed));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn unmeasured_native_resume_prefers_proof_only_after_explicit_split_negotiation() {
    use plurx_core::transcode::dv_fel_qualification::FelVerdict;

    let mut request = ready_native_fel_request();
    request.start_seconds = 1006.468;
    request.split_audio = true;
    assert_eq!(
        native_fel_start_preference(&request, Some(VerdictState::Missing)),
        None
    );

    request
        .candidate_context
        .as_mut()
        .and_then(|context| context.canonical_caps.as_mut())
        .expect("native HLS capabilities")
        .transports
        .push("hls-split-av-v1".into());
    assert_eq!(
        native_fel_start_preference(&request, Some(VerdictState::Missing)),
        Some(NativeFelStartPreference::ProveResume)
    );
    assert_eq!(native_fel_start_preference(&request, None), None);
    let declined = FelVerdict {
        schema: 1,
        identity: "measured-recipe".to_owned(),
        source_size: 1,
        source_mtime: 1,
        admitted: false,
        served_mean: 2.0,
        dropped_mean: 1.0,
        served_p99: 2.0,
        dropped_p99: 1.0,
        p99_tolerance: 0.0,
        measured_at_ms: 1,
        windows: Vec::new(),
        derived_from: None,
        refused: None,
    };
    assert_eq!(
        native_fel_start_preference(&request, Some(VerdictState::Current(declined))),
        None
    );

    request.split_audio = false;
    assert_eq!(
        native_fel_start_preference(&request, Some(VerdictState::Missing)),
        None
    );
    request.split_audio = true;
    request.start_seconds = 0.0;
    assert_eq!(
        native_fel_start_preference(&request, Some(VerdictState::Missing)),
        None
    );
}

#[cfg(target_os = "linux")]
#[test]
fn native_fel_local_start_failure_can_try_vod_before_deadline() {
    use crate::transcode::manager_start::NATIVE_FEL_START_UNAVAILABLE;
    let error = vod_refusal_error(NATIVE_FEL_START_UNAVAILABLE, "copy producer unavailable");
    let now = tokio::time::Instant::now();
    assert!(native_fel_can_try_vod(
        &error,
        Some(now + Duration::from_secs(1))
    ));
    assert!(!native_fel_can_try_vod(&error, Some(now)));
    let authority_lost = vod_refusal_error("serving_fence", "serving authority changed");
    assert!(!native_fel_can_try_vod(&authority_lost, None));
}

#[cfg(target_os = "linux")]
#[test]
fn browser_hdr10_split_prefers_only_confirmed_fel_with_compatible_hls() {
    use plurx_core::{
        domain::DolbyVisionFacts,
        scan::dv_title::{DvTitleStats, TitleConstant, TitleElKind, PROBE_FIELD, SCHEMA},
        store::{PlanningCapacity, PlaybackPlanningSnapshot},
    };

    let mut req = ready_native_fel_request();
    req.transport = Some("hlsjs".into());
    req.split_audio = true;
    req.start_seconds = 3812.580;
    req.kind = SessionKind::Copy {
        aac: true,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    req.candidate_context
        .as_mut()
        .expect("remux context")
        .canonical_caps = Some(
        serde_json::from_value(serde_json::json!({
            "v": 2, "video": [{"codec": "hevc", "profiles": ["main10"], "present": ["pq"]}],
            "containers": ["mp4"], "transports": ["hls", "hls-split-av-v1"], "audio": ["aac"],
            "display": {"hdr": true}, "hls_hevc_sample_entries": ["hvc1"]
        }))
        .expect("browser HLS caps"),
    );

    let mut file = plurx_core::testfixtures::hevc_media_file("source.mkv".into());
    file.id = req.file_id;
    file.dolby_vision = DolbyVisionFacts {
        profile: Some(7),
        el_present: Some(true),
        ..Default::default()
    };
    let settings = [
        (keys::DV_HDR_PROCESSING.to_owned(), "1".into()),
        (keys::DV_FEL_REENCODE.to_owned(), "0".into()),
        (keys::DV_CONVERT.to_owned(), "0".into()),
    ]
    .into_iter()
    .collect();
    let mut snapshot = PlaybackPlanningSnapshot {
        file,
        probe_json: None,
        capacity: PlanningCapacity::unverified(&settings),
        settings,
        generation: 1,
        item_title: None,
    };
    let title_probe = |el_kind| {
        serde_json::json!({PROBE_FIELD: DvTitleStats {
            schema: SCHEMA,
            complete: true,
            decoded_frames: 1,
            valid_l1_frames: 1,
            missing_l1_frames: 0,
            invalid_l1_frames: 0,
            max_l1_pq: Some(2048),
            mastering_luminance: TitleConstant::Unknown,
            mastering_primaries: TitleConstant::Unknown,
            el_kind: TitleConstant::Consistent(el_kind),
        }})
        .to_string()
    };
    assert!(!may_prefer_browser_hdr10_split(&req, &snapshot));
    snapshot.probe_json = Some(title_probe(TitleElKind::Mel));
    assert!(!may_prefer_browser_hdr10_split(&req, &snapshot));
    snapshot.probe_json = Some(title_probe(TitleElKind::Fel));
    assert!(may_prefer_browser_hdr10_split(&req, &snapshot));
    req.split_audio = false;
    assert!(!may_prefer_browser_hdr10_split(&req, &snapshot));
}

#[cfg(target_os = "linux")]
#[test]
fn unproved_native_resume_preference_returns_to_vod_before_publication() {
    use crate::transcode::manager_start::native_cra_media_origin;

    let refusal = native_cra_media_origin(None, true).expect_err("the preference requires proof");
    assert!(native_fel_can_try_vod(
        &refusal,
        Some(tokio::time::Instant::now() + Duration::from_secs(1))
    ));
    assert_eq!(native_cra_media_origin(None, false), Ok(None));
}

#[cfg(target_os = "linux")]
#[test]
fn native_fel_resume_requires_one_unambiguous_copy_video_stream() {
    use crate::transcode::manager_start::native_copy_video_index;
    let video = serde_json::json!({"index": 2, "codec_type":"video"});
    let audio = serde_json::json!({"index": 0, "codec_type":"audio"});
    let cover = serde_json::json!({
        "index": 1, "codec_type": "video", "disposition": {"attached_pic": 1}
    });
    let select =
        |streams| native_copy_video_index(&serde_json::json!({"streams": streams}).to_string());
    assert_eq!(select(vec![audio.clone(), video.clone()]), Some(2));
    assert_eq!(select(vec![audio.clone(), cover.clone()]), None);
    // A cover ahead of the picture is what `0:v:0` maps: refused.
    assert_eq!(select(vec![audio.clone(), cover, video.clone()]), None);
    // An MKV poster attachment after the picture (a library remux with an
    // MJPEG poster at stream 45) leaves `0:v:0` on the picture: the resume
    // keeps it.
    let poster = serde_json::json!({
        "index": 45, "codec_type": "video", "codec_name": "mjpeg",
        "disposition": {"attached_pic": 1}
    });
    assert_eq!(select(vec![audio.clone(), video.clone(), poster]), Some(2));
    // Two real video tracks stay ambiguous.
    let second = serde_json::json!({"index": 3, "codec_type": "video"});
    assert_eq!(select(vec![audio, video, second]), None);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn clustered_initial_vod_start_primes_a_cold_native_fel_head() {
    use plurx_core::{
        domain::{DolbyVisionFacts, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult},
        store::{LibraryStore, MediaStore, SettingsStore, ViewSource},
    };
    let directory = crate::test_tempdir().expect("cold native start");
    let store = Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let library = store
        .create_library(&NewLibrary {
            name: "native-fel".into(),
            kind: LibraryKind::Movies,
            paths: vec![directory.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "cold native FEL".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let missing = directory.path().join("source-unavailable.mkv");
    let file_id = store
        .upsert_file(
            item,
            missing.to_str().expect("path"),
            100,
            1,
            &ProbeResult {
                video_codec: Some("hevc".into()),
                dolby_vision: DolbyVisionFacts {
                    profile: Some(7),
                    rpu_present: Some(true),
                    el_present: Some(true),
                    ..Default::default()
                },
                raw_json: Some("{}".into()),
                ..Default::default()
            },
        )
        .await
        .expect("file facts");
    store
        .put_setting(keys::DV_FEL_REENCODE, "1")
        .await
        .expect("enable FEL processing");
    let manager = TranscodeManager::new(
        store.clone(),
        directory.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let snapshot = store
        .playback_planning_snapshot(file_id, &QUALITY_PLANNING_KEYS)
        .await
        .expect("planning")
        .expect("file");
    let plan = crate::transcode::start_plan::StartPlan::new(snapshot, ViewSource::Authority);
    let mut req = ready_native_fel_request();
    req.file_id = file_id;
    req.request_id = Some(uuid::Uuid::new_v4().to_string());
    let recovery = SessionRecoveryIdentity {
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 },
        incarnation_id: uuid::Uuid::new_v4().to_string(),
        recovery_epoch: uuid::Uuid::new_v4().to_string(),
    };
    assert!(!manager.native_fel_head_is_target(file_id));
    let result = manager
        .create_cluster_session(
            &req,
            &recovery,
            "viewer",
            tokio::time::Instant::now() + Duration::from_secs(5),
            manager.serving_authority.state().loss_generation,
            Some(&plan),
        )
        .await;
    assert!(
        result.is_err(),
        "the ordinary source in this fixture is unavailable"
    );
    assert!(manager.native_fel_head_is_target(file_id));
}

#[test]
fn prepared_bootstrap_purpose_refuses_voluntary_upward_foreign_and_missing_decoder() {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    let route = crate::media_sessions::takeover_eligible_route(
        "bootstrap",
        "00000000-0000-4000-8000-0000000000a1",
    );
    let mut manual: crate::media_sessions::RemoteStartRequest =
        serde_json::from_str(&route.recipe_json).expect("durable fixture");
    manual.request.presentation = Presentation::Vod;
    manual.request.automatic = false;
    manual.request.kind = SessionKind::Transcode { height: 720 };
    manual.candidate_id = None;
    let caps = serde_json::from_value(serde_json::json!({"v":2,"video":[{"codec":"h264","present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls"]})).expect("actual caps shape");
    manual.decoder_caps = Some(
        crate::playback_control::DecoderCapsSnapshot::from_device_caps(&caps, 1)
            .expect("usable decoder snapshot"),
    );
    let digest = [42; 32];
    let mut automatic = manual.clone();
    automatic.request.automatic = true;
    automatic.candidate_id = Some(CandidateId::for_recipe_digest(digest));
    automatic.candidate_catalog = Some(crate::media_sessions::CandidateCatalogContext {
        caps,
        candidate: QualityCandidate {
            processed_dv: false,
            id: CandidateId::for_recipe_digest(digest),
            recipe_digest: digest,
            route: CandidateRoute::Encode,
            normalized_geometry: false,
            width: 1280,
            height: 720,
            target_height: 720,
            planned_codec: None,
            average_bps: None,
            peak_bps: None,
            grade: OutputGrade::Sdr,
            decoder_compatible: true,
            complete_cache: false,
            sustainable: true,
        },
        binding: crate::media_pool::PlanningBinding {
            generation: 1,
            source_digest: "0".repeat(64),
        },
        catalog_query: None,
    });
    assert!(
        prepared_manual_auto_bootstrap(&manual, &automatic),
        "bounded canonical transition is a bootstrap"
    );
    assert!(
        !prepared_manual_auto_bootstrap(&automatic, &automatic),
        "an already automatic incumbent cannot grant voluntary handoff"
    );
    let mut changed = automatic.clone();
    changed.request.kind = SessionKind::Transcode { height: 1080 };
    changed
        .candidate_catalog
        .as_mut()
        .expect("catalog")
        .candidate
        .height = 1080;
    assert!(
        !prepared_manual_auto_bootstrap(&manual, &changed),
        "upward proposal needs its own capacity"
    );
    changed = automatic.clone();
    changed.principal =
        plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 987 };
    assert!(
        !prepared_manual_auto_bootstrap(&manual, &changed),
        "foreign principal cannot borrow an incumbent permit"
    );
    changed = automatic.clone();
    changed.request.playback_id.push_str("-other");
    assert!(
        !prepared_manual_auto_bootstrap(&manual, &changed),
        "another playback is unrelated"
    );
    changed = automatic.clone();
    changed.request.file_id += 1;
    assert!(
        !prepared_manual_auto_bootstrap(&manual, &changed),
        "different source is unrelated"
    );
    let mut no_decoder = manual.clone();
    no_decoder.decoder_caps = None;
    assert!(
        !prepared_manual_auto_bootstrap(&no_decoder, &automatic),
        "legacy metadata is not decoder authority"
    );
    changed = automatic.clone();
    changed.candidate_id = None;
    assert!(
        !prepared_manual_auto_bootstrap(&manual, &changed),
        "catalog presence alone cannot bind canonical output"
    );
    changed = automatic;
    changed
        .candidate_catalog
        .as_mut()
        .expect("catalog")
        .candidate
        .recipe_digest = [24; 32];
    assert!(
        !prepared_manual_auto_bootstrap(&manual, &changed),
        "wrong canonical identity never grants handoff"
    );
}

#[test]
fn cached_recovery_purpose_requires_downward_auto_identity_grade_and_decoder() {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    let route = crate::media_sessions::takeover_eligible_route(
        "bootstrap",
        "00000000-0000-4000-8000-0000000000a1",
    );
    let mut manual: crate::media_sessions::RemoteStartRequest =
        serde_json::from_str(&route.recipe_json).expect("durable fixture");
    manual.request.presentation = Presentation::Vod;
    manual.request.automatic = false;
    manual.request.kind = SessionKind::Transcode { height: 720 };
    manual.candidate_id = None;
    let caps = serde_json::from_value(serde_json::json!({"v":2,"video":[{"codec":"h264","present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls"]})).expect("actual caps shape");
    manual.decoder_caps = Some(
        crate::playback_control::DecoderCapsSnapshot::from_device_caps(&caps, 1)
            .expect("usable decoder snapshot"),
    );
    let digest = [42; 32];
    let mut automatic = manual.clone();
    automatic.request.automatic = true;
    automatic.candidate_id = Some(CandidateId::for_recipe_digest(digest));
    automatic.candidate_catalog = Some(crate::media_sessions::CandidateCatalogContext {
        caps,
        candidate: QualityCandidate {
            processed_dv: false,
            id: CandidateId::for_recipe_digest(digest),
            recipe_digest: digest,
            route: CandidateRoute::Encode,
            normalized_geometry: false,
            width: 1280,
            height: 720,
            target_height: 720,
            planned_codec: None,
            average_bps: None,
            peak_bps: None,
            grade: OutputGrade::Sdr,
            decoder_compatible: true,
            complete_cache: false,
            sustainable: true,
        },
        binding: crate::media_pool::PlanningBinding {
            generation: 1,
            source_digest: "0".repeat(64),
        },
        catalog_query: None,
    });
    let mut incumbent = automatic.clone();
    incumbent.request.kind = SessionKind::Transcode { height: 1080 };
    incumbent
        .candidate_catalog
        .as_mut()
        .expect("catalog")
        .candidate
        .height = 1080;
    assert!(
        prepared_cached_recovery_recipe_matches(&incumbent, &automatic),
        "an already Auto incumbent may recover to its exact lower candidate"
    );
    assert!(
        prepared_cached_recovery_recipe_matches(&manual, &automatic),
        "the separately validated manual bootstrap keeps its existing purpose"
    );
    assert!(
        !prepared_cached_recovery_recipe_matches(&automatic, &automatic),
        "a same-rung voluntary retry is not pressure recovery"
    );
    assert!(!prepared_cached_recovery_recipe_matches(
        &automatic, &incumbent
    ));
    let mut changed = automatic.clone();
    changed.request.hdr10 = !incumbent.request.hdr10;
    assert!(!prepared_cached_recovery_recipe_matches(
        &incumbent, &changed
    ));
    changed = automatic.clone();
    changed.decoder_caps = None;
    assert!(!prepared_cached_recovery_recipe_matches(
        &incumbent, &changed
    ));
    // Create stamps its own revision while control numbers decoder
    // observations independently; only the constraints decide.
    changed = automatic.clone();
    changed.decoder_caps.as_mut().expect("decoder").revision = 5;
    assert!(
        prepared_cached_recovery_recipe_matches(&incumbent, &changed),
        "a revision from another numbering domain is the same decoder"
    );
    changed = automatic.clone();
    changed
        .decoder_caps
        .as_mut()
        .expect("decoder")
        .video
        .clear();
    assert!(
        !prepared_cached_recovery_recipe_matches(&incumbent, &changed),
        "changed decoder constraints are a different decoder"
    );
    changed = automatic.clone();
    changed
        .candidate_catalog
        .as_mut()
        .expect("catalog")
        .candidate
        .decoder_compatible = false;
    assert!(!prepared_cached_recovery_recipe_matches(
        &incumbent, &changed
    ));
    changed = automatic.clone();
    changed
        .candidate_catalog
        .as_mut()
        .expect("catalog")
        .candidate
        .recipe_digest = [24; 32];
    assert!(!prepared_cached_recovery_recipe_matches(
        &incumbent, &changed
    ));
    changed = automatic.clone();
    changed.request.playback_id = "foreign-playback".into();
    assert!(!prepared_cached_recovery_recipe_matches(
        &incumbent, &changed
    ));
    changed = automatic.clone();
    changed.principal =
        plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 987 };
    assert!(!prepared_cached_recovery_recipe_matches(
        &incumbent, &changed
    ));
}

#[cfg(feature = "test-support")]
pub async fn assert_cached_output_attachment_enqueue_for_test(
    make_source_authority: impl FnOnce(
        Arc<dyn Store>,
        crate::dirs::Dirs,
    ) -> Arc<dyn crate::media_pool::QualityCatalogServices>,
) {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    let (_temp, serve, facts, _) =
        crate::vodserve::retained::test_post_attachment_output_facts().await;
    assert!(facts.response_owner.retained_output_facts().is_some());
    let work_root = crate::test_tempdir().expect("enqueue work root");
    let manager = TranscodeManager::new(
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store")),
        work_root.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_cache(
        work_root.path().join("cache"),
        "fixture-build".into(),
        "fixture".into(),
    );
    let mut receiver = manager
        .output_enqueue
        .receiver
        .lock()
        .expect("queue owner")
        .take()
        .expect("actual bounded enqueue receiver");
    let digest = [42; 32];
    let candidate = QualityCandidate {
        processed_dv: false,
        id: CandidateId::for_recipe_digest(digest),
        recipe_digest: digest,
        route: CandidateRoute::Remux,
        normalized_geometry: false,
        width: 1280,
        height: 720,
        target_height: 720,
        planned_codec: None,
        average_bps: None,
        peak_bps: None,
        grade: OutputGrade::Sdr,
        decoder_compatible: true,
        complete_cache: true,
        sustainable: true,
    };
    let mut request = SessionRequest {
        subtitle_burn_pq: false,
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
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        candidate_context: Some(Box::new(TranscodeManager::candidate_context(&candidate))),
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        control_sequence: None,
        file_id: facts.file.id,
        playback_id: "enqueue-fixture".into(),
        request_id: None,
        automatic: true,
        previous_session_id: None,
        reopen_reason: None,
        kind: SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        },
        start_seconds: 0.0,
        audio_index: None,
        audio_delivery: None,
        audio_claim: None,
        subtitle_burn: None,
        audio_offset_ms: 0,
        hdr10: false,
        presentation: Presentation::Vod,
        block_budget_secs: None,
        transport: None,
    };
    let context = request
        .candidate_context
        .as_mut()
        .expect("canonical context");
    context.canonical_caps = Some(serde_json::from_value(serde_json::json!({"v":2,"video":[{"codec":"h264","present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls"]})).expect("caps"));
    context.planning_binding = Some(crate::media_pool::PlanningBinding::from_snapshot(
        &plurx_core::store::PlaybackPlanningSnapshot {
            file: facts.file.clone(),
            probe_json: None,
            settings: Default::default(),
            capacity: plurx_core::store::PlanningCapacity::unverified(&Default::default()),
            generation: 1,
            item_title: None,
        },
    ));
    let make_work = |session_id: &str| OutputEnqueue {
        request: request.clone(),
        file: facts.file.clone(),
        settings: crate::vodserve::VodSettings {
            working_set_bytes: 8 << 30,
            completed_cache_bytes: 4 << 30,
            block_budget: Duration::from_secs(30),
            materialize_budget: Duration::from_secs(30),
            blocked_get_cap: 100,
            hevc_unverified_copy: false,
            live_recovery: true,
            output_preparation: crate::vodserve::OutputPreparation::CopyAndEncoded,
            output_budget_bytes: 4 << 30,
            source_burst_secs: crate::transcode::HLS_BURST_SECS_DEFAULT,
        },
        encoding: None,
        session_id: session_id.into(),
        queued_at: Instant::now(),
    };
    manager.hand_off_output_enqueue(make_work("cached"), Some(&facts.response_owner));
    assert!(
        matches!(
            receiver.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ),
        "a verified actual cached response publishes no duplicate preparation"
    );
    // The same eligible candidate without actual retained attachment still
    // reaches the real owned worker hand-off, regardless of catalog hints.
    manager.hand_off_output_enqueue(make_work("cold"), None);
    let cold = receiver
        .try_recv()
        .expect("cold candidate offered to worker");
    assert_eq!(cold.session_id, "cold");
    assert_eq!(
        cold.request
            .candidate_context
            .as_ref()
            .expect("candidate")
            .candidate_id,
        candidate.id
    );
    assert_eq!(cold.file.id, facts.file.id);
    assert!(cold.settings.output_preparation.admits(false));
    manager.hand_off_output_enqueue(make_work("rolling-no-facts"), None);
    assert_eq!(
        receiver
            .try_recv()
            .expect("no-artifact fallback still offered")
            .session_id,
        "rolling-no-facts"
    );
    let source_authority = make_source_authority(
        Arc::clone(&manager.store),
        crate::dirs::Dirs {
            artwork: work_root.path().join("artwork"),
            transcode: work_root.path().join("transcode"),
            cache: work_root.path().join("cache"),
            subs: work_root.path().join("subs"),
            runtime_cache: work_root.path().join("runtime"),
            renditions: work_root.path().join("renditions"),
        },
    );
    let owner = PreparedVodOwner {
        node_id: "fixture".into(),
        source_authority: Some(source_authority),
    };
    manager.hand_off_prepared_output_enqueue(
        make_work("prepared-cached"),
        &owner,
        &facts.response_owner,
    );
    assert!(
        receiver.try_recv().is_err(),
        "actual retained output skips duplicate prepared publication"
    );
    crate::vodserve::retained::test_make_attachment_uncaptured(
        &serve,
        "00000000-0000-4000-8000-00000000cace",
    )
    .await;
    let cold_facts = serve
        .hls_facts("00000000-0000-4000-8000-00000000cace")
        .await
        .expect("cold actual attachment");
    assert!(cold_facts.response_owner.retained_output_facts().is_none());
    let mut cold_work = make_work("prepared-cold");
    let cold_candidate = &mut cold_work
        .request
        .candidate_context
        .as_mut()
        .expect("canonical context")
        .selected_candidate;
    cold_candidate.complete_cache = false;
    cold_candidate.sustainable = false;
    assert!(
        !cold_candidate.playable(),
        "unknown producer capacity is not negative source/recipe authority"
    );
    // The viewer's per-playback opt-out wins over every eligibility fact
    // above: the same prepared hand-off with `retain_output: Some(false)`
    // publishes nothing.
    let mut declined = make_work("prepared-declined");
    declined.request.retain_output = Some(false);
    let declined_candidate = &mut declined
        .request
        .candidate_context
        .as_mut()
        .expect("canonical context")
        .selected_candidate;
    declined_candidate.complete_cache = false;
    declined_candidate.sustainable = false;
    manager.hand_off_prepared_output_enqueue(declined, &owner, &cold_facts.response_owner);
    assert!(
        receiver.try_recv().is_err(),
        "a playback that turned output retention off queues no preparation"
    );
    manager.hand_off_prepared_output_enqueue(cold_work, &owner, &cold_facts.response_owner);
    let prepared = receiver
        .try_recv()
        .expect("local first canonical preparation reaches owned publication worker");
    assert_eq!(prepared.session_id, "prepared-cold");
    assert_eq!(
        prepared
            .request
            .candidate_context
            .as_ref()
            .expect("binding")
            .owner_node_id
            .as_deref(),
        Some("fixture")
    );
    assert!(
        !prepared
            .request
            .candidate_context
            .as_ref()
            .expect("queued candidate")
            .selected_candidate
            .playable(),
        "cold output is queued without inventing measured production"
    );
    assert!(
        request
            .candidate_context
            .as_ref()
            .expect("incumbent binding")
            .owner_node_id
            .is_none(),
        "queue-only binding cannot change the attachment's retained reuse authority"
    );
    let mut invalid_decoder = make_work("invalid-decoder");
    invalid_decoder
        .request
        .candidate_context
        .as_mut()
        .expect("context")
        .selected_candidate
        .decoder_compatible = false;
    manager.hand_off_prepared_output_enqueue(invalid_decoder, &owner, &cold_facts.response_owner);
    let mut invalid_identity = make_work("invalid-identity");
    invalid_identity
        .request
        .candidate_context
        .as_mut()
        .expect("context")
        .selected_candidate
        .recipe_digest = [99; 32];
    manager.hand_off_prepared_output_enqueue(invalid_identity, &owner, &cold_facts.response_owner);
    let foreign_owner = PreparedVodOwner {
        node_id: "foreign".into(),
        source_authority: owner.source_authority.clone(),
    };
    manager.hand_off_prepared_output_enqueue(
        make_work("foreign"),
        &foreign_owner,
        &cold_facts.response_owner,
    );
    let missing_authority = PreparedVodOwner {
        node_id: "fixture".into(),
        source_authority: None,
    };
    manager.hand_off_prepared_output_enqueue(
        make_work("unproven"),
        &missing_authority,
        &cold_facts.response_owner,
    );
    let mut disabled = make_work("disabled");
    disabled.settings.output_preparation = crate::vodserve::OutputPreparation::Off;
    manager.hand_off_prepared_output_enqueue(disabled, &owner, &cold_facts.response_owner);
    let mut split = make_work("split");
    split.request.candidate_context = None;
    manager.hand_off_prepared_output_enqueue(split, &owner, &cold_facts.response_owner);
    assert!(
        receiver.try_recv().is_err(),
        "foreign/unproven/disabled/unattributed work never publishes"
    );
}

/// The peer fences its seal on the predecessor epoch the preparation was
/// admitted under. Binding it to whatever epoch the predecessor holds when
/// the peer reads it let a peer seal (and attach) for a successor whose
/// predecessor had been taken over since staging; only the origin's second
/// seal and the commit CAS caught it, after the work was done.
#[tokio::test]
async fn first_preparation_fences_the_admitted_predecessor_epoch_not_its_current_one() {
    use plurx_core::store::{MediaSessionStore, UserStore};
    let (_temp, serve, _, actual_request) =
        crate::vodserve::retained::test_post_attachment_output_facts().await;
    let id = "00000000-0000-4000-8000-00000000cace";
    let initial_facts = serve.hls_facts(id).await.expect("actual current choice");
    let store = Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("capture store"));
    let user = store
        .create_user("capture", "hash", false)
        .await
        .expect("user");
    let principal =
        plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id };
    let now = crate::media_sessions::unix_ms();
    let predecessor = uuid::Uuid::new_v4().to_string();
    let activation = plurx_core::domain::MediaSessionActivation {
        incarnation_id: predecessor.clone(),
        session_id: uuid::Uuid::new_v4().to_string(),
        principal: principal.clone(),
        playback_id: "first-capture".into(),
        recovery_epoch: "capture-epoch".into(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: true,
        request_id: None,
        request_fingerprint: "a".repeat(64),
        owner_node_id: "node".into(),
        recipe_json: "{}".into(),
        response_json: "{}".into(),
        publication_ready_at_ms: plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms: now,
        lease_expires_at_ms: now + 60_000,
        expected_desired_revision: None,
    };
    assert!(store
        .activate_media_session(&activation)
        .await
        .expect("predecessor")
        .is_some());
    // Published, as a playing predecessor is: only then can it be taken over.
    store
        .settle_media_session_activation(
            &activation,
            plurx_core::domain::MediaSessionActivationSettlement::Confirm {
                publication_ready_at_ms: 0,
            },
            now,
        )
        .await
        .expect("confirm predecessor")
        .expect("predecessor confirmed");
    let incarnation = uuid::Uuid::new_v4().to_string();
    let fixture = crate::media_sessions::takeover_eligible_route(id, &incarnation);
    let mut recipe: crate::media_sessions::RemoteStartRequest =
        serde_json::from_str(&fixture.recipe_json).expect("typed recipe");
    recipe.principal = principal.clone();
    recipe.retained_output_receiver = Some(1);
    recipe.retained_output = None;
    recipe.request = actual_request;
    recipe.request.request_id = Some(incarnation.clone());
    assert_eq!(recipe.request.start_seconds, 70.841);
    serve.mark_prepared_incarnation(id, &incarnation).await;
    let recipe_json = serde_json::to_string(&recipe).expect("recipe");
    let preparation = plurx_core::domain::MediaSessionPreparation {
        quality_cancellation_key: None,
        incarnation_id: incarnation.clone(),
        session_id: id.into(),
        principal: principal.clone(),
        playback_id: "first-capture".into(),
        expected_predecessor_incarnation_id: predecessor.clone(),
        expected_predecessor_owner_node_id: "node".into(),
        expected_predecessor_owner_epoch: 1,
        request_fingerprint: "b".repeat(64),
        owner_node_id: "node".into(),
        recipe_json: recipe_json.clone(),
        response_json: r#"{"prepared_output_capture_pending":true}"#.into(),
        media_origin_ms: 0,
        now_ms: now,
        expected_desired_revision: None,
        deadline_ms: now + 30_000,
    };
    assert!(store
        .prepare_media_session(&preparation)
        .await
        .expect("reserve")
        .is_some());
    let work = crate::test_tempdir().expect("capture work");
    let mut manager = TranscodeManager::new(
        store.clone(),
        work.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    manager.vod = Arc::clone(&serve);
    let manager = Arc::new(manager);
    // The predecessor's lease lapses and a survivor takes it over: same
    // incarnation, owner epoch 2. The staged successor is still reserved.
    let taken_at = now + 60_001;
    let adopted = store
        .claim_media_session_takeover(&plurx_core::domain::MediaSessionTakeover {
            incarnation_id: predecessor.clone(),
            expected_owner_node_id: "node".into(),
            expected_owner_epoch: 1,
            next_owner_node_id: "survivor".into(),
            now_ms: taken_at,
            lease_expires_at_ms: taken_at + 120_000,
        })
        .await
        .expect("takeover CAS")
        .expect("survivor owns the predecessor");
    assert_eq!(adopted.owner_epoch, 2);
    assert!(store
        .staged_media_session_for_playback(&principal, "first-capture")
        .await
        .expect("ledger")
        .is_some());
    let deadline = Instant::now() + Duration::from_secs(5);
    assert!(
        !manager
            .vod_prepare_first_before(
                &recipe_json,
                id,
                user.id,
                PreparedVodOwner {
                    node_id: "node".into(),
                    source_authority: None
                },
                manager.session_adoption_token(id).expect("adoption"),
                Some(preparation.expected_predecessor_owner_epoch),
                deadline
            )
            .await,
        "a successor admitted under predecessor epoch 1 cannot be sealed under epoch 2"
    );
    let route = store
        .media_session_route_by_incarnation(&incarnation)
        .await
        .expect("read")
        .expect("reserved");
    assert_eq!(
        route.response_json, preparation.response_json,
        "the reservation is still pending: nothing was sealed"
    );
    assert!(
        serve
            .response_status_owner_is_current(id, &initial_facts.response_owner)
            .await,
        "the existing attachment is untouched"
    );
    // An older origin sends no epoch; the peer keeps its previous fence.
    assert!(
        manager
            .vod_prepare_first_before(
                &recipe_json,
                id,
                user.id,
                PreparedVodOwner {
                    node_id: "node".into(),
                    source_authority: None
                },
                manager.session_adoption_token(id).expect("legacy adoption"),
                None,
                deadline
            )
            .await,
        "without the field the seal binds the predecessor's current epoch"
    );
}

#[cfg(feature = "test-support")]
pub async fn assert_first_preparation_seals_actual_choice_for_test<Prepare, Reply>(
    make_prepare: impl Fn(Arc<dyn Store>, Arc<TranscodeManager>) -> Prepare,
    takeover_eligible_route: impl Fn(&str, &str) -> plurx_core::domain::MediaSessionRoute,
) where
    Prepare: FnOnce(axum::body::Bytes) -> Reply,
    Reply: std::future::Future<Output = axum::response::Response>,
{
    use plurx_core::store::{MediaSessionStore, UserStore};
    for absence in [false, true] {
        let (_temp, serve, _, actual_request) =
            crate::vodserve::retained::test_post_attachment_output_facts().await;
        let id = "00000000-0000-4000-8000-00000000cace";
        if absence {
            crate::vodserve::retained::test_make_attachment_uncaptured(&serve, id).await;
        }
        let initial_facts = serve.hls_facts(id).await.expect("actual current choice");
        let store =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("capture store"));
        let user = store
            .create_user("capture", "hash", false)
            .await
            .expect("user");
        let principal =
            plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id };
        let now = crate::media_sessions::unix_ms();
        let predecessor = uuid::Uuid::new_v4().to_string();
        let activation = plurx_core::domain::MediaSessionActivation {
            incarnation_id: predecessor.clone(),
            session_id: uuid::Uuid::new_v4().to_string(),
            principal: principal.clone(),
            playback_id: "first-capture".into(),
            recovery_epoch: "capture-epoch".into(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: true,
            request_id: None,
            request_fingerprint: "a".repeat(64),
            owner_node_id: "node".into(),
            recipe_json: "{}".into(),
            response_json: "{}".into(),
            publication_ready_at_ms: plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
            media_origin_ms: 0,
            now_ms: now,
            lease_expires_at_ms: now + 60_000,
            expected_desired_revision: None,
        };
        assert!(store
            .activate_media_session(&activation)
            .await
            .expect("predecessor")
            .is_some());
        let incarnation = uuid::Uuid::new_v4().to_string();
        let fixture = takeover_eligible_route(id, &incarnation);
        let mut recipe: crate::media_sessions::RemoteStartRequest =
            serde_json::from_str(&fixture.recipe_json).expect("typed recipe");
        recipe.principal = principal.clone();
        recipe.retained_output_receiver = Some(1);
        recipe.retained_output = None;
        recipe.request = actual_request;
        recipe.request.request_id = Some(incarnation.clone());
        assert_eq!(recipe.request.start_seconds, 70.841);
        serve.mark_prepared_incarnation(id, &incarnation).await;
        let recipe_json = serde_json::to_string(&recipe).expect("recipe");
        let preparation = plurx_core::domain::MediaSessionPreparation {
            quality_cancellation_key: None,
            incarnation_id: incarnation.clone(),
            session_id: id.into(),
            principal: principal.clone(),
            playback_id: "first-capture".into(),
            expected_predecessor_incarnation_id: predecessor.clone(),
            expected_predecessor_owner_node_id: "node".into(),
            expected_predecessor_owner_epoch: 1,
            request_fingerprint: "b".repeat(64),
            owner_node_id: "node".into(),
            recipe_json: recipe_json.clone(),
            response_json: r#"{"prepared_output_capture_pending":true}"#.into(),
            media_origin_ms: 0,
            now_ms: now,
            expected_desired_revision: None,
            deadline_ms: now + 30_000,
        };
        assert!(store
            .prepare_media_session(&preparation)
            .await
            .expect("reserve")
            .is_some());
        let work = crate::test_tempdir().expect("capture work");
        let mut manager = TranscodeManager::new(
            store.clone(),
            work.path().to_path_buf(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        manager.vod = Arc::clone(&serve);
        let manager = Arc::new(manager);
        let prepare = make_prepare(store.clone(), Arc::clone(&manager));
        let deadline = Instant::now() + Duration::from_secs(5);
        // An old peer can return 204 without changing this actual reserved
        // row. That reply must never expose the pending successor.
        let stub_peer_reply = axum::http::StatusCode::NO_CONTENT;
        assert!(
            !manager
                .prepared_prime_is_ready(
                    &preparation,
                    stub_peer_reply == axum::http::StatusCode::NO_CONTENT
                )
                .await,
            "204 with durable pending capture is refused"
        );
        let prepare_request = crate::media_sessions::RemotePrepareRequest {
            protocol_version: crate::media_pool::PROTOCOL_VERSION,
            incarnation_id: incarnation.clone(),
            session_id: id.into(),
            principal: principal.clone(),
            expected_owner_epoch: 1,
            expected_predecessor_owner_epoch: None,
        };
        let response = prepare(axum::body::Bytes::from(
            serde_json::to_vec(&prepare_request).expect("remote preparation"),
        ))
        .await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::NO_CONTENT,
            "remote success waits for actual durable capture"
        );
        assert!(
            manager.prepared_prime_is_ready(&preparation, true).await,
            "local and remote activation wait for the exact durable seal"
        );
        assert!(!manager.prepared_prime_is_ready(&preparation, false).await);
        let sealed = store
            .media_session_route_by_incarnation(&incarnation)
            .await
            .expect("read")
            .expect("sealed");
        let durable: crate::media_sessions::RemoteStartRequest =
            serde_json::from_str(&sealed.recipe_json).expect("sealed typed recipe");
        assert_eq!(
            durable.retained_output,
            initial_facts.response_owner.retained_output_facts()
        );
        assert_eq!(
            durable.retained_output.is_none(),
            absence,
            "actual private choice, never advisory promotion"
        );
        assert!(
            manager
                .vod_prepare_first_before(
                    &recipe_json,
                    id,
                    user.id,
                    PreparedVodOwner {
                        node_id: "node".into(),
                        source_authority: None
                    },
                    manager.session_adoption_token(id).expect("repeat adoption"),
                    None,
                    deadline
                )
                .await
        );
        assert!(
            serve
                .response_status_owner_is_current(id, &initial_facts.response_owner)
                .await,
            "repeat leaves actual private attachment unchanged"
        );
        assert_eq!(
            store
                .media_session_route_by_incarnation(&incarnation)
                .await
                .expect("read")
                .expect("same"),
            sealed
        );
        let mut changed_request = recipe.clone();
        changed_request.request.start_seconds += 1.0;
        let changed_recipe = serde_json::to_string(&changed_request).expect("changed request");
        assert!(
            !manager
                .vod_prepare_first_before(
                    &changed_recipe,
                    id,
                    user.id,
                    PreparedVodOwner {
                        node_id: "node".into(),
                        source_authority: None
                    },
                    manager
                        .session_adoption_token(id)
                        .expect("changed request adoption"),
                    None,
                    deadline
                )
                .await,
            "same incarnation cannot replay a different nonretained recipe"
        );
        let mut changed_receipt = durable.clone();
        changed_receipt.retained_output = Some(RetainedOutputFacts {
            artifact_id: uuid::Uuid::new_v4().to_string(),
            output_identity: "ab".repeat(32),
            average_bps: 8000,
            peak_bps: 12000,
        });
        let changed_receipt = serde_json::to_string(&changed_receipt).expect("changed receipt");
        assert!(
            !manager
                .vod_prepare_first_before(
                    &changed_receipt,
                    id,
                    user.id,
                    PreparedVodOwner {
                        node_id: "node".into(),
                        source_authority: None
                    },
                    manager
                        .session_adoption_token(id)
                        .expect("changed receipt adoption"),
                    None,
                    deadline
                )
                .await
        );
        // This is the same owner wrapper invoked by local and authenticated remote
        // PREPARE. A foreign owner cannot return a successful preparation receipt.
        assert!(
            !manager
                .vod_prepare_first_before(
                    &recipe_json,
                    id,
                    user.id,
                    PreparedVodOwner {
                        node_id: "foreign".into(),
                        source_authority: None
                    },
                    manager
                        .session_adoption_token(id)
                        .expect("foreign adoption"),
                    None,
                    deadline
                )
                .await
        );
        assert!(
            serve
                .response_status_owner_is_current(id, &initial_facts.response_owner)
                .await
        );
        if let Some(expected) = durable.retained_output.as_ref() {
            crate::vodserve::retained::test_assert_sealed_cached_delivery(&serve, id, expected)
                .await;
        }
        let committed = store
            .commit_media_session_preparation(
                &principal,
                "first-capture",
                &plurx_core::domain::MediaSessionPreparationCommitRequest {
                    staged_incarnation_id: incarnation.clone(),
                    expected_predecessor_owner_node_id: "node".into(),
                    expected_predecessor_owner_epoch: 1,
                    now_ms: crate::media_sessions::unix_ms(),
                    lease_expires_at_ms: now + 60_000,
                    control_receipt: None,
                    expected_desired_revision: None,
                },
            )
            .await
            .expect("commit sealed preparation")
            .expect("committed");
        assert_eq!(
            committed.route.recipe_json, sealed.recipe_json,
            "handoff keeps captured recipe"
        );
        if let Some(expected) = durable.retained_output.as_ref() {
            crate::vodserve::retained::test_assert_sealed_cached_delivery(&serve, id, expected)
                .await;
        }
        assert!(
            !manager
                .vod_prepare_first_before(
                    &recipe_json,
                    id,
                    user.id,
                    PreparedVodOwner {
                        node_id: "node".into(),
                        source_authority: None
                    },
                    manager
                        .session_adoption_token(id)
                        .expect("published adoption"),
                    None,
                    deadline
                )
                .await,
            "published route cannot perform first capture"
        );
        assert!(
            serve
                .response_status_owner_is_current(id, &initial_facts.response_owner)
                .await,
            "refused published repeat cannot kill serving owner"
        );
        serve.end_for_owner(id, &initial_facts.response_owner).await;
    }
}

#[test]
fn idempotent_recovery_preserves_captured_absence_and_exact_artifact_identity() {
    use crate::vodserve::RetainedOutputCapture;
    let original = RetainedOutputFacts {
        artifact_id: uuid::Uuid::new_v4().to_string(),
        output_identity: "ab".repeat(32),
        average_bps: 8000,
        peak_bps: 12000,
    };
    let mut other = original.clone();
    other.artifact_id = uuid::Uuid::new_v4().to_string();
    assert!(recovered_retained_output_matches(
        &RetainedOutputCapture::Restore(None),
        None,
        None
    ));
    assert!(!recovered_retained_output_matches(
        &RetainedOutputCapture::Restore(None),
        None,
        Some(&original)
    ));
    assert!(!recovered_retained_output_matches(
        &RetainedOutputCapture::Restore(Some(original.clone())),
        None,
        None
    ));
    assert!(recovered_retained_output_matches(
        &RetainedOutputCapture::Restore(Some(original.clone())),
        None,
        Some(&original)
    ));
    assert!(!recovered_retained_output_matches(
        &RetainedOutputCapture::Restore(Some(original.clone())),
        None,
        Some(&other)
    ));
    assert!(!recovered_retained_output_matches(
        &RetainedOutputCapture::ReceiverUnavailable,
        None,
        Some(&original)
    ));
    assert!(
        recovered_retained_output_matches(&RetainedOutputCapture::New, None, Some(&original)),
        "new capable replay reads the incumbent without changing it"
    );
    assert!(
        !recovered_retained_output_matches(&RetainedOutputCapture::New, Some(&original), None),
        "a measured selection cannot silently downgrade to old captured None"
    );
    assert!(!recovered_retained_output_matches(
        &RetainedOutputCapture::New,
        Some(&original),
        Some(&other)
    ));
    assert!(recovered_retained_output_matches(
        &RetainedOutputCapture::New,
        Some(&original),
        Some(&original)
    ));
}
