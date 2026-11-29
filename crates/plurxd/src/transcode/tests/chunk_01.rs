use super::*;

#[tokio::test]
async fn a05_real_rolling_staged_observation_is_not_commit_authority_and_refuses_retirement() {
    let base = crate::test_tempdir().expect("base");
    let session_id = uuid::Uuid::new_v4().to_string();
    let generation = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(base.path(), &session_id).await;
    activate_control_route(
        fixture.store.as_ref(),
        &session_id,
        &generation,
        &fixture.state.node_id,
    )
    .await;

    let mut snapshot = crate::playback_control::PlaybackDemandSnapshot::test_default(
        crate::playback_control::ClientPlatform::Web,
    );
    snapshot.request_fingerprint = Some("origin".into());
    let desired = snapshot.selection.desired().digest();
    let client = uuid::Uuid::new_v4().to_string();

    let accepted = fixture
        .state
        .transcode
        .hls_session_control(crate::playback_control::LocalControlRequest {
            session_id: &session_id,
            generation: &generation,
            owner_node_id: &fixture.state.node_id,
            owner_epoch: 1,
            client_instance_id: &client,
            sequence: 1,
            snapshot,
            prepared_successor: crate::playback_control::PreparedSuccessorObservation::NotRequested,
        })
        .await
        .expect("rolling worker")
        .expect("accepted");
    assert_eq!(
        accepted.disposition,
        crate::playback_control::ControlDisposition::Accepted
    );

    let gate = fixture
        .state
        .transcode
        .session_preparation_gate(&session_id)
        .await
        .expect("real rolling gate");
    let identity = crate::playback_control::AcceptedControlIdentity {
        generation: generation.clone(),
        owner_epoch: 1,
        client_instance_id: client.clone(),
        sequence: 1,
        fingerprint: "origin".into(),
        desired_digest: desired.clone(),
    };
    let proof = gate
        .accepted_observation(identity)
        .await
        .expect("real accepted actor origin");
    let staged = uuid::Uuid::new_v4().to_string();
    let deadline = crate::media_sessions::unix_ms() + 60_000;
    assert!(
        gate.staged_observation_is_current(proof.clone(), staged.clone(), deadline)
            .await
            .is_none(),
        "reservation absent"
    );
    assert!(
        gate.stage_preparation_for_owner(
            staged.clone(),
            generation.clone(),
            deadline,
            1,
            Some(desired)
        )
        .await
    );
    assert!(
        !gate.may_commit_preparation_for_owner(&staged, 1).await,
        "no commit reservation"
    );
    assert!(
        gate.staged_observation_is_current(proof.clone(), staged.clone(), deadline)
            .await
            .is_some(),
        "real Staged is observable before commit"
    );
    assert!(gate.begin_abort_preparation_for_owner(&staged, 1).await);
    assert!(
        gate.staged_observation_is_current(proof.clone(), staged.clone(), deadline)
            .await
            .is_none(),
        "aborting is not observation authority"
    );
    assert!(
        fixture
            .state
            .transcode
            .stop_session(&session_id, "deleted")
            .await
    );
    assert!(
        !gate.observation_is_current(proof).await,
        "retired exact attachment cannot be followed"
    );
}

#[test]
fn metrics_encoder_inventory_has_closed_labels_and_records_successful_starts() {
    let metrics = CodecQualificationMetrics::default();
    metrics.record_encoder(Encoder::Qsv, OutputGrade::Hdr10);
    metrics.record_encoder(Encoder::Qsv, OutputGrade::Hdr10);
    metrics.record_pipeline(Pipeline::DoviPassthrough);
    metrics.record_pipeline(Pipeline::LibplaceboVaapi);
    metrics.record_pipeline(Pipeline::TonemapCuda);
    let rendered = metrics.prometheus(&EncoderCaps {
        qsv: true,
        vaapi: true,
        ..EncoderCaps::default()
    });

    assert_eq!(
        rendered
            .lines()
            .filter(|line| line.starts_with("plurx_encoder_available{"))
            .count(),
        QUALIFICATION_ENCODERS.len()
    );
    assert_eq!(
        rendered
            .lines()
            .filter(|line| line.starts_with("plurx_encoder_sessions_total{"))
            .count(),
        QUALIFICATION_ENCODERS.len() * QUALIFICATION_GRADES.len()
    );
    assert_eq!(
        rendered
            .lines()
            .filter(|line| line.starts_with("plurx_tone_map_pipeline_sessions_total{"))
            .count(),
        QUALIFICATION_PIPELINES.len()
    );
    assert!(rendered
        .contains("plurx_tone_map_pipeline_sessions_total{pipeline=\"libplacebo_vaapi\"} 1\n"));
    assert!(
        rendered.contains("plurx_tone_map_pipeline_sessions_total{pipeline=\"tonemap_cuda\"} 1\n")
    );
    assert!(rendered.contains("plurx_encoder_available{family=\"software\"} 1\n"));
    assert!(rendered.contains("plurx_encoder_available{family=\"qsv\"} 1\n"));
    assert!(rendered.contains("plurx_encoder_available{family=\"nvenc\"} 0\n"));
    assert!(rendered.contains("plurx_encoder_sessions_total{family=\"qsv\",grade=\"hdr10\"} 2\n"));
    assert!(rendered
        .contains("plurx_tone_map_pipeline_sessions_total{pipeline=\"dovi_passthrough\"} 1\n"));
}

/// Re-execution gives the actual process-global warning latch a fresh
/// lifetime without resetting it or racing the other fallback fixtures.
#[test]
fn probe_changed_warns_once_per_process_and_counts_every_fallback() {
    const CHILD: &str = "PLURX_PROBE_CHANGED_WARNING_TEST_CHILD";
    const TEST: &str =
        "transcode::tests::probe_changed_warns_once_per_process_and_counts_every_fallback";
    if std::env::var_os(CHILD).is_none() {
        struct OwnedChild(Option<std::process::Child>);
        impl Drop for OwnedChild {
            fn drop(&mut self) {
                if let Some(child) = self.0.as_mut() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
        let child =
            std::process::Command::new(std::env::current_exe().expect("current test executable"))
                .args(["--exact", TEST, "--nocapture", "--test-threads=1"])
                .env(CHILD, "1")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("start isolated warning fixture");
        let mut owned = OwnedChild(Some(child));
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            let child = owned.0.as_mut().expect("owned child");
            if let Some(status) = child.try_wait().expect("poll warning fixture") {
                let output = owned
                    .0
                    .take()
                    .expect("finished child")
                    .wait_with_output()
                    .expect("read fixture result");
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert!(
                    status.success(),
                    "isolated warning fixture failed: {status}\n{stdout}\n{stderr}"
                );
                assert!(
                    stdout.contains("S13 warning/counter assertions completed"),
                    "the exact child fixture must execute, not silently match zero tests: {stdout}"
                );
                break;
            }
            if std::time::Instant::now() >= deadline {
                child.kill().expect("kill timed-out warning fixture");
                child.wait().expect("reap timed-out warning fixture");
                panic!("isolated warning fixture exceeded 30 seconds");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        return;
    }

    use crate::decode_facts::DecodeFactError;
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::PlanSourceBinding;
    use tracing_subscriber::prelude::*;

    let logs = Arc::new(crate::logbuf::LogBuffer::new(32));
    let subscriber =
        tracing_subscriber::registry().with(crate::logbuf::BufferLayer(Arc::clone(&logs)));
    // All async fixture work stays on this thread so with_default captures
    // the real production event sites, including their actual severity.
    tracing::subscriber::with_default(subscriber, || {
        tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("fixture runtime")
                .block_on(async {
                    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
                    let id = seed_file_at(&store, "/s13/catalog-only.mkv").await;
                    let file = store
                        .get_file(id)
                        .await
                        .expect("file lookup")
                        .expect("file");
                    for calls in [2, 1] {
                        let (manager, _work, _cache) = cached_manager(&store);
                        let options = manager.options_for_tone_map(
                            Encoder::Software,
                            &file,
                            720,
                            0.0,
                            None,
                            None,
                            Some(1),
                            ToneMap::None,
                            OutputGrade::Sdr,
                        );
                        for _ in 0..calls {
                            let plan = manager
                                .resolve_held_movie_plan_facts(
                                    &file,
                                    &options,
                                    Encoder::Software,
                                    Err(DecodeFactError::ProbeChanged),
                                )
                                .await
                                .expect("changed probe still permits catalogue fallback");
                            assert_eq!(plan.source_binding(), PlanSourceBinding::CatalogRow);
                        }
                        assert!(
                            manager
                                .decode_facts
                                .metrics()
                                .prometheus()
                                .contains(&format!(
                            "plurx_decode_plan_fallbacks_total{{reason=\"probe_changed\"}} {calls}\n"
                        )),
                            "every fallback increments its manager's counter"
                        );
                    }
                });
    });
    let entries = logs.tail("trace", 32);
    let warnings: Vec<_> = entries.iter().filter(|entry| entry.message.contains(
            "the configured ffprobe changed on disk after startup; bound facts are refused until plurxd restarts"
        )).collect();
    assert_eq!(
        warnings.len(),
        1,
        "one warning across manager instances: {entries:?}"
    );
    assert_eq!(warnings[0].level, "WARN", "operator warning severity");
    assert_eq!(warnings[0].target, "plurxd::transcode");
    assert!(warnings[0].message.contains("reason=\"probe_changed\""));
    let fallbacks: Vec<_> = entries
        .iter()
        .filter(|entry| {
            entry
                .message
                .contains("bound decoder planning fell back to stored probe facts")
                && entry.message.contains("reason=\"probe_changed\"")
        })
        .collect();
    assert_eq!(
        fallbacks.len(),
        3,
        "repeated fallbacks stay observable: {entries:?}"
    );
    assert!(fallbacks.iter().all(|entry| entry.level == "DEBUG"));
    println!("S13 warning/counter assertions completed");
}

#[tokio::test]
async fn held_plan_fallback_reasons() {
    use crate::decode_facts::{DecodeFactError, DecodePlanFallbackReason};
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::PlanSourceBinding;

    let cases = vec![
        (
            DecodeFactError::Deadline,
            DecodePlanFallbackReason::Deadline,
        ),
        (
            DecodeFactError::Cancelled,
            DecodePlanFallbackReason::Cancelled,
        ),
        (
            DecodeFactError::ProbeChanged,
            DecodePlanFallbackReason::ProbeChanged,
        ),
        (
            DecodeFactError::Spawn("spawn".into()),
            DecodePlanFallbackReason::ProbeFailed,
        ),
        (
            DecodeFactError::MissingPipe,
            DecodePlanFallbackReason::ProbeFailed,
        ),
        (
            DecodeFactError::Read("read".into()),
            DecodePlanFallbackReason::ProbeFailed,
        ),
        (
            DecodeFactError::OversizedOutput,
            DecodePlanFallbackReason::ProbeFailed,
        ),
        (
            DecodeFactError::Failed(Some(1), "failed".into()),
            DecodePlanFallbackReason::ProbeFailed,
        ),
        (
            DecodeFactError::InvalidJson("json".into()),
            DecodePlanFallbackReason::ProbeFailed,
        ),
        (
            DecodeFactError::InvalidFacts("facts".into()),
            DecodePlanFallbackReason::ProbeFailed,
        ),
        (
            DecodeFactError::ProbeIdentity("identity".into()),
            DecodePlanFallbackReason::IdentityIo,
        ),
        (
            DecodeFactError::SourceMetadata("metadata".into()),
            DecodePlanFallbackReason::IdentityIo,
        ),
        (
            DecodeFactError::CacheInvariant,
            DecodePlanFallbackReason::Invariant,
        ),
    ];
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let cases = cases
        .into_iter()
        .chain(std::iter::once((
            DecodeFactError::UnsupportedPlatform,
            DecodePlanFallbackReason::Invariant,
        )))
        .collect::<Vec<_>>();

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let file = store
        .get_file(file_id)
        .await
        .expect("get file")
        .expect("media file");
    for (error, expected) in cases {
        assert_eq!(error.fallback_reason(), expected, "{error}");
        let (manager, _work, _cache) = cached_manager(&store);
        let options = manager.options_for_tone_map(
            Encoder::Software,
            &file,
            720,
            0.0,
            None,
            None,
            Some(1),
            ToneMap::None,
            OutputGrade::Sdr,
        );
        let plan = manager
            .resolve_held_movie_plan_facts(&file, &options, Encoder::Software, Err(error))
            .await
            .expect("every non-source-change failure keeps the catalog fallback");
        assert_eq!(plan.source_binding(), PlanSourceBinding::CatalogRow);
        assert!(
            manager
                .decode_facts
                .metrics()
                .prometheus()
                .contains(&format!(
                    "plurx_decode_plan_fallbacks_total{{reason=\"{}\"}} 1",
                    expected.label()
                )),
            "the real fallback disposition records {}",
            expected.label()
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn source_change_refuses_bound_plan() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let source_path = media.path().join("source-change.mkv");
    std::fs::write(&source_path, b"source before probe").expect("source fixture");
    let file_id = seed_real_file(&store, &source_path).await;
    let file = store
        .get_file(file_id)
        .await
        .expect("get file")
        .expect("media file");

    let probe_path = media.path().join("ffprobe-source-change");
    crate::write_test_executable(
            &probe_path,
            "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then printf '%s\\n' 'ffprobe version source-change'; exit 0; fi\nprintf '%s\\n' '{\"streams\":[{\"index\":0,\"codec_type\":\"video\",\"codec_name\":\"h264\",\"profile\":\"High\",\"pix_fmt\":\"yuv420p\",\"width\":160,\"height\":120,\"avg_frame_rate\":\"24/1\",\"r_frame_rate\":\"24/1\",\"color_transfer\":\"bt709\",\"disposition\":{\"attached_pic\":0}}]}'\n",
            0o755,
        );
    let probe = crate::decode_facts::DecodeProbeIdentity::discover_fixture(
        probe_path.to_str().expect("probe path"),
    )
    .await
    .expect("probe identity");
    let (manager, _work, _cache) = cached_manager(&store);
    let manager = manager
        .with_decode_probe(Some(probe))
        .with_decode_source_final_identity_delay(Duration::from_millis(250));
    let options = manager.options_for_tone_map(
        Encoder::Software,
        &file,
        120,
        0.0,
        None,
        None,
        Some(1),
        ToneMap::None,
        OutputGrade::Sdr,
    );
    let mutation_path = source_path.clone();
    let mutation = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        std::fs::write(mutation_path, b"source changed after collection").expect("mutate source");
    });
    let result = manager
        .resolve_held_movie_plan(
            &file,
            &options,
            Encoder::Software,
            BoundPlanCaller::Vod.decode_fact_source(
                Arc::new(std::fs::File::open(&source_path).expect("open held source")),
                Arc::new(tokio::sync::Semaphore::new(1)),
            ),
            Instant::now() + Duration::from_secs(2),
            None,
        )
        .await;
    mutation.await.expect("source mutation");
    assert_eq!(
        result,
        Err("the held source changed during decoder probing; rescan before playback".into())
    );
    let reason = "the held source changed during decoder probing; rescan before playback";
    let vod_error = BoundPlanCaller::Vod
        .finish(Err(reason.to_owned()))
        .expect_err("VOD must preserve the typed decoder-plan refusal");
    assert_eq!(
        vod_refusal(&vod_error),
        Some(("vod_decoder_plan_refused", reason))
    );
    assert_eq!(
        BoundPlanCaller::Pretranscode.finish(Err(reason.to_owned())),
        Err(reason.to_owned()),
        "the pretranscode job must receive the actionable failure for retry/settlement"
    );
    assert!(manager
        .decode_facts
        .metrics()
        .prometheus()
        .contains("plurx_decode_plan_fallbacks_total{reason=\"refused_source_changed\"} 1"));
}

/// A decode-fact probe takes the class of the caller waiting on it (plan
/// P-02 §3.2.2, review of #518 finding 1). The VOD start waits for it for
/// up to `DECODE_PLAN_PROBE_BUDGET` with a viewer in front of it, so its
/// probes are realtime; the pre-transcode pass has nobody waiting, so its
/// probes are background. Before the fix one constant made both
/// background.
#[cfg(unix)]
#[tokio::test]
async fn decode_fact_probes_take_the_class_of_the_caller_waiting_on_them() {
    use crate::process_control::{priority::spawns_of, ChildClass};
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let source_path = media.path().join("caller-class.mkv");
    std::fs::write(&source_path, b"held source for the class test").expect("source fixture");
    let file_id = seed_real_file(&store, &source_path).await;
    let mut file = store
        .get_file(file_id)
        .await
        .expect("get file")
        .expect("media file");
    let source_metadata = std::fs::metadata(&source_path).expect("source metadata");
    file.size = source_metadata.len() as i64;
    file.mtime = source_metadata
        .modified()
        .expect("source modified time")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("source after epoch")
        .as_secs() as i64;

    let probe_path = media.path().join("ffprobe-caller-class");
    crate::write_test_executable(
            &probe_path,
            "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then printf '%s\\n' 'ffprobe version caller-class'; exit 0; fi\nprintf '%s\\n' '{\"streams\":[{\"index\":0,\"codec_type\":\"video\",\"codec_name\":\"h264\",\"profile\":\"High\",\"pix_fmt\":\"yuv420p\",\"width\":160,\"height\":120,\"avg_frame_rate\":\"24/1\",\"r_frame_rate\":\"24/1\",\"color_transfer\":\"bt709\",\"disposition\":{\"attached_pic\":0}}]}'\n",
            0o755,
        );
    let discover = || {
        crate::decode_facts::DecodeProbeIdentity::discover_fixture(
            probe_path.to_str().expect("probe path"),
        )
    };

    let vod = BoundPlanCaller::Vod.decode_fact_work();
    let pretranscode = BoundPlanCaller::Pretranscode.decode_fact_work();
    assert_eq!(vod.class, ChildClass::Realtime);
    assert_eq!(pretranscode.class, ChildClass::Background);

    // The VOD start's seam, through its own manager so no cached fact
    // stands in for a probe.
    let (manager, _work, _cache) = cached_manager(&store);
    let manager = manager.with_decode_probe(Some(discover().await.expect("probe identity")));
    let options = manager.options_for_tone_map(
        Encoder::Software,
        &file,
        120,
        0.0,
        None,
        None,
        Some(1),
        ToneMap::None,
        OutputGrade::Sdr,
    );
    let before = spawns_of(vod);
    let _ = manager
        .resolve_vod_movie_plan(
            &file,
            &options,
            Encoder::Software,
            Arc::new(std::fs::File::open(&source_path).expect("open held source")),
        )
        .await;
    assert!(
        spawns_of(vod) > before,
        "the VOD start's decode-fact probe did not run at the realtime class"
    );

    // The pre-transcode pass's seam.
    let (manager, _work, _cache) = cached_manager(&store);
    let manager = manager.with_decode_probe(Some(discover().await.expect("probe identity")));
    let bound_source = pretranscode_source_snapshot(&file, &[media.path().to_path_buf()])
        .await
        .expect("bound source");
    let before = spawns_of(pretranscode);
    let _ = manager
        .resolve_bound_movie_plan(
            &file,
            &options,
            Encoder::Software,
            &Arc::new(bound_source),
            Instant::now() + Duration::from_secs(5),
            None,
        )
        .await;
    assert!(
        spawns_of(pretranscode) > before,
        "the pre-transcode pass's decode-fact probe did not run at the background class"
    );
}

#[tokio::test]
async fn channel_playback_repair_installs_normalized_native_hls_retry() {
    let file = execution_file_for_retry();
    let video_options =
        transcode::CopyVideoOptions::new(false, false).with_parameter_set_promotion(true);
    let args = transcode::hls_copy_args_with_dolby_vision(
        &file,
        6275.560,
        None,
        true,
        Pacing::unpaced(),
        video_options,
        "/tmp/channel-repair",
    );
    let retry = build_prepublication_copy_retry(
        true,
        video_options,
        args,
        "frozen-presentation",
        PathBuf::from("/tmp/runtime-cache"),
    )
    .expect("parameter-set promotion is supported by the native HLS retry");
    let joined = retry.args.join(" ");
    assert!(
        joined.contains("-bsf:v hevc_mp4toannexb,extract_extradata"),
        "production retry lost required normalization: {joined}"
    );
    assert!(!joined.contains("remove_types=32-34"), "{joined}");

    let (control, mut registration) =
        crate::playback_control::RollingControlHandle::spawn_prepublication_producer_for_test(
            "channel-repair-test",
        );
    registration
        .register()
        .await
        .expect("register production executor");
    control
        .bind_response_publication_contract(
            "frozen-presentation".into(),
            Arc::new(AtomicBool::new(false)),
        )
        .await
        .expect("bind frozen presentation");
    let attempt = control
        .begin_initial_producer_attempt(crate::playback_control::InitialProducerPolicy::copy(
            "frozen-presentation".into(),
            PROGRESS_STALL,
            Some(retry.actor_recipe.clone()),
        ))
        .await
        .expect("install initial production policy");
    control
        .classify_copy_producer_exit_before(
            attempt,
            crate::playback_control::CopyProducerExitClassification::Unsupported,
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .expect("classify realistic unsupported copy shape");
    let decision = registration.next_decision().await;
    let crate::playback_control::RollingProducerExecutorPoll::Decision(decision) = decision else {
        panic!("unsupported production copy did not select the frozen retry");
    };
    let crate::playback_control::ProducerDecision::Retry {
        failed_attempt,
        recipe,
        reason,
        ..
    } = decision.as_ref()
    else {
        panic!("unsupported production copy became terminal");
    };
    assert_eq!(*failed_attempt, attempt);
    assert_eq!(
        *reason,
        crate::playback_control::ProducerDecisionReason::Unsupported
    );
    assert_eq!(recipe, &retry.actor_recipe);

    let conversion = video_options.with_dolby_vision_conversion(true);
    assert!(
        build_prepublication_copy_retry(
            true,
            conversion,
            Vec::new(),
            "frozen-presentation",
            PathBuf::from("/tmp/runtime-cache"),
        )
        .is_none(),
        "the native muxer cannot replace Plurx's in-process RPU conversion"
    );
}

#[tokio::test]
async fn channel_playback_repair_validates_distinct_init_before_publication() {
    let dir = crate::test_tempdir().expect("copy init directory");
    let feed = plurx_core::testfixtures::pipe_with_distinct_hevc_sample_entries("closed-gop");
    let mut reader = plurx_core::fmp4::FragmentReader::new();
    reader.push(&feed);
    let Some(plurx_core::fmp4::Unit::Init(init)) = reader
        .next_unit()
        .expect("parse distinct-description fixture")
    else {
        panic!("fixture must begin with init");
    };
    let Some(plurx_core::fmp4::Unit::Fragment(first)) =
        reader.next_unit().expect("parse first fixture fragment")
    else {
        panic!("fixture init must be followed by media");
    };
    // FFmpeg opens init.mp4 before it has enough packets to write moov.
    // Only the first segment rename establishes that the init is complete.
    tokio::fs::write(dir.path().join("init.mp4"), b"")
        .await
        .expect("open still-empty emitted init");
    let output = dir.path().to_path_buf();
    let producer = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        tokio::fs::write(output.join("init.mp4"), &init.bytes)
            .await
            .expect("finish emitted init");
        let temporary = output.join("seg00000.m4s.tmp");
        tokio::fs::write(&temporary, &first.bytes)
            .await
            .expect("write first media privately");
        tokio::fs::rename(&temporary, output.join(plurx_core::fmp4::segment_name(0)))
            .await
            .expect("publish completed first media");
    });

    let mut session = test_session(dir.path().to_path_buf());
    session.kind = SessionKind::Copy {
        aac: true,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    session.frozen_presentation = Some(FrozenHlsPresentation::new(
        execution_file_for_retry(),
        HlsContext {
            codec_facts: None,
            bandwidth: None,
            file_id: 91,
            start_seconds: 6275.560,
            media_origin_seconds: 6275.560,
            codecs: "hvc1.2.4.L153.B0,mp4a.40.2".into(),
            supplemental_codecs: None,
            frame_rate: Some(24.0),
        },
        &session.kind,
    ));
    session.actor_prepublication_producer.store(true, Release);
    let producer_attempt = session.control.current_producer_attempt();
    let layout = validate_copy_init_before_publication(
        &session,
        producer_attempt,
        Instant::now() + Duration::from_secs(5),
    )
    .await
    .expect("wait for complete media before validating the distinct configurations");
    producer.await.expect("producer finished");
    assert_eq!(
        layout,
        plurx_core::fmp4::HevcSampleEntryLayout::Multiple { count: 2 }
    );

    tokio::fs::write(dir.path().join("init.mp4"), b"not an init")
        .await
        .expect("replace init with malformed bytes");
    let error = validate_copy_init_before_publication(
        &session,
        producer_attempt,
        Instant::now() + Duration::from_secs(5),
    )
    .await
    .expect_err("malformed init cannot reach the first-media handoff");
    assert!(matches!(error, CopyInitValidationError::Invalid(_)));
}

/// A local rolling copy checks its head against the scan row it was planned
/// from, the same check the shared Source start runs: a head that disagrees
/// never reaches the first-media handoff, and one that agrees does.
#[tokio::test]
async fn local_copy_init_is_checked_against_its_scan_like_a_shared_start() {
    let dir = crate::test_tempdir().expect("copy init directory");
    let feed = plurx_core::testfixtures::pipe("closed-gop");
    let mut reader = plurx_core::fmp4::FragmentReader::new();
    reader.push(&feed);
    let Some(plurx_core::fmp4::Unit::Init(init)) = reader.next_unit().expect("parse fixture")
    else {
        panic!("fixture must begin with init");
    };
    let Some(plurx_core::fmp4::Unit::Fragment(first)) =
        reader.next_unit().expect("parse first fixture fragment")
    else {
        panic!("fixture init must be followed by media");
    };
    tokio::fs::write(dir.path().join("init.mp4"), &init.bytes)
        .await
        .expect("write emitted init");
    tokio::fs::write(
        dir.path().join(plurx_core::fmp4::segment_name(0)),
        &first.bytes,
    )
    .await
    .expect("write first media");
    let facts = plurx_core::fmp4::copy_video_sample_entry_facts(&init).expect("fixture facts");
    let frozen = |file: plurx_core::domain::MediaFile, kind: &SessionKind| {
        FrozenHlsPresentation::new(
            file,
            HlsContext {
                codec_facts: None,
                bandwidth: None,
                file_id: 91,
                start_seconds: 0.0,
                media_origin_seconds: 0.0,
                codecs: "hvc1.1.6.L93.B0".into(),
                supplemental_codecs: None,
                frame_rate: Some(24.0),
            },
            kind,
        )
    };
    let mut session = test_session(dir.path().to_path_buf());
    session.kind = SessionKind::Copy {
        aac: true,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    let mut agreeing = execution_file_for_retry();
    agreeing.width = Some(i64::from(facts.width));
    agreeing.height = Some(i64::from(facts.height));
    agreeing.video_profile = Some(if facts.profile_idc == 2 { "Main 10" } else { "Main" }.into());
    let mut disagreeing = agreeing.clone();
    disagreeing.width = Some(i64::from(facts.width) + 16);
    session.frozen_presentation = Some(frozen(disagreeing, &session.kind));
    session.actor_prepublication_producer.store(true, Release);
    let attempt = session.control.current_producer_attempt();
    let deadline = || Instant::now() + Duration::from_secs(5);
    let error = validate_copy_init_before_publication(&session, attempt, deadline())
        .await
        .expect_err("a head wider than its scan never reaches the handoff");
    let CopyInitValidationError::Invalid(reason) = error else {
        panic!("a scan disagreement is an invalid init");
    };
    assert!(reason.contains("disagrees with its scan: width"), "{reason}");
    for (disagreeing, condition) in [
        {
            let mut file = agreeing.clone();
            file.height = Some(i64::from(facts.height) + 16);
            (file, "height")
        },
        {
            let mut file = agreeing.clone();
            file.video_codec = Some("h264".into());
            (file, "codec")
        },
    ] {
        session.frozen_presentation = Some(frozen(disagreeing, &session.kind));
        let Err(CopyInitValidationError::Invalid(reason)) =
            validate_copy_init_before_publication(&session, attempt, deadline()).await
        else {
            panic!("a {condition} disagreement is an invalid init");
        };
        assert!(
            reason.contains(&format!("disagrees with its scan: {condition}")),
            "{reason}"
        );
    }
    // The profile is not the local path's: a scan naming the profile another
    // way (ffprobe's "High 10 Intra" for a playable file, say) still plays.
    let mut renamed = agreeing.clone();
    renamed.video_profile = Some("Main Still Picture".into());
    session.frozen_presentation = Some(frozen(renamed, &session.kind));
    validate_copy_init_before_publication(&session, attempt, deadline())
        .await
        .expect("a profile name the table does not use is not refused locally");

    session.frozen_presentation = Some(frozen(agreeing.clone(), &session.kind));
    validate_copy_init_before_publication(&session, attempt, deadline())
        .await
        .expect("a head that agrees with its scan is validated");
}

#[tokio::test]
async fn copy_init_wait_without_completed_media_respects_the_request_deadline() {
    let dir = crate::test_tempdir().expect("copy init directory");
    tokio::fs::write(dir.path().join("init.mp4"), b"")
        .await
        .expect("muxer opened an incomplete init");
    let session = test_session(dir.path().to_path_buf());
    session.actor_prepublication_producer.store(true, Release);
    let attempt = session.control.current_producer_attempt();
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        validate_copy_init_before_publication(
            &session,
            attempt,
            Instant::now() + Duration::from_millis(30),
        ),
    )
    .await
    .expect("an unpublished copy cannot hold the HTTP request indefinitely");
    assert!(matches!(result, Err(CopyInitValidationError::StateChanged)));
    assert!(copy_init_attempt_is_current(&session, attempt));
}

#[cfg(unix)]
#[tokio::test]
async fn prepared_plan_is_not_reprobed_during_producer_execution() {
    use plurx_core::store::SqliteStore;

    super::require_ffmpeg();
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let source_path = media.path().join("neutral-probe-timeout.mkv");
    write_real_video(&source_path, 2);
    let file_id = seed_real_file(&store, &source_path).await;
    let mut file = store
        .get_file(file_id)
        .await
        .expect("get file")
        .expect("media file");
    let source_metadata = std::fs::metadata(&source_path).expect("source metadata");
    file.size = source_metadata.len() as i64;
    file.mtime = source_metadata
        .modified()
        .expect("source modified time")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("source after epoch")
        .as_secs() as i64;

    let probe = media.path().join("slow-ffprobe");
    crate::write_test_executable(
            &probe,
            "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then\n  printf '%s\\n' 'ffprobe version neutral-timeout'\n  exit 0\nfi\nsleep 5\nprintf '%s\\n' '{\"streams\":[{\"index\":0,\"codec_type\":\"video\",\"codec_name\":\"h264\"}]}'\n",
            0o755,
        );
    let probe = crate::decode_facts::DecodeProbeIdentity::discover_fixture(
        probe.to_str().expect("probe path"),
    )
    .await
    .expect("fixture probe identity");

    let (manager, _work, _cache) = cached_manager(&store);
    let manager = manager.with_decode_probe(Some(probe));
    let output = crate::test_tempdir().expect("output");
    let output = plurx_core::fs_secure::SecureDirectory::open(output.path())
        .await
        .expect("secure output");
    let bound_source = pretranscode_source_snapshot(&file, &[media.path().to_path_buf()])
        .await
        .expect("bound source");
    let options = manager.options_for_tone_map(
        Encoder::Software,
        &file,
        120,
        0.0,
        None,
        None,
        Some(1),
        ToneMap::None,
        OutputGrade::Sdr,
    );
    let production_budget = Duration::from_secs(2);
    let started = Instant::now();
    let plan = manager
        .resolve_movie_plan(&file, &options, Encoder::Software)
        .await
        .expect("resolve producer plan");
    let produced = manager
        .produce_into(
            &output,
            "neutral-probe-timeout",
            &PortableProduction {
                file: &file,
                opts: &options,
                plan: &plan,
                deadline: started + production_budget,
                yield_to_offline: false,
                cancelled: None,
                offline_package_id: None,
                offline_claim_generation: None,
                publication_fence: None,
                pretranscode_fence: None,
                expected_policy_generation: None,
                expected_source_snapshot: None,
                bound_source: Some(Arc::new(bound_source)),
            },
            None,
        )
        .await
        .expect("legacy producer after neutral observation");
    let ProductionProgress::Ready(produced) = produced else {
        panic!("legacy FFmpeg completed inside its retained budget");
    };
    assert!(produced.segments > 0, "the legacy FFmpeg produced no media");
}

#[cfg(unix)]
#[tokio::test]
async fn prepared_plan_keeps_producer_execution_out_of_the_probe_lane() {
    use plurx_core::store::SqliteStore;

    super::require_ffmpeg();
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let source_path = media.path().join("final-probe-observation-timeout.mkv");
    write_real_video(&source_path, 2);
    let file_id = seed_real_file(&store, &source_path).await;
    let mut file = store
        .get_file(file_id)
        .await
        .expect("get file")
        .expect("media file");
    let source_metadata = std::fs::metadata(&source_path).expect("source metadata");
    file.size = source_metadata.len() as i64;
    file.mtime = source_metadata
        .modified()
        .expect("source modified time")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("source after epoch")
        .as_secs() as i64;

    let probe = media.path().join("fast-ffprobe");
    crate::write_test_executable(
            &probe,
            "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then\n  printf '%s\\n' 'ffprobe version final-observation-timeout'\n  exit 0\nfi\nprintf '%s\\n' '{\"streams\":[{\"index\":0,\"codec_type\":\"video\",\"codec_name\":\"h264\"}]}'\n",
            0o755,
        );
    let probe = crate::decode_facts::DecodeProbeIdentity::discover_fixture(
        probe.to_str().expect("probe path"),
    )
    .await
    .expect("fixture probe identity");

    let (manager, _work, _cache) = cached_manager(&store);
    let manager = manager
        .with_decode_probe(Some(probe))
        .with_decode_source_final_identity_delay(Duration::from_secs(5));
    let output = crate::test_tempdir().expect("output");
    let output = plurx_core::fs_secure::SecureDirectory::open(output.path())
        .await
        .expect("secure output");
    let bound_source = pretranscode_source_snapshot(&file, &[media.path().to_path_buf()])
        .await
        .expect("bound source");
    let options = manager.options_for_tone_map(
        Encoder::Software,
        &file,
        120,
        0.0,
        None,
        None,
        Some(1),
        ToneMap::None,
        OutputGrade::Sdr,
    );
    let production_budget = Duration::from_secs(2);
    let started = Instant::now();
    let plan = manager
        .resolve_movie_plan(&file, &options, Encoder::Software)
        .await
        .expect("resolve producer plan");
    let produced = manager
        .produce_into(
            &output,
            "final-probe-observation-timeout",
            &PortableProduction {
                file: &file,
                opts: &options,
                plan: &plan,
                deadline: started + production_budget,
                yield_to_offline: false,
                cancelled: None,
                offline_package_id: None,
                offline_claim_generation: None,
                publication_fence: None,
                pretranscode_fence: None,
                expected_policy_generation: None,
                expected_source_snapshot: None,
                bound_source: Some(Arc::new(bound_source)),
            },
            None,
        )
        .await
        .expect("legacy producer after final observation timeout");
    let ProductionProgress::Ready(produced) = produced else {
        panic!("legacy FFmpeg completed after the probe released its source offset lane");
    };
    assert!(produced.segments > 0, "the legacy FFmpeg produced no media");
}

#[tokio::test]
async fn rolling_cleanup_missing_directory_is_successful_and_idempotent() {
    let root = crate::test_tempdir().expect("root");
    let missing = root.path().join("already-unlinked");
    clear_session_dir(&missing)
        .await
        .expect("missing is successful absence");
    clear_session_dir(&missing)
        .await
        .expect("duplicate cleanup is settled");
    assert!(
        !missing.exists(),
        "cleanup cannot recreate its retired directory"
    );
    let blocked = root.path().join("not-a-directory");
    tokio::fs::write(&blocked, b"owned file")
        .await
        .expect("fixture");
    assert!(
        clear_session_dir(&blocked).await.is_err(),
        "real I/O failure stays retryable"
    );
    assert!(blocked.exists());
}

#[test]
fn retired_rolling_marker_prewarm_ambiguity_survives_plan_method_drift() {
    let scope = "[\"user_id\",1]";
    let key = (scope.to_owned(), 7, "transcode");
    let recent = std::sync::Mutex::new(RecentMarkerAmbiguityLedger {
        entries: HashMap::from([(key.clone(), Instant::now() - Duration::from_secs(1))]),
        overflow_ambiguous_until: None,
    });
    assert!(!recent_rolling_marker_ambiguity(&recent, scope, 7));
    remember_rolling_marker_ambiguity_key(&recent, scope, 7, "transcode");
    assert!(recent_rolling_marker_ambiguity(&recent, scope, 7,));
    assert!(recent.lock().expect("recent lock").entries[&key] > Instant::now());
    assert!(!recent_rolling_marker_ambiguity(
        &recent,
        "[\"user_id\",2]",
        7,
    ));
    assert!(!recent_rolling_marker_ambiguity(
        &recent,
        "[\"user_id\",1]",
        8,
    ));
}

#[test]
fn rolling_marker_prewarm_ambiguity_saturation_fails_closed() {
    let deadline = Instant::now() + MARKER_AMBIGUITY_TTL;
    let recent = std::sync::Mutex::new(RecentMarkerAmbiguityLedger {
        entries: (0..MAX_MARKER_AMBIGUITIES)
            .map(|id| ((format!("user-{id}"), id as i64, "remux"), deadline))
            .collect(),
        overflow_ambiguous_until: None,
    });

    remember_rolling_marker_ambiguity_key(&recent, "overflow", i64::MAX, "transcode");

    let ledger = recent.lock().expect("recent lock");
    assert_eq!(ledger.entries.len(), MAX_MARKER_AMBIGUITIES);
    assert!(ledger.overflow_ambiguous_until.is_some());
    drop(ledger);
    assert!(
        recent_rolling_marker_ambiguity(&recent, "unrepresented", -1),
        "an unrepresented retirement makes every placeholder ambiguous"
    );
}

#[tokio::test]
async fn rolling_etag_changes_with_incarnation_and_producer_attempt() {
    let first_dir = crate::test_tempdir().expect("first rolling ETag session");
    let second_dir = crate::test_tempdir().expect("second rolling ETag session");
    let first = Arc::new(test_session(first_dir.path().to_path_buf()));
    let second = Arc::new(test_session(second_dir.path().to_path_buf()));
    let first_attempt = MediaResponseOwner(MediaResponseOwnerKind::Rolling {
        session: Arc::clone(&first),
        producer_attempt: 0,
    });
    let successor_attempt = MediaResponseOwner(MediaResponseOwnerKind::Rolling {
        session: Arc::clone(&first),
        producer_attempt: 1,
    });
    let replacement_incarnation = MediaResponseOwner(MediaResponseOwnerKind::Rolling {
        session: second,
        producer_attempt: 0,
    });

    let first_etag = first_attempt
        .rolling_etag("reusable-session", "seg00001.m4s", 4096)
        .expect("rolling ETag");
    assert_ne!(
        first_etag,
        successor_attempt
            .rolling_etag("reusable-session", "seg00001.m4s", 4096)
            .expect("successor-attempt ETag")
    );
    assert_ne!(
        first_etag,
        replacement_incarnation
            .rolling_etag("reusable-session", "seg00001.m4s", 4096)
            .expect("replacement-incarnation ETag")
    );
}

/// Install the durable route a control exchange is verified against.
///
/// Reachable from the HLS boundary tests as well: the seek-coalescing
/// acceptance drives real control exchanges through the manager, and a
/// second copy of this setup would be a second thing to keep true.
pub(crate) async fn activate_control_route(
    store: &dyn Store,
    session_id: &str,
    generation: &str,
    owner_node_id: &str,
) {
    let now_ms = crate::media_sessions::unix_ms();
    let fingerprint = "a".repeat(64);
    store
        .claim_media_session_request(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            generation,
            &fingerprint,
            "player-control",
            generation,
            now_ms,
            now_ms + 60_000,
        )
        .await
        .expect("claim route");
    assert!(store
        .assign_media_session_request_owner(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            generation,
            generation,
            owner_node_id,
            now_ms,
        )
        .await
        .expect("assign route owner"));
    let activation = plurx_core::domain::MediaSessionActivation {
        recovery_epoch: String::new(),
        expected_desired_revision: None,
        incarnation_id: generation.to_owned(),
        session_id: session_id.to_owned(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        playback_id: "player-control".to_owned(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: false,
        request_id: Some(generation.to_owned()),
        request_fingerprint: fingerprint,
        owner_node_id: owner_node_id.to_owned(),
        recipe_json: "{}".to_owned(),
        response_json: "{}".to_owned(),
        publication_ready_at_ms: plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms,
        lease_expires_at_ms: now_ms + 60_000,
    };
    store
        .activate_media_session(&activation)
        .await
        .expect("activate route")
        .expect("route accepted");
    store
        .settle_media_session_activation(
            &activation,
            plurx_core::domain::MediaSessionActivationSettlement::Confirm {
                publication_ready_at_ms: 0,
            },
            now_ms,
        )
        .await
        .expect("confirm route")
        .expect("route confirmed");
}

#[tokio::test]
async fn live_control_renews_only_fresh_sequences_and_cannot_cross_a_fence() {
    let dir = crate::test_tempdir().expect("session dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let generation = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    activate_control_route(
        fixture.store.as_ref(),
        &session_id,
        &generation,
        "test-node",
    )
    .await;
    fixture
        .session
        .control
        .set_renewal_for_test(Instant::now() - Duration::from_secs(10), "before-control")
        .await;
    let client = uuid::Uuid::new_v4().to_string();
    let request = |sequence, owner_epoch| crate::playback_control::LocalControlRequest {
        session_id: &session_id,
        generation: &generation,
        owner_node_id: "test-node",
        owner_epoch,
        client_instance_id: &client,
        sequence,
        snapshot: crate::playback_control::PlaybackDemandSnapshot::test_default(
            crate::playback_control::ClientPlatform::Web,
        ),
        prepared_successor: crate::playback_control::PreparedSuccessorObservation::NotRequested,
    };

    let accepted = fixture
        .state
        .transcode
        .hls_session_control(request(1, 1))
        .await
        .expect("local worker")
        .expect("accepted control");
    assert_eq!(
        accepted.disposition,
        crate::playback_control::ControlDisposition::Accepted
    );
    assert_eq!(
        accepted.lease_timeout_ms,
        crate::playback_control::ROLLING_EXPLICIT_LEASE_TIMEOUT_MS
    );
    let assert_explicit_status = |status: &HlsSessionInfo| {
        let HlsSessionInfo::Live(status) = status else {
            panic!("rolling control returned VOD status");
        };
        assert_eq!(status.lease_mode, "explicit");
        assert_eq!(status.lease_state, "active");
        assert_eq!(
            status.lease_timeout_ms,
            Some(crate::playback_control::ROLLING_EXPLICIT_LEASE_TIMEOUT_MS)
        );
        assert_eq!(status.control_demand, Some("active"));
        assert_eq!(status.reported_position_ms, Some(10_000));
        assert_eq!(status.client_runway_ms, Some(15_000));
        assert_eq!(status.render_state, Some("rendering"));
        assert_eq!(status.production_policy, "publication_clock_explicit");
        let producer_control = status
            .producer_control
            .as_ref()
            .expect("rolling status carries actor projection");
        assert!(producer_control.observation_only);
        assert!(producer_control.last_applied_sequence > 0);
    };
    assert_explicit_status(&accepted.status);
    let live_status = fixture
        .state
        .transcode
        .hls_session_status(&session_id)
        .await
        .expect("live status");
    assert_explicit_status(&live_status);
    let accepted_lease = fixture
        .session
        .control
        .snapshot()
        .await
        .expect("lease snapshot");
    assert_eq!(accepted_lease.last_renewal_kind, "control");
    assert_eq!(
        accepted_lease.mode,
        crate::playback_control::RollingLeaseMode::Explicit
    );
    assert_eq!(
        accepted_lease
            .demand
            .as_ref()
            .map(|demand| demand.position_ms),
        Some(10_000)
    );

    fixture
        .session
        .control
        .set_renewal_for_test(
            Instant::now() - Duration::from_secs(10),
            "accepted-sequence",
        )
        .await;

    let replay = fixture
        .state
        .transcode
        .hls_session_control(request(1, 1))
        .await
        .expect("local worker")
        .expect("replay control");
    assert_eq!(
        replay.disposition,
        crate::playback_control::ControlDisposition::Replay
    );
    let replay_lease = fixture
        .session
        .control
        .snapshot()
        .await
        .expect("replay lease");
    assert_eq!(replay_lease.last_renewal_kind, "accepted-sequence");
    assert!(replay_lease.idle_for >= Duration::from_secs(10));

    assert!(matches!(
        fixture
            .state
            .transcode
            .hls_session_control(request(0, 1))
            .await,
        Some(Err(
            crate::playback_control::ControlStateError::StaleSequence
        ))
    ));
    assert!(matches!(
        fixture
            .state
            .transcode
            .hls_session_control(request(2, 2))
            .await,
        Some(Err(
            crate::playback_control::ControlStateError::OwnerChanged
        ))
    ));
    let rejected_lease = fixture
        .session
        .control
        .snapshot()
        .await
        .expect("rejected lease");
    assert_eq!(rejected_lease.last_renewal_kind, "accepted-sequence");
    assert!(rejected_lease.idle_for >= Duration::from_secs(10));

    tokio::time::sleep(Duration::from_millis(300)).await;
    let second_sequence = fixture
        .state
        .transcode
        .hls_session_control(request(2, 1))
        .await
        .expect("local worker")
        .expect("next fresh sequence remains admissible");
    assert_eq!(
        second_sequence.disposition,
        crate::playback_control::ControlDisposition::Accepted
    );
    let renewed_lease = fixture
        .session
        .control
        .snapshot()
        .await
        .expect("renewed lease");
    assert_eq!(renewed_lease.last_renewal_kind, "control");
    assert!(renewed_lease.idle_for < Duration::from_secs(1));

    // Retirement is another command on the same mailbox. Once it wins,
    // neither a later control nor a later media request can renew.
    fixture.session.end_activity().await;
    assert!(matches!(
        fixture
            .state
            .transcode
            .hls_session_control(request(3, 1))
            .await,
        Some(Err(
            crate::playback_control::ControlStateError::RollingEnded(
                crate::playback_control::RollingTerminalCause::End
            )
        ))
    ));
    assert!(
        !fixture
            .session
            .touch_attempt_if_active(
                "segment",
                fixture.session.control.current_producer_attempt(),
            )
            .await
    );
    assert!(fixture
        .session
        .control
        .snapshot()
        .await
        .is_some_and(|lease| lease.retired));
}

#[tokio::test]
async fn accepted_rolling_control_end_returns_and_replays_terminal_status() {
    let root = crate::test_tempdir().expect("fixture root");
    let session_dir = root.path().join("session");
    tokio::fs::create_dir(&session_dir)
        .await
        .expect("create empty session scratch");
    let session_id = uuid::Uuid::new_v4().to_string();
    let generation = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish_with_separate_state_root(
        &session_dir,
        &root.path().join("state"),
        &session_id,
    )
    .await;
    activate_control_route(
        fixture.store.as_ref(),
        &session_id,
        &generation,
        "test-node",
    )
    .await;
    let client = uuid::Uuid::new_v4().to_string();
    let request = |sequence| {
        let mut snapshot = crate::playback_control::PlaybackDemandSnapshot::test_default(
            crate::playback_control::ClientPlatform::Web,
        );
        snapshot.demand = crate::playback_control::PlaybackDemand::End;
        snapshot.playback_rate = 0.0;
        snapshot.render_state = crate::playback_control::RenderState::Ended;
        crate::playback_control::LocalControlRequest {
            session_id: &session_id,
            generation: &generation,
            owner_node_id: "test-node",
            owner_epoch: 1,
            client_instance_id: &client,
            sequence,
            snapshot,
            prepared_successor: crate::playback_control::PreparedSuccessorObservation::NotRequested,
        }
    };
    let retry_pause = Arc::new(tokio::sync::Barrier::new(2));
    let committer = crate::playback_control::RecoveringTerminalCommitter::with_retry_pause(
        Arc::clone(&retry_pause),
    );

    let accepted = fixture
        .state
        .transcode
        .hls_session_control_with_terminal(request(1), i64::MAX, Some(committer.clone()), None)
        .await
        .expect("local worker")
        .expect("end accepted");
    assert_eq!(
        accepted.disposition,
        crate::playback_control::ControlDisposition::Accepted
    );
    assert_eq!(accepted.lease_state, "ended");
    let HlsSessionInfo::Live(status) = &accepted.status else {
        panic!("rolling end returned VOD status");
    };
    assert_eq!(status.lease_state, "ended");
    assert_eq!(status.control_demand, Some("end"));
    assert_eq!(
        fixture
            .session
            .control
            .snapshot()
            .await
            .expect("terminal lease")
            .terminal,
        Some(crate::playback_control::RollingTerminalCause::End)
    );
    assert!(matches!(
        accepted
            .terminal_commit
            .as_ref()
            .expect("rolling terminal receipt")
            .wait()
            .await,
        Err(())
    ));
    assert_eq!(committer.attempts(), 1);
    assert!(
        fixture
            .state
            .transcode
            .retire_session(&session_id, &fixture.session)
            .await,
        "rolling cleanup may remove the retired worker after a bounded failed attempt"
    );
    assert!(
        !fixture
            .state
            .transcode
            .sessions
            .lock()
            .await
            .contains_key(&session_id),
        "the retry proof must use the manager terminal tombstone, not the live session"
    );

    let (replay_a, replay_b, ()) = tokio::join!(
        fixture.state.transcode.hls_session_control_with_terminal(
            request(1),
            i64::MAX,
            Some(committer.clone()),
            None,
        ),
        fixture.state.transcode.hls_session_control_with_terminal(
            request(1),
            i64::MAX,
            Some(committer.clone()),
            None,
        ),
        async {
            // The first replay has marked the one shared receipt running
            // and entered the second durable attempt. The other replay
            // now has a deterministic interval in which to contend.
            retry_pause.wait().await;
            tokio::task::yield_now().await;
            assert_eq!(
                committer.attempts(),
                2,
                "both waiters must share one in-flight retry attempt"
            );
            retry_pause.wait().await;
        }
    );
    let replay_a = replay_a
        .expect("first local terminal worker")
        .expect("first exact end replay");
    let replay_b = replay_b
        .expect("second local terminal worker")
        .expect("second exact end replay");
    assert_eq!(
        replay_a.disposition,
        crate::playback_control::ControlDisposition::Replay
    );
    assert_eq!(
        replay_b.disposition,
        crate::playback_control::ControlDisposition::Replay
    );
    assert_eq!(replay_a.lease_state, "ended");
    assert_eq!(replay_b.lease_state, "ended");
    assert_eq!(committer.attempts(), 2);
    let committed_a = replay_a
        .terminal_commit
        .as_ref()
        .expect("first retried rolling terminal receipt")
        .wait()
        .await
        .expect("first recovered terminal response");
    let committed_b = replay_b
        .terminal_commit
        .as_ref()
        .expect("second retried rolling terminal receipt")
        .wait()
        .await
        .expect("second recovered terminal response");
    assert_eq!(committed_a.response, committed_b.response);
    assert_eq!(committed_a.response.server_time_unix_ms, 1);
    assert!(matches!(
        fixture
            .state
            .transcode
            .hls_session_control(request(2))
            .await,
        Some(Err(
            crate::playback_control::ControlStateError::RollingEnded(
                crate::playback_control::RollingTerminalCause::End
            )
        ))
    ));
    // Keep the filesystem-backed retirement and concurrent retry on real
    // time. A start-paused runtime may auto-advance while async scratch
    // cleanup is pending; under hosted load that can expire the receipt
    // before the retry reaches `retry_pause`, leaving this test's barrier
    // waiting for an attempt that correctly never starts. Freeze time only
    // after the durable retry has completed, where advancing it exercises
    // terminal tombstone expiry without mixing virtual time with real I/O.
    tokio::time::pause();
    let terminal_deadline = replay_a
        .terminal_commit
        .as_ref()
        .expect("rolling terminal receipt")
        .deadline_for_test();
    tokio::time::advance(
        terminal_deadline
            .duration_since(tokio::time::Instant::now())
            .saturating_sub(Duration::from_millis(1)),
    )
    .await;
    assert_eq!(
        fixture
            .state
            .transcode
            .hls_session_control(request(1))
            .await
            .expect("rolling operation retained before expiry")
            .expect("exact rolling replay before expiry")
            .disposition,
        crate::playback_control::ControlDisposition::Replay
    );
    assert!(fixture
        .state
        .transcode
        .terminal_controls
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_key(&session_id));

    tokio::time::advance(Duration::from_millis(1)).await;
    // The acknowledgement and retirement-owned presentation have distinct
    // lifetimes. Cleanup may still retain the winning terminal fact, but
    // neither outcome may replay an expired acknowledgement.
    let after_expiry = fixture
        .state
        .transcode
        .hls_session_control(request(1))
        .await;
    assert!(
        matches!(
            after_expiry,
            None | Some(Err(
                crate::playback_control::ControlStateError::RollingEnded(
                    crate::playback_control::RollingTerminalCause::End
                )
            ))
        ),
        "expired acknowledgement cannot replay; retirement may still retain its winning End"
    );
    assert!(!fixture
        .state
        .transcode
        .terminal_controls
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_key(&session_id));
    tokio::time::advance(Duration::from_millis(1)).await;
    assert!(matches!(
        fixture
            .state
            .transcode
            .hls_session_control(request(1))
            .await,
        None | Some(Err(
            crate::playback_control::ControlStateError::RollingEnded(
                crate::playback_control::RollingTerminalCause::End
            )
        ))
    ));
    assert!(!fixture
        .state
        .transcode
        .terminal_controls
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_key(&session_id));
}

#[tokio::test]
async fn accepted_hold_and_active_control_signal_the_real_producer_immediately() {
    let dir = crate::test_tempdir().expect("session dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let generation = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    // Steady state, not startup: see `mark_started`.
    fixture.mark_started().await;
    activate_control_route(
        fixture.store.as_ref(),
        &session_id,
        &generation,
        "test-node",
    )
    .await;
    let client = uuid::Uuid::new_v4().to_string();
    let request = |sequence, demand, position_ms: i64| {
        let mut snapshot = crate::playback_control::PlaybackDemandSnapshot::test_default(
            crate::playback_control::ClientPlatform::Web,
        );
        snapshot.demand = demand;
        // The started fixture has produced 64 s and published 48 s, one
        // whole batch staged. A held producer releases below its 48s
        // source-bank low watermark: 64s covers position 0, but position
        // 20s needs 68s and must resume the producer.
        snapshot.position_ms = position_ms;
        snapshot.buffered_from_ms = Some(position_ms);
        if demand != crate::playback_control::PlaybackDemand::Active {
            snapshot.playback_rate = 0.0;
            snapshot.render_state = crate::playback_control::RenderState::Waiting;
        }
        crate::playback_control::LocalControlRequest {
            session_id: &session_id,
            generation: &generation,
            owner_node_id: "test-node",
            owner_epoch: 1,
            client_instance_id: &client,
            sequence,
            snapshot,
            prepared_successor: crate::playback_control::PreparedSuccessorObservation::NotRequested,
        }
    };

    let hold = fixture
        .state
        .transcode
        .hls_session_control(request(1, crate::playback_control::PlaybackDemand::Hold, 0))
        .await
        .expect("local worker")
        .expect("hold accepted");
    assert_eq!(
        hold.lease_timeout_ms,
        crate::playback_control::ROLLING_EXPLICIT_LEASE_TIMEOUT_MS
    );
    let HlsSessionInfo::Live(hold_status) = hold.status else {
        panic!("rolling hold returned VOD status");
    };
    assert!(hold_status.suspended);
    assert_eq!(hold_status.control_demand, Some("hold"));
    assert_eq!(hold_status.hold_reason, Some(AheadHoldReason::Demand));
    assert_eq!(hold_status.production_target_seconds, Some(0));

    tokio::time::sleep(Duration::from_millis(300)).await;
    let active = fixture
        .state
        .transcode
        .hls_session_control(request(
            2,
            crate::playback_control::PlaybackDemand::Active,
            0,
        ))
        .await
        .expect("local worker")
        .expect("active accepted");
    let HlsSessionInfo::Live(active_status) = active.status else {
        panic!("rolling active returned VOD status");
    };
    assert!(active_status.suspended);
    assert_eq!(active_status.control_demand, Some("active"));
    assert_eq!(active_status.hold_reason, Some(AheadHoldReason::Time));
    assert_eq!(
        active_status.production_policy,
        "publication_clock_explicit"
    );

    let events = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let events = fixture
                .store
                .playback_events(&plurx_core::domain::PlaybackEventQuery {
                    event: None,
                    limit: 20,
                    ..plurx_core::domain::PlaybackEventQuery::default()
                })
                .await
                .expect("flow events");
            if events.iter().any(|event| event.event == "suspend") {
                return events;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("demand hold event persisted");
    assert!(
        events.iter().all(|event| event.event != "resume"),
        "active demand cannot bypass an already-staged publication batch"
    );
    let suspend = events
        .iter()
        .find(|event| event.event == "suspend")
        .expect("demand suspend event");
    assert_eq!(suspend.hold_reason.as_deref(), Some("demand"));
    let extra: serde_json::Value = serde_json::from_str(
        suspend
            .extra
            .as_deref()
            .expect("demand suspend policy snapshot"),
    )
    .expect("valid demand suspend policy snapshot");
    assert_eq!(extra["lease_mode"], "explicit");
    assert_eq!(extra["lease_state"], "active");
    assert_eq!(extra["lease_timeout_ms"], 30_000);
    assert_eq!(extra["control_demand"], "hold");
    assert_eq!(extra["production_policy"], "explicit_demand");
    assert_eq!(extra["production_target_seconds"], 0);
    assert_eq!(extra["producer_control"]["observation_only"], true);

    // The same staged batch no longer holds a viewer ten seconds further
    // on: the next publication needs media the producer has not made yet,
    // so active demand resumes it instead of trapping publication at one
    // segment per cycle.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let behind = fixture
        .state
        .transcode
        .hls_session_control(request(
            3,
            crate::playback_control::PlaybackDemand::Active,
            20_000,
        ))
        .await
        .expect("local worker")
        .expect("active accepted");
    let HlsSessionInfo::Live(behind_status) = behind.status else {
        panic!("rolling active returned VOD status");
    };
    assert!(
        !behind_status.suspended,
        "a producer short of the next publication must resume: hold={:?}; demand={:?}",
        behind_status.hold_reason, behind_status.control_demand
    );
    assert_eq!(behind_status.hold_reason, None);
    assert_eq!(behind_status.control_demand, Some("active"));
    let events = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let events = fixture
                .store
                .playback_events(&plurx_core::domain::PlaybackEventQuery {
                    event: None,
                    limit: 20,
                    ..plurx_core::domain::PlaybackEventQuery::default()
                })
                .await
                .expect("flow events");
            if events.iter().any(|event| event.event == "resume") {
                return events;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("resume event persisted");
    let resume = events
        .iter()
        .find(|event| event.event == "resume")
        .expect("resume event");
    assert_eq!(resume.hold_reason.as_deref(), Some("time"));
}

#[tokio::test]
async fn cancelled_control_response_cannot_cancel_an_accepted_producer_transition() {
    let dir = crate::test_tempdir().expect("session dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let generation = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    // Steady state, not startup: see `mark_started`.
    fixture.mark_started().await;
    activate_control_route(
        fixture.store.as_ref(),
        &session_id,
        &generation,
        "test-node",
    )
    .await;

    let pause = fixture
        .session
        .test_hooks()
        .control_applied
        .arm("control_applied");
    let client = uuid::Uuid::new_v4().to_string();
    let request = {
        let manager = Arc::clone(&fixture.state.transcode);
        let session_id = session_id.clone();
        let generation = generation.clone();
        let client = client.clone();
        tokio::spawn(async move {
            let mut snapshot = crate::playback_control::PlaybackDemandSnapshot::test_default(
                crate::playback_control::ClientPlatform::Web,
            );
            snapshot.demand = crate::playback_control::PlaybackDemand::Hold;
            snapshot.playback_rate = 0.0;
            snapshot.render_state = crate::playback_control::RenderState::Waiting;
            manager
                .hls_session_control(crate::playback_control::LocalControlRequest {
                    session_id: &session_id,
                    generation: &generation,
                    owner_node_id: "test-node",
                    owner_epoch: 1,
                    client_instance_id: &client,
                    sequence: 1,
                    snapshot,
                    prepared_successor:
                        crate::playback_control::PreparedSuccessorObservation::NotRequested,
                })
                .await
        })
    };

    // The actor has accepted, renewed, retained demand, and issued its
    // flow ticket, but the request still owns the child transition gate.
    let _held = pause.reached().await;
    request.abort();
    let request_error = match request.await {
        Ok(_) => panic!("request unexpectedly completed"),
        Err(error) => error,
    };
    assert!(request_error.is_cancelled());

    tokio::time::timeout(Duration::from_secs(1), async {
        while !fixture.session.suspended.load(Acquire) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("detached flow worker applied accepted hold after cancellation");

    let mut snapshot = crate::playback_control::PlaybackDemandSnapshot::test_default(
        crate::playback_control::ClientPlatform::Web,
    );
    snapshot.demand = crate::playback_control::PlaybackDemand::Hold;
    snapshot.playback_rate = 0.0;
    snapshot.render_state = crate::playback_control::RenderState::Waiting;
    let replay = fixture
        .state
        .transcode
        .hls_session_control(crate::playback_control::LocalControlRequest {
            session_id: &session_id,
            generation: &generation,
            owner_node_id: "test-node",
            owner_epoch: 1,
            client_instance_id: &client,
            sequence: 1,
            snapshot,
            prepared_successor: crate::playback_control::PreparedSuccessorObservation::NotRequested,
        })
        .await
        .expect("live session")
        .expect("replayed control");
    assert_eq!(
        replay.disposition,
        crate::playback_control::ControlDisposition::Replay
    );
    let HlsSessionInfo::Live(status) = replay.status else {
        panic!("rolling replay returned VOD status");
    };
    assert!(status.suspended);
    assert_eq!(status.hold_reason, Some(AheadHoldReason::Demand));
}

/// S-14 M8 point positions. The flow worker's point comes after producer
/// policy ran (the accepted hold has suspended the producer), and the
/// control response's point comes before the response waits for its flow
/// ticket: the response reaches its point while the flow worker is held.
#[tokio::test]
async fn control_and_flow_points_bracket_producer_policy() {
    let dir = crate::test_tempdir().expect("session dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let generation = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    fixture.mark_started().await;
    activate_control_route(
        fixture.store.as_ref(),
        &session_id,
        &generation,
        "test-node",
    )
    .await;
    let flow = fixture
        .session
        .test_hooks()
        .flow_completion
        .arm("flow_completion");
    let applied = fixture
        .session
        .test_hooks()
        .control_applied
        .arm("control_applied");
    let request = {
        let manager = Arc::clone(&fixture.state.transcode);
        let session_id = session_id.clone();
        let generation = generation.clone();
        tokio::spawn(async move {
            let mut snapshot = crate::playback_control::PlaybackDemandSnapshot::test_default(
                crate::playback_control::ClientPlatform::Web,
            );
            snapshot.demand = crate::playback_control::PlaybackDemand::Hold;
            snapshot.playback_rate = 0.0;
            snapshot.render_state = crate::playback_control::RenderState::Waiting;
            let client = uuid::Uuid::new_v4().to_string();
            manager
                .hls_session_control(crate::playback_control::LocalControlRequest {
                    session_id: &session_id,
                    generation: &generation,
                    owner_node_id: "test-node",
                    owner_epoch: 1,
                    client_instance_id: &client,
                    sequence: 1,
                    snapshot,
                    prepared_successor:
                        crate::playback_control::PreparedSuccessorObservation::NotRequested,
                })
                .await
        })
    };

    let flow_held = flow.reached().await;
    assert!(
        fixture.session.suspended.load(Acquire),
        "producer policy has applied the accepted hold before the flow point"
    );
    let applied_held = applied.reached().await;
    applied_held.release();
    flow_held.release();
    assert!(
        matches!(
            tokio::time::timeout(Duration::from_secs(10), request)
                .await
                .expect("the control answers")
                .expect("control task"),
            Some(Ok(_))
        ),
        "the accepted hold answers once its ticket completes"
    );
}

#[tokio::test]
async fn retirement_before_flow_completion_cannot_escape_as_active_control() {
    let dir = crate::test_tempdir().expect("session dir");
    let session_id = uuid::Uuid::new_v4().to_string();
    let generation = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish(dir.path(), &session_id).await;
    activate_control_route(
        fixture.store.as_ref(),
        &session_id,
        &generation,
        "test-node",
    )
    .await;
    let pause = fixture
        .session
        .test_hooks()
        .flow_completion
        .arm("flow_completion");
    let client = uuid::Uuid::new_v4().to_string();
    let control = {
        let manager = Arc::clone(&fixture.state.transcode);
        let session_id = session_id.clone();
        let generation = generation.clone();
        tokio::spawn(async move {
            manager
                .hls_session_control(crate::playback_control::LocalControlRequest {
                    session_id: &session_id,
                    generation: &generation,
                    owner_node_id: "test-node",
                    owner_epoch: 1,
                    client_instance_id: &client,
                    sequence: 1,
                    snapshot: crate::playback_control::PlaybackDemandSnapshot::test_default(
                        crate::playback_control::ClientPlatform::Web,
                    ),
                    prepared_successor:
                        crate::playback_control::PreparedSuccessorObservation::NotRequested,
                })
                .await
        })
    };

    // The actor accepted and producer policy ran, but the ticket has not
    // yet released the HTTP response. Retirement wins in that interval.
    let pause_held = pause.reached().await;
    assert!(
        fixture
            .state
            .transcode
            .stop_session(&session_id, "test-retirement")
            .await
    );
    pause_held.release();
    assert!(matches!(
        control.await.expect("control task"),
        Some(Err(
            crate::playback_control::ControlStateError::RollingEnded(
                crate::playback_control::RollingTerminalCause::End
            ) | crate::playback_control::ControlStateError::OwnerTransition
        ))
    ));
}

#[tokio::test]
async fn reap_loop_finishes_a_dropped_retirement_with_truthful_cause_and_cleanup() {
    let root = crate::test_tempdir().expect("fixture root");
    let session_dir = root.path().join("session");
    tokio::fs::create_dir(&session_dir)
        .await
        .expect("create empty session scratch");
    let session_id = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::publish_with_separate_state_root(
        &session_dir,
        &root.path().join("state"),
        &session_id,
    )
    .await;
    // Model a caller disappearing after the actor committed explicit
    // retirement but before it entered manager teardown. The actor-level
    // regression drops the actual oneshot reply; this exercises the real
    // repair loop that must recover the committed fence.
    fixture.session.control.end().await.expect("end verdict");
    assert!(fixture.session.control.is_retired());
    assert!(!fixture
        .state
        .transcode
        .renewable_session_ids()
        .await
        .contains(&session_id));

    let reaper = tokio::spawn(Arc::clone(&fixture.state.transcode).reap_loop());
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let map_gone = !fixture
                .state
                .transcode
                .sessions
                .lock()
                .await
                .contains_key(&session_id);
            let child_exited = {
                let mut child = fixture.session.child.lock().await;
                child.as_mut().is_none_or(|child| {
                    child
                        .try_wait()
                        .expect("placeholder child status")
                        .is_some()
                })
            };
            let scratch_gone = tokio::fs::metadata(&fixture.session.dir).await.is_err();
            if map_gone && child_exited && scratch_gone {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("repair loop must finish map, child, and scratch teardown");

    let event = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(event) = fixture
                .store
                .playback_events(&plurx_core::domain::PlaybackEventQuery {
                    event: Some("session_end".to_owned()),
                    limit: 20,
                    ..plurx_core::domain::PlaybackEventQuery::default()
                })
                .await
                .expect("playback events")
                .into_iter()
                .find(|event| event.reason.as_deref() == Some("retired_recovery"))
            {
                break event;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("retired recovery event persisted");
    assert_eq!(
        event.session_id.as_deref(),
        Some(session_log_id(&session_id).as_str())
    );
    reaper.abort();
    assert!(matches!(reaper.await, Err(error) if error.is_cancelled()));
}

#[test]
fn bearer_session_ids_are_stably_redacted_for_observability() {
    let raw = "00000000-0000-4000-8000-0000000000d1";
    let redacted = session_log_id(raw);
    assert_eq!(redacted, session_log_id(raw));
    assert_ne!(
        redacted,
        session_log_id("00000000-0000-4000-8000-0000000000d2")
    );
    assert_eq!(redacted.len(), 66);
    assert!(redacted.starts_with("s-"));
    assert!(!redacted.contains(raw));
}

#[test]
fn captured_ffmpeg_command_and_stderr_logs_redact_bearer_capabilities() {
    use tracing_subscriber::prelude::*;

    let raw = "00000000-0000-4000-8000-0000000000d1";
    let capability_url = format!("/api/v1/hls/{raw}/index.m3u8");
    let args = vec![
        "-i".to_owned(),
        capability_url.clone(),
        format!("/var/lib/plurx/transcode/{raw}/index.m3u8"),
    ];
    let logs = Arc::new(crate::logbuf::LogBuffer::new(8));
    let subscriber =
        tracing_subscriber::registry().with(crate::logbuf::BufferLayer(Arc::clone(&logs)));
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(
            "{}",
            ffmpeg_args_log_message("transcode ffmpeg args", &args, raw)
        );
        log_ffmpeg_stderr(
            raw,
            "qsv",
            &format!("could not write {capability_url}: permission denied"),
        );
    });

    let captured = logs.tail("trace", 8);
    assert_eq!(captured.len(), 2, "{captured:?}");
    for entry in captured {
        assert!(!entry.message.contains(raw), "{}", entry.message);
        assert!(
            !entry.message.contains(&capability_url),
            "{}",
            entry.message
        );
        assert!(
            entry.message.contains(&session_log_id(raw)),
            "{}",
            entry.message
        );
    }
}

#[test]
fn scratch_capacity_fails_closed_when_the_background_sample_expires() {
    let sampled_at = 10_000;
    let max_age = i64::try_from(SCRATCH_SAMPLE_MAX_AGE.as_millis()).expect("age fits i64");
    assert_eq!(fresh_scratch_bytes(4096, sampled_at, sampled_at), 4096);
    assert_eq!(
        fresh_scratch_bytes(4096, sampled_at, sampled_at + max_age),
        4096
    );
    assert_eq!(
        fresh_scratch_bytes(4096, sampled_at, sampled_at + max_age + 1),
        0
    );
    assert_eq!(fresh_scratch_bytes(4096, 0, sampled_at), 0);
    assert_eq!(fresh_scratch_bytes(4096, sampled_at, sampled_at - 1), 0);
}

#[test]
fn scratch_capacity_rejects_an_in_progress_seqlock_publication() {
    let generation = AtomicU64::new(2);
    let bytes = AtomicI64::new(4096);
    let sampled_at = AtomicI64::new(10_000);
    assert_eq!(
        read_scratch_sample(&generation, &bytes, &sampled_at),
        (4096, 10_000)
    );

    generation.store(3, Release);
    bytes.store(0, Relaxed);
    assert_eq!(
        read_scratch_sample(&generation, &bytes, &sampled_at),
        (0, 0)
    );
}

/// P2-10. The stored key reaches `VodSettings`, and an absent or unusable
/// value keeps the built-in default.
///
/// This is the layer the first version of the change never tested: its
/// only test hand-built a `VodSettings` in Rust, so the entire
/// store → reader → pool wire could be deleted with the whole suite green.
/// A setting nothing reads is not a setting.
#[tokio::test]
async fn the_blocked_get_cap_setting_is_read_and_bounded() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let manager = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        dir.path().to_owned(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let req = SessionRequest {
        split_audio: false,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        source_telemetry: None,
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        control_sequence: None,
        file_id: 1,
        playback_id: "cap-probe".to_owned(),
        request_id: None,
        automatic: false,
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
        presentation: Default::default(),
        block_budget_secs: None,
        transport: None,
    };
    let cap = |manager: &Arc<TranscodeManager>, req: &SessionRequest| {
        let manager = Arc::clone(manager);
        let req = req.clone();
        async move {
            manager
                .vod_settings(&req)
                .await
                .expect("settings read")
                .expect("VOD presentation is on")
                .blocked_get_cap
        }
    };

    assert_eq!(
        cap(&manager, &req).await,
        64,
        "an unconfigured node still bounds its parked work"
    );

    for (stored, expected, why) in [
        ("512", 512, "the operator's number"),
        ("", 64, "cleared means the default, not zero"),
        ("0", 64, "zero would refuse every blocked GET"),
        ("banana", 64, "unparseable is not a budget"),
        ("999999", 4_096, "clamped to the sanity bound"),
        ("1", 1, "the floor is usable"),
    ] {
        store
            .put_setting(plurx_core::store::keys::VOD_BLOCKED_GET_CAP, stored)
            .await
            .expect("store the setting");
        assert_eq!(cap(&manager, &req).await, expected, "{stored:?}: {why}");
    }
}

fn snapshot_probe_request() -> SessionRequest {
    SessionRequest {
        split_audio: false,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        source_telemetry: None,
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        control_sequence: None,
        file_id: 1,
        playback_id: "snapshot-probe".to_owned(),
        request_id: None,
        automatic: false,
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
        audio_claim: None,
        audio_delivery: None,
        subtitle_burn: None,
        audio_offset_ms: 0,
        hdr10: false,
        presentation: Default::default(),
        block_budget_secs: None,
        transport: None,
    }
}

/// D3b, contract §4.4: once a create holds its plan, a planning setting
/// saved before its worker runs reaches no planned helper. Every one answers
/// the plan's revision; only an unplanned call (`None`, every non-create
/// caller) reads the new value. The session is built from one revision.
#[tokio::test]
async fn a_planned_chain_answers_one_revision_while_a_setting_changes() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = store
        .create_library(&NewLibrary {
            name: "plan".into(),
            kind: LibraryKind::Movies,
            paths: vec!["/plan".into()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "planned".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let file = store
        .upsert_file(
            item,
            "/plan/movie.mkv",
            100,
            42,
            &ProbeResult {
                video_codec: Some("h264".into()),
                raw_json: Some(r#"{"streams":[]}"#.into()),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    for (key, value) in [
        (keys::VOD_PRESENTATION, "1"),
        (keys::VOD_BLOCK_BUDGET_SECS, "8"),
        (keys::SW_POOL_THREADS, "3"),
        (keys::HLS_TYPELESS_SLIDING, "0"),
        (keys::VOD_LIVE_RECOVERY, "1"),
    ] {
        store.put_setting(key, value).await.expect("seed");
    }
    let applied = plurx_core::store::AppliedView::authority(Arc::clone(&store));
    let plan = crate::http::hls::start_plan::ingress_plan(&applied, file)
        .await
        .expect("plan")
        .expect("source");
    // Saved after the plan, before the worker runs.
    for (key, value) in [
        (keys::VOD_BLOCK_BUDGET_SECS, "20"),
        (keys::SW_POOL_THREADS, "5"),
        (keys::HLS_TYPELESS_SLIDING, "1"),
        (keys::VOD_LIVE_RECOVERY, "0"),
    ] {
        store.put_setting(key, value).await.expect("save");
    }
    let dir = crate::test_tempdir().expect("work");
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        dir.path().to_owned(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let mut req = snapshot_probe_request();
    req.file_id = file;
    let planned = manager
        .vod_settings_planned(&req, Some(&plan))
        .await
        .expect("planned settings")
        .expect("VOD on");
    let unplanned = manager
        .vod_settings_planned(&req, None)
        .await
        .expect("read settings")
        .expect("VOD on");
    assert_eq!(planned.block_budget, Duration::from_secs(8));
    assert!(planned.live_recovery);
    assert_eq!(unplanned.block_budget, Duration::from_secs(20));
    assert!(!unplanned.live_recovery);
    assert_eq!(manager.software_budget_planned(Some(&plan)).await, 3);
    assert_eq!(manager.software_budget_planned(None).await, 5);
    assert!(!manager.cluster_playlist_is_typeless(Some(&plan)).await);
    assert!(manager.cluster_playlist_is_typeless(None).await);
    let rolling = manager
        .rolling_start_inputs(file, None, Some(&plan))
        .await
        .expect("rolling inputs");
    assert_eq!(
        rolling
            .settings
            .get(keys::VOD_BLOCK_BUDGET_SECS)
            .map(String::as_str),
        Some("8")
    );
    assert_eq!(rolling.item_title.as_deref(), Some("planned"));
    let rolling = manager
        .rolling_start_inputs(file, None, None)
        .await
        .expect("rolling inputs");
    assert_eq!(
        rolling
            .settings
            .get(keys::VOD_BLOCK_BUDGET_SECS)
            .map(String::as_str),
        Some("20")
    );
}

/// Ruling 4: an unset `cache.max_gb` is the 50 GB budget for output
/// preparation and rolling retention, while VOD rendition admission keeps
/// its own unset = closed rule.
#[tokio::test]
async fn vod_admission_stays_closed_with_cache_budget_unset() {
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        dir.path().to_owned(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    store
        .put_setting(keys::VOD_PRESENTATION, "1")
        .await
        .expect("presentation");
    let settings = manager
        .vod_settings(&snapshot_probe_request())
        .await
        .expect("snapshot")
        .expect("enabled");
    assert_eq!(
        settings.completed_cache_bytes, 0,
        "unset keeps admission closed"
    );
    assert_eq!(
        settings.output_budget_bytes,
        50 << 30,
        "unset is the 50 GB output budget"
    );
    assert_eq!(
        settings.output_preparation,
        crate::vodserve::OutputPreparation::Off,
        "output preparation defaults off"
    );
    store
        .put_setting(keys::CACHE_MAX_GB, "0")
        .await
        .expect("disable");
    let settings = manager
        .vod_settings(&snapshot_probe_request())
        .await
        .expect("snapshot")
        .expect("enabled");
    assert_eq!(
        (settings.completed_cache_bytes, settings.output_budget_bytes),
        (0, 0)
    );
}

/// D4: the VOD create path's switches come from its one settings batch, so
/// creating a VOD session issues one settings statement for them.
#[tokio::test]
async fn vod_copy_create_reads_settings_once() {
    use plurx_core::store::SqliteStore;
    let sqlite = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let store: Arc<dyn Store> = sqlite.clone();
    let dir = crate::test_tempdir().expect("work");
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        dir.path().to_owned(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    store
        .put_settings(&[
            (keys::VOD_PRESENTATION, "1"),
            (keys::VOD_INDEX_CLUSTER_CACHE, "1"),
            (keys::HEVC_UNVERIFIED_COPY, "1"),
            (keys::VOD_LIVE_RECOVERY, "0"),
        ])
        .await
        .expect("settings");
    let _ = sqlite.take_settings_reads();
    let settings = manager
        .vod_settings(&snapshot_probe_request())
        .await
        .expect("snapshot")
        .expect("enabled");
    let reads = sqlite.take_settings_reads();
    assert_eq!(reads.len(), 1, "one settings statement: {reads:?}");
    for key in [
        keys::VOD_INDEX_CLUSTER_CACHE,
        keys::HEVC_UNVERIFIED_COPY,
        keys::VOD_LIVE_RECOVERY,
    ] {
        assert!(
            reads[0].iter().any(|read| read == key),
            "{key} is in the batch: {reads:?}"
        );
    }
    assert!(settings.index_cluster_cache && settings.hevc_unverified_copy);
    assert!(!settings.live_recovery);
}

/// Batch admission settings must retain all limits and the explicit
/// maintenance refusal; reducing Store reads cannot change the budgets.
#[tokio::test]
async fn vod_settings_snapshot_preserves_budgets_and_maintenance_refusal() {
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        dir.path().to_owned(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let mut req = snapshot_probe_request();
    store
        .put_settings(&[
            (keys::VOD_PRESENTATION, "1"),
            (keys::VOD_WORKING_SET_BYTES, "123456789"),
            (keys::VOD_BLOCK_BUDGET_SECS, "12"),
            (keys::VOD_MATERIALIZE_BUDGET_SECS, "42"),
            (keys::CACHE_MAX_GB, "3"),
            (keys::VOD_BLOCKED_GET_CAP, "512"),
        ])
        .await
        .expect("one settings update");
    req.block_budget_secs = Some(90.0);
    let settings = manager
        .vod_settings(&req)
        .await
        .expect("snapshot")
        .expect("enabled");
    assert_eq!(settings.working_set_bytes, 123456789);
    assert_eq!(settings.completed_cache_bytes, 3 << 30);
    assert_eq!(settings.block_budget, Duration::from_secs(12));
    assert_eq!(settings.materialize_budget, Duration::from_secs(42));
    assert_eq!(settings.blocked_get_cap, 512);

    store
        .put_settings(&[
            (keys::VOD_WORKING_SET_BYTES, "0"),
            (keys::VOD_BLOCK_BUDGET_SECS, "NaN"),
            (keys::VOD_MATERIALIZE_BUDGET_SECS, "999"),
            (keys::CACHE_MAX_GB, "invalid"),
            (keys::VOD_BLOCKED_GET_CAP, "999999"),
        ])
        .await
        .expect("invalid and excessive budgets");
    req.block_budget_secs = Some(2.0);
    let settings = manager
        .vod_settings(&req)
        .await
        .expect("snapshot")
        .expect("enabled");
    assert_eq!(settings.working_set_bytes, 8 << 30);
    assert_eq!(settings.completed_cache_bytes, 0);
    assert_eq!(settings.block_budget, Duration::from_secs(2));
    assert_eq!(settings.materialize_budget, Duration::from_secs(300));
    assert_eq!(settings.blocked_get_cap, 4096);

    store
        .put_setting(keys::VOD_PRESENTATION, " 0 ")
        .await
        .expect("maintenance");
    assert!(manager
        .vod_settings(&req)
        .await
        .expect("snapshot")
        .is_none());
}

#[tokio::test]
async fn metrics_session_snapshot_does_not_wait_for_the_session_map() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let manager = Arc::new(TranscodeManager::new(
        store,
        dir.path().to_owned(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    manager.active_session_count.store(2, Relaxed);
    let sessions = manager.sessions.lock().await;
    let snapshot = manager.metrics_handle();
    let (sent, received) = std::sync::mpsc::sync_channel(1);
    let handle = std::thread::spawn(move || sent.send(snapshot.snapshot().0));
    assert_eq!(
        received
            .recv_timeout(Duration::from_millis(100))
            .expect("atomic session snapshot must not wait for the map"),
        2
    );
    drop(sessions);
    handle.join().expect("join session reader").expect("send");
}

#[tokio::test]
async fn activity_telemetry_wait_never_holds_the_session_map() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let manager = Arc::new(TranscodeManager::new(
        store,
        dir.path().to_owned(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let session = Arc::new(test_session(dir.path().join("session")));
    manager
        .sessions
        .lock()
        .await
        .insert("selected".to_owned(), Arc::clone(&session));
    let pause = session.test_hooks().activity_detail.arm("activity_detail");
    let reader = Arc::clone(&manager);
    let detail = tokio::spawn(async move {
        reader
            .delivery_details_bounded(&["selected".to_owned()], 1)
            .await
    });
    let pause_held = pause.reached().await;

    assert_eq!(
        tokio::time::timeout(Duration::from_millis(100), manager.active_sessions())
            .await
            .expect("another map operation must not wait on selected-session telemetry"),
        1
    );
    pause_held.release();
    assert_eq!(detail.await.expect("activity reader").len(), 1);
}

fn profile5_file() -> plurx_core::domain::MediaFile {
    plurx_core::domain::MediaFile {
        downloaded_subtitles: Vec::new(),
        id: 5,
        item_id: 1,
        path: PathBuf::from("/media/profile5.mkv"),
        size: 1,
        mtime: 1,
        duration_ms: Some(1_000),
        container: Some("matroska".into()),
        video_codec: Some("hevc".into()),
        video_codec_tag: None,
        field_order: None,
        video_profile: Some("Main 10".into()),
        width: Some(3840),
        height: Some(2160),
        bit_depth: Some(10),
        hdr: Some("dolby_vision".into()),
        hdr_format: Some("Dolby Vision · Profile 5".into()),
        max_cll: None,
        max_fall: None,
        mastering_max_luminance: None,
        luminance_source: None,
        bitrate: Some(20_000_000),
        audio_streams: vec![],
        subtitle_streams: vec![],
        scanned_at: 1,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: Default::default(),
    }
}

#[tokio::test]
async fn manager_routes_misflagged_heavy_source_from_resolved_interlace_verdict() {
    use plurx_core::transcode::{Deinterlace, InterlaceVerdict};

    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let work = crate::test_tempdir().expect("work");
    let manager = TranscodeManager::new(
        store,
        work.path().to_owned(),
        EncoderCaps {
            qsv: true,
            ..EncoderCaps::default()
        },
        Pipeline::VppQsv,
    )
    .with_decoders(vec!["hevc".to_owned()]);
    let mut file = profile5_file();
    file.hdr = Some("hdr10".to_owned());
    file.hdr_format = Some("HDR10".to_owned());
    file.field_order = Some("tt".to_owned());
    let requested = manager.options_for_tone_map(
        Encoder::Qsv,
        &file,
        1080,
        0.0,
        None,
        None,
        None,
        ToneMap::Zscale,
        OutputGrade::Sdr,
    );
    assert_eq!(requested.pipeline, Pipeline::VppQsv);
    let mut probe = TranscodeManager::catalog_plan_probe(&file);
    probe["streams"][0]["field_order"] = serde_json::json!("tt");
    let facts = DecodeFacts::from_ffprobe_json(
        &probe,
        TranscodeManager::plan_source_identity(&file).expect("source"),
    )
    .expect("facts");
    for (verdict, pipeline, deinterlace) in [
        (
            InterlaceVerdict::FlagOverruled,
            Pipeline::VppQsv,
            Deinterlace::None,
        ),
        (
            InterlaceVerdict::FlagConfirmed,
            Pipeline::Cpu,
            Deinterlace::BwdifSendFrame,
        ),
        (
            InterlaceVerdict::IdetUnavailable,
            Pipeline::Cpu,
            Deinterlace::BwdifSendFrame,
        ),
    ] {
        let plan = manager
            .resolve_movie_plan_with_facts(
                &file,
                &requested,
                Encoder::Qsv,
                &facts.clone().with_interlace_verdict(verdict),
                &AttemptRestrictions::none(),
            )
            .expect("resolved plan");
        assert_eq!(plan.options().pipeline, pipeline, "{verdict:?}");
        assert_eq!(plan.deinterlace(), deinterlace, "{verdict:?}");
    }
}

#[tokio::test]
async fn media_offer_reports_resolved_pipeline_without_gating_unresolved_candidate() {
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let work = crate::test_tempdir().expect("work");
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_owned(),
        EncoderCaps {
            qsv: true,
            ..EncoderCaps::default()
        },
        Pipeline::VppQsv,
    )
    .with_decoders(vec!["hevc".to_owned()]);
    store
        .put_settings(&[(keys::HWACCEL, "qsv")])
        .await
        .expect("encoder preference");
    let mut file = profile5_file();
    file.hdr = Some("hdr10".to_owned());
    file.hdr_format = Some("HDR10".to_owned());
    file.field_order = Some("tt".to_owned());
    file.path = work.path().join("absent-heavy-source.mkv");
    let mut probe = TranscodeManager::catalog_plan_probe(&file);
    probe["streams"][0]["field_order"] = serde_json::json!("tt");
    file.id = seed_file_with_probe_at(
        &store,
        file.path.to_str().expect("path"),
        plurx_core::domain::ProbeResult {
            raw_json: Some(probe.to_string()),
            ..Default::default()
        },
    )
    .await;
    let requested = manager.options_for_tone_map(
        Encoder::Qsv,
        &file,
        1080,
        0.0,
        None,
        None,
        None,
        ToneMap::Zscale,
        OutputGrade::Sdr,
    );
    assert_eq!(
        requested.pipeline,
        Pipeline::VppQsv,
        "the request proposes GPU"
    );
    let plan = manager
        .resolve_movie_plan(&file, &requested, Encoder::Qsv)
        .await
        .expect("plan");
    assert_eq!(
        plan.options().pipeline,
        Pipeline::Cpu,
        "unverified interlace declines GPU"
    );
    let offer = manager
        .media_offer_probe(&file, 1080, 0.0, None, None, false)
        .await
        .expect("offer");
    assert_eq!(
        offer.pipeline,
        plan.options().pipeline.name(),
        "offer reports the resolved graph, not the GPU request"
    );
    assert!(!offer.cache_hit);

    // Resolution can fail while the ordinary offer remains usable. Preserve
    // that fallback without representing an unplanned GPU graph as actual.
    let item_id = store
        .get_file(file.id)
        .await
        .expect("seeded file lookup")
        .expect("seeded file")
        .item_id;
    file.path = work.path().join("absent-unresolved-source.mkv");
    file.id = store
        .upsert_file(
            item_id,
            file.path.to_str().expect("path"),
            1,
            1,
            &plurx_core::domain::ProbeResult {
                raw_json: Some("{}".to_owned()),
                ..Default::default()
            },
        )
        .await
        .expect("unresolved fixture file");
    assert!(manager
        .resolve_movie_plan(&file, &requested, Encoder::Qsv)
        .await
        .is_err());
    let unresolved = manager
        .media_offer_probe(&file, 1080, 0.0, None, None, false)
        .await
        .expect("existing fallback still offers");
    assert!(unresolved.pipeline.is_empty());
    assert!(!unresolved.cache_hit);
    assert_eq!(unresolved.target_supported, offer.target_supported);
    assert_eq!(unresolved.decoder_supported, offer.decoder_supported);
    assert_eq!(unresolved.encoder, offer.encoder);
    assert!(
        !file.path.exists(),
        "offer fanout never opens the absent source"
    );
}

#[tokio::test]
async fn active_sessions_do_not_refuse_an_eligible_media_offer() {
    let mut state = crate::http::source_actor_test_state();
    let root = crate::test_tempdir().expect("offer fixture");
    let source = root.path().join("source.mkv");
    std::fs::write(&source, b"source presence fixture").expect("source fixture");
    let file_id = seed_file_with_probe_at(
        &state.store,
        source.to_str().expect("UTF-8 source path"),
        plurx_core::domain::ProbeResult {
            container: Some("mkv".into()),
            video_codec: Some("h264".into()),
            width: Some(1280),
            height: Some(720),
            duration_ms: Some(60_000),
            ..Default::default()
        },
    )
    .await;
    let file = state
        .store
        .get_file(file_id)
        .await
        .expect("file read")
        .expect("file");
    assert!(state.availability.is_present(file_id, &source).await);
    let manager = TranscodeManager::new(
        Arc::clone(&state.store),
        root.path().join("scratch"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_decoders(vec!["h264".into()]);
    manager.scratch_bytes_free.store(1_000_000_000, Relaxed);
    manager.scratch_sampled_at_unix_ms.store(unix_ms(), Relaxed);
    state.transcode = Arc::new(manager);
    let request =
        crate::media_pool::MediaOfferRequest::new(&file, 720, 0, None, None, false, false)
            .expect("valid offer request");

    let idle = crate::media_pool::local_offer(&state, &request).await;
    assert!(idle.eligible, "fixture must offer: {:?}", idle.refusal_code);
    state
        .transcode
        .active_session_count
        .store(usize::MAX, Relaxed);
    let occupied = crate::media_pool::local_offer(&state, &request).await;
    assert!(
        occupied.eligible,
        "active sessions refused the offer: {:?}",
        occupied.refusal_code
    );
    assert_eq!(occupied.refusal_code, None);
    assert_eq!(
        occupied
            .io_pressure
            .expect("worker pressure observation")
            .egress_pressure,
        None
    );
    let snapshot = crate::media_pool::local_snapshot(&state).await;
    assert_eq!(crate::media_pool::placement_refusal(&snapshot), None);
}

#[test]
fn frozen_codec_evidence_changes_identity_without_rewriting_the_legacy_shape() {
    let file = profile5_file();
    let context = HlsContext {
        bandwidth: None,
        codec_facts: None,
        file_id: file.id,
        start_seconds: 0.0,
        media_origin_seconds: 0.0,
        codecs: "avc1.64001F".to_owned(),
        supplemental_codecs: None,
        frame_rate: None,
    };
    let kind = SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    let legacy_identity = serde_json::json!({
        "version": 2, "file": &file, "kind": &kind,
        "start_seconds": context.start_seconds,
        "media_origin_seconds": context.media_origin_seconds,
        "codecs": &context.codecs,
        "supplemental_codecs": &context.supplemental_codecs,
        "frame_rate": context.frame_rate,
    });
    let legacy = FrozenHlsPresentation::new(file.clone(), context.clone(), &kind);
    assert_eq!(
        legacy.contract_fingerprint,
        hex::encode(Sha256::digest(legacy_identity.to_string().as_bytes()))
    );
    let mut facts = FrozenHlsCodecFacts::audio(None, false, false);
    facts.bind_output_avc_init("avc1.64001F".to_owned());
    let proven = FrozenHlsPresentation::new(
        file,
        HlsContext {
            codec_facts: Some(facts),
            ..context
        },
        &kind,
    );
    assert_ne!(legacy.contract_fingerprint, proven.contract_fingerprint);
    assert!(legacy.context.codec_facts.is_none());
    assert!(
        proven.sealed_stable_master_contract.is_none(),
        "copy facts remain attempt media"
    );
}

#[test]
fn frozen_hls_presentation_fingerprint_covers_master_affecting_facts() {
    let file = profile5_file();
    let context = HlsContext {
        codec_facts: None,
        bandwidth: None,
        file_id: file.id,
        start_seconds: 12.5,
        media_origin_seconds: 12.5,
        codecs: "hvc1.2.4.L150.B0,mp4a.40.2".into(),
        supplemental_codecs: Some("dvh1.08.09".into()),
        frame_rate: Some(23_976.0 / 1_000.0),
    };
    let first = FrozenHlsPresentation::new(
        file.clone(),
        context.clone(),
        &SessionKind::Transcode { height: 1080 },
    );
    let identical = FrozenHlsPresentation::new(
        file.clone(),
        context.clone(),
        &SessionKind::Transcode { height: 1080 },
    );
    let changed = FrozenHlsPresentation::new(
        file,
        HlsContext {
            codecs: "avc1.640034,mp4a.40.2".into(),
            ..context
        },
        &SessionKind::Transcode { height: 1080 },
    );

    assert_eq!(first.contract_fingerprint, identical.contract_fingerprint);
    assert_ne!(first.contract_fingerprint, changed.contract_fingerprint);
}

#[test]
fn an_fmp4_avc_master_is_attempt_media_not_generation_metadata() {
    let file = profile5_file();
    let context = HlsContext {
        codec_facts: None,
        bandwidth: None,
        file_id: file.id,
        start_seconds: 0.0,
        media_origin_seconds: 0.0,
        codecs: "avc1.640034,mp4a.40.2".into(),
        supplemental_codecs: None,
        frame_rate: None,
    };
    let fmp4 = FrozenHlsPresentation::new(
        file.clone(),
        context.clone(),
        &SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        },
    );
    let mpeg_ts =
        FrozenHlsPresentation::new(file, context, &SessionKind::Transcode { height: 1080 });

    assert!(fmp4.sealed_stable_master_contract.is_none());
    assert!(mpeg_ts.sealed_stable_master_contract.is_some());
}

#[test]
fn a_rolling_transcode_freezes_the_rung_geometry() {
    let file = profile5_file();
    let presentation = FrozenHlsPresentation::new(
        file,
        HlsContext {
            codec_facts: None,
            bandwidth: None,
            file_id: 5,
            start_seconds: 0.0,
            media_origin_seconds: 0.0,
            codecs: "avc1.640034,mp4a.40.2".into(),
            supplemental_codecs: None,
            frame_rate: None,
        },
        &SessionKind::Transcode { height: 720 },
    );

    assert_eq!(presentation.file.width, Some(1280));
    assert_eq!(presentation.file.height, Some(720));
}

#[test]
fn a_rolling_transcode_of_an_unprobed_source_freezes_no_geometry() {
    let mut file = profile5_file();
    file.width = None;
    file.height = None;
    let presentation = FrozenHlsPresentation::new(
        file,
        HlsContext {
            codec_facts: None,
            bandwidth: None,
            file_id: 5,
            start_seconds: 0.0,
            media_origin_seconds: 0.0,
            codecs: "avc1.640034,mp4a.40.2".into(),
            supplemental_codecs: None,
            frame_rate: None,
        },
        &SessionKind::Transcode { height: 720 },
    );

    assert_eq!(presentation.file.width, None);
    assert_eq!(presentation.file.height, None);
}

#[test]
fn a_rolling_transcode_never_upscales_its_declaration() {
    let mut file = profile5_file();
    file.width = Some(640);
    file.height = Some(360);
    let presentation = FrozenHlsPresentation::new(
        file,
        HlsContext {
            codec_facts: None,
            bandwidth: None,
            file_id: 5,
            start_seconds: 0.0,
            media_origin_seconds: 0.0,
            codecs: "avc1.640034,mp4a.40.2".into(),
            supplemental_codecs: None,
            frame_rate: None,
        },
        &SessionKind::Transcode { height: 1080 },
    );

    assert_eq!(presentation.file.width, Some(640));
    assert_eq!(presentation.file.height, Some(360));
}

#[test]
fn normalized_rolling_and_vod_presentations_share_the_resolved_square_pixel_raster() {
    use plurx_core::transcode::*;
    let mut file = profile5_file();
    file.width = Some(1440);
    file.height = Some(1080);
    file.video_codec = Some("h264".to_owned());
    file.hdr = None;
    file.hdr_format = None;
    file.dolby_vision = Default::default();
    let facts = DecodeFacts::from_ffprobe_json(
        &serde_json::json!({"streams":[{
            "index":0,"codec_type":"video","codec_name":"h264","profile":"High",
            "width":1440,"height":1080,"sample_aspect_ratio":"4:3","pix_fmt":"yuv420p",
            "avg_frame_rate":"30/1","r_frame_rate":"30/1","color_transfer":"bt709"
        }]}),
        DecodeSourceIdentity::from_sha256("a".repeat(64)).expect("fixture identity"),
    )
    .expect("bound fixture facts");
    let caps = DecodeCapabilities::new(
        DecodeCapabilitySnapshotIdentity::new(
            "f".repeat(64),
            "fixture".to_owned(),
            Some("e".repeat(64)),
        )
        .expect("fixture build"),
        vec![],
        vec![SoftwareDecoder {
            codec: "h264".to_owned(),
            implementation: Some("h264".to_owned()),
        }],
    )
    .expect("fixture inventory");
    let options = TranscodeOptions {
        auto_quality_rate_profile: None,
        normalized_geometry: false,
        target_height: 1080,
        ..Default::default()
    };
    let request = TranscodeRequest::new(
        Encoder::Software,
        TranscodeMediaOptions::from_options(&file, &options),
    )
    .with_normalized_geometry();
    let plan = resolve_transcode(
        &request,
        &facts,
        &caps,
        &DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, None),
        &AttemptRestrictions::none(),
    )
    .expect("normalized fixture plan");
    let context = HlsContext {
        bandwidth: None,
        codec_facts: None,
        file_id: file.id,
        start_seconds: 0.0,
        media_origin_seconds: 0.0,
        codecs: "avc1.640034".to_owned(),
        supplemental_codecs: None,
        frame_rate: Some(30.0),
    };
    let rolling = FrozenHlsPresentation::from_contract(
        file.clone(),
        context,
        &SessionKind::Transcode { height: 1080 },
        Some(plan.output_contract()),
    );
    let vod =
        encoded_vod_presentation_file(file, 1080, OutputGrade::Sdr, Some(plan.output_contract()));
    assert_eq!(
        (rolling.file.width, rolling.file.height),
        (Some(1920), Some(1080))
    );
    assert_eq!(
        (vod.width, vod.height),
        (rolling.file.width, rolling.file.height)
    );
    assert!(
        rolling.sealed_stable_master_contract.is_none(),
        "new rolling presentation remains attempt-bound, not a proved codec init"
    );
}

#[test]
fn encoded_vod_presentation_never_mixes_source_width_with_requested_height() {
    let mut file = profile5_file();
    file.width = Some(640);
    file.height = Some(360);

    let presented = encoded_vod_presentation_file(file, 1080, OutputGrade::Sdr, None);

    assert_eq!(presented.width, Some(640));
    assert_eq!(presented.height, Some(360));
}

#[test]
fn encoded_vod_presentation_omits_both_unprobed_dimensions() {
    let mut file = profile5_file();
    file.width = None;
    file.height = None;

    let presented = encoded_vod_presentation_file(file, 1080, OutputGrade::Sdr, None);

    assert_eq!(presented.width, None);
    assert_eq!(presented.height, None);
}

#[test]
fn a_copy_session_keeps_the_source_geometry() {
    let file = profile5_file();
    let presentation = FrozenHlsPresentation::new(
        file,
        HlsContext {
            codec_facts: None,
            bandwidth: None,
            file_id: 5,
            start_seconds: 0.0,
            media_origin_seconds: 0.0,
            codecs: "hvc1.2.4.H150.90,mp4a.40.2".into(),
            supplemental_codecs: None,
            frame_rate: None,
        },
        &SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        },
    );

    assert_eq!(presentation.file.width, Some(3840));
    assert_eq!(presentation.file.height, Some(2160));
}

#[test]
fn frozen_frame_rate_prefers_average_and_rejects_zero_denominator() {
    let probe = serde_json::json!({
        "streams": [{
            "codec_type": "video",
            "avg_frame_rate": "24000/1001",
            "r_frame_rate": "60/1"
        }]
    })
    .to_string();
    let invalid_average = serde_json::json!({
        "streams": [{
            "codec_type": "video",
            "avg_frame_rate": "24000/0",
            "r_frame_rate": "30000/1001"
        }]
    })
    .to_string();

    assert_eq!(
        frozen_video_frame_rate(Some(&probe)),
        Some(24_000.0 / 1_001.0)
    );
    assert_eq!(
        frozen_video_frame_rate(Some(&invalid_average)),
        Some(30_000.0 / 1_001.0)
    );
}

#[test]
fn media_response_publication_maps_attempt_objects_without_url_inference() {
    use crate::playback_control::RollingResponseObject;

    assert_eq!(
        MediaResponsePublication::attempt_media("playlist", Some("video.m3u8")).rolling_object(),
        RollingResponseObject::VideoMediaPlaylist
    );
    assert_eq!(
        MediaResponsePublication::attempt_media(
            "segment-range-not-satisfiable",
            Some("segment-12.m4s")
        )
        .rolling_object(),
        RollingResponseObject::RangeNotSatisfiable
    );
    assert_eq!(
        MediaResponsePublication::generation_metadata("master-playlist").rolling_object(),
        RollingResponseObject::MasterPlaylist
    );
}

#[tokio::test]
async fn actor_first_media_hook_is_idempotent() {
    let dir = crate::test_tempdir().expect("session scratch");
    let session = Arc::new(test_session(dir.path().to_path_buf()));
    session.actor_prepublication_producer.store(true, Release);
    let (handoff, applied) = begin_first_media_publication_handoff(&session, "first-media-hook")
        .await
        .expect("first-media settlement capacity");
    handoff.settle_for_test(true);
    assert!(applied.await.expect("handoff application"));
    assert!(!session.actor_prepublication_producer.load(Acquire));
    assert!(session.first_media_handoff_applied.load(Acquire));

    let (duplicate, duplicate_applied) =
        begin_first_media_publication_handoff(&session, "first-media-hook")
            .await
            .expect("duplicate first-media settlement capacity");
    duplicate.settle_for_test(true);
    assert!(duplicate_applied
        .await
        .expect("duplicate handoff application"));
    assert!(session.first_media_handoff_applied.load(Acquire));
}

#[test]
fn successful_exit_probe_requires_exact_terminal_endlist_and_indexed_frontier() {
    let complete = completion_playlist_evidence(
        7,
        3,
        Some(
            b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nseg00000.ts\n\
                   #EXTINF:1.5,\nseg00001.ts\n#EXT-X-ENDLIST\n",
        ),
    );
    assert_eq!(complete.probe_sequence, 7);
    assert_eq!(complete.producer_attempt, 3);
    assert!(complete.end_list);
    assert_eq!(complete.final_segment, Some(1));
    assert_eq!(complete.final_end_ms, Some(3_500));

    for partial in [
        b"#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n".as_slice(),
        b"#EXTM3U\n#EXT-X-ENDLIST\n#EXTINF:2.0,\nseg00000.ts\n".as_slice(),
        b"not utf8: \xff\n".as_slice(),
    ] {
        let evidence = completion_playlist_evidence(8, 4, Some(partial));
        assert!(!evidence.end_list);
    }
}

#[test]
fn only_failed_closed_executor_exits_request_monitor_cleanup() {
    assert_eq!(
        PrepublicationExecutorExit::FailedClosed {
            producer_attempt: 7,
        }
        .monitor_cleanup_attempt(),
        Some(7)
    );
    for settled in [
        PrepublicationExecutorExit::ActorTerminal,
        PrepublicationExecutorExit::SessionGone,
        PrepublicationExecutorExit::ActorFailureApplied,
        PrepublicationExecutorExit::ActorCompletionApplied,
    ] {
        assert_eq!(settled.monitor_cleanup_attempt(), None, "{settled:?}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn specifically_configured_overlapping_source_root_wins_without_trusting_nested_links() {
    use std::os::unix::fs::symlink;

    let broad = crate::test_tempdir().expect("broad library root");
    let relocated = crate::test_tempdir().expect("relocated library root");
    let source = relocated.path().join("movie.mkv");
    tokio::fs::write(&source, b"bound source")
        .await
        .expect("source bytes");
    symlink(relocated.path(), broad.path().join("nas")).expect("configured relocation");
    let metadata = tokio::fs::metadata(&source).await.expect("source metadata");
    let mut file = profile5_file();
    file.path = broad.path().join("nas/movie.mkv");
    file.size = metadata.len() as i64;
    file.mtime = metadata
        .modified()
        .expect("modified time")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix modified time")
        .as_secs() as i64;

    assert!(
        pretranscode_source_snapshot(&file, &[broad.path().to_path_buf()])
            .await
            .is_none(),
        "an unconfigured nested symlink remains outside the broad root's authority"
    );
    assert!(
        pretranscode_source_snapshot(
            &file,
            &[broad.path().to_path_buf(), broad.path().join("nas"),],
        )
        .await
        .is_some(),
        "the longest explicitly configured root authorizes its canonical relocation"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn bound_source_rejects_same_size_same_mtime_path_replacement() {
    let root = crate::test_tempdir().expect("library root");
    let source = root.path().join("movie.mkv");
    tokio::fs::write(&source, b"original media")
        .await
        .expect("source bytes");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    let modified = metadata.modified().expect("source modified time");
    let mut file = profile5_file();
    file.path = source.clone();
    file.size = metadata.len() as i64;
    file.mtime = LocalSourceSnapshot::from_metadata(&metadata).modified_secs;
    let bound = pretranscode_source_snapshot(&file, &[root.path().to_path_buf()])
        .await
        .expect("bound source");

    let replacement = root.path().join("replacement.mkv");
    std::fs::write(&replacement, b"replaced media").expect("replacement bytes");
    let replacement_file = std::fs::OpenOptions::new()
        .write(true)
        .open(&replacement)
        .expect("replacement handle");
    replacement_file
        .set_times(std::fs::FileTimes::new().set_modified(modified))
        .expect("preserve mtime");
    std::fs::rename(&replacement, &source).expect("replace pathname");

    let replacement_metadata = std::fs::metadata(&source).expect("replacement metadata");
    assert_eq!(replacement_metadata.len(), metadata.len());
    assert_eq!(
        LocalSourceSnapshot::from_metadata(&replacement_metadata).modified_secs,
        file.mtime
    );
    assert_eq!(
        bound_source_snapshot(Some(&bound)).await,
        None,
        "the old descriptor cannot authorize bytes at a replaced pathname"
    );
}

#[test]
fn noncompatible_dolby_vision_is_never_guessed_through_zscale() {
    let profile5 = profile5_file();
    assert_eq!(TranscodeManager::needs_dovi_reshape(&profile5), Ok(true));

    let mut compatible = profile5.clone();
    compatible.hdr_format = Some("Dolby Vision · Profile 8 (HDR10-compatible)".into());
    assert_eq!(TranscodeManager::needs_dovi_reshape(&compatible), Ok(false));

    let mut unknown = profile5.clone();
    unknown.hdr_format = Some("Dolby Vision".into());
    assert!(TranscodeManager::needs_dovi_reshape(&unknown)
        .expect_err("unknown profile must be refused")
        .contains("unknown"));

    let mut unsupported = profile5;
    unsupported.hdr_format = Some("Dolby Vision · Profile 4".into());
    assert!(TranscodeManager::needs_dovi_reshape(&unsupported)
        .expect_err("unproven non-compatible profile must be refused")
        .contains("Profile 4"));
}

#[tokio::test]
async fn profile5_requires_the_probed_software_renderer_pair() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let caps = EncoderCaps {
        qsv: true,
        ..EncoderCaps::default()
    };
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        dir.path().to_path_buf(),
        caps.clone(),
        Pipeline::VppQsv,
    );
    let file = profile5_file();
    assert!(manager
        .encoder_for_file(&file, crate::process_control::ChildClass::Background)
        .await
        .expect_err("an unproved renderer must refuse before spawn")
        .contains("did not prove"));

    let manager = TranscodeManager::new(store, dir.path().join("proved"), caps, Pipeline::VppQsv)
        .with_dovi_reshape(true);
    manager
        .dovi_proofs
        .record(TranscodeManager::dovi_proof_key(&file), true);
    let encoder = manager
        .encoder_for_file(&file, crate::process_control::ChildClass::Background)
        .await
        .expect("proved route");
    assert_eq!(encoder, Encoder::Software);
    let opts = manager.options_for_tone_map(
        encoder,
        &file,
        1080,
        0.0,
        None,
        None,
        None,
        ToneMap::Zscale,
        OutputGrade::Sdr,
    );
    assert_eq!(opts.pipeline, Pipeline::DoviTonemapx);
    assert_eq!(opts.tone_map, ToneMap::Tonemapx);
    assert_eq!(manager.auto_height_for_file(Some(&file), None).await, 720);
}

/// A Profile 5 reshape on a node whose preferred encoder is hardware reads
/// the boot-measured pairing and spawns no capability probe. It used to probe
/// the pairing lazily on the first reshape: an unattributed child that no
/// session or job owned, on the Source exactly as locally.
#[tokio::test]
async fn the_first_profile5_reshape_on_a_hardware_node_spawns_no_capability_probe() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    store
        .put_settings(&[(keys::HWACCEL, "qsv")])
        .await
        .expect("prefer QSV");
    let dir = crate::test_tempdir().expect("work");
    let caps = EncoderCaps {
        qsv: true,
        ..EncoderCaps::default()
    };
    let file = profile5_file();
    let probes = || {
        crate::process_control::priority::spawns_of(crate::ffmpeg::DOVI_RESHAPE_CAPABILITY_PROBE)
    };
    for (proved, expected) in [
        (Vec::new(), Encoder::Software),
        (vec![Encoder::Qsv], Encoder::Qsv),
    ] {
        let manager = TranscodeManager::new(
            Arc::clone(&store),
            dir.path().join(expected.label()),
            caps.clone(),
            Pipeline::VppQsv,
        )
        .with_dovi_reshape(true)
        .with_dovi_reshape_hardware(proved);
        manager
            .dovi_proofs
            .record(TranscodeManager::dovi_proof_key(&file), true);
        let before = probes();
        let encoder = manager
            .encoder_for_file(&file, crate::process_control::ChildClass::Realtime)
            .await
            .expect("proved source");
        assert_eq!(encoder, expected, "the boot record decides the encoder");
        assert_eq!(
            manager
                .dovi_reshape_encoder_advisory_with_preference(&file, "qsv")
                .await,
            expected
        );
        assert_eq!(
            probes(),
            before,
            "a session start spawns no capability probe"
        );
    }
}

/// P-02: a Profile 5 pixel proof that did not finish is not a verdict. The
/// first start's probes fail (the source path does not exist, so ffmpeg
/// exits non-zero or cannot start at all); that start is refused as
/// transient, nothing is remembered, and the next start proves and proceeds.
/// Before the fix the failure was memoized as "not Dolby Vision" and every
/// later start of the title answered `unsupported_build` until restart.
#[tokio::test]
async fn an_unfinished_profile5_pixel_proof_is_transient_and_not_remembered() {
    use plurx_core::store::SqliteStore;
    use std::sync::atomic::Ordering;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        dir.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_dovi_reshape(true);
    let file = profile5_file();
    assert!(
        !file.path.exists(),
        "the stand-in source must be unreadable"
    );
    let key = TranscodeManager::dovi_proof_key(&file);
    let hooks = manager.test_hooks();

    let error = manager
        .encoder_for_file(&file, crate::process_control::ChildClass::Background)
        .await
        .expect_err("an unfinished proof must not start the encode");
    assert!(
        is_source_proof_pending_error(&error) && is_start_infrastructure_error(&error),
        "an unfinished proof is the transient start class: {error}"
    );
    assert!(unsupported_build_reason(&error).is_none(), "{error}");
    assert_eq!(
        manager.dovi_proofs.verdict(&key),
        None,
        "nothing remembered"
    );
    assert_eq!(hooks.dovi_pixel_proofs_run.load(Ordering::SeqCst), 1);

    hooks
        .dovi_pixel_proof_script
        .lock()
        .expect("script")
        .push_back(crate::ffmpeg::DoviPixelProof::Proved);
    let encoder = manager
        .encoder_for_file(&file, crate::process_control::ChildClass::Background)
        .await
        .expect("the second start proves and proceeds");
    assert_eq!(encoder, Encoder::Software);
    assert_eq!(manager.dovi_proofs.verdict(&key), Some(true));
    assert_eq!(hooks.dovi_pixel_proofs_run.load(Ordering::SeqCst), 2);
    manager
        .encoder_for_file(&file, crate::process_control::ChildClass::Background)
        .await
        .expect("the verdict is remembered");
    assert_eq!(
        hooks.dovi_pixel_proofs_run.load(Ordering::SeqCst),
        2,
        "a remembered verdict runs no probe"
    );

    // A refuted proof is a verdict: remembered, and the honest 501.
    let mut refuted = profile5_file();
    refuted.mtime = 2;
    hooks
        .dovi_pixel_proof_script
        .lock()
        .expect("script")
        .push_back(crate::ffmpeg::DoviPixelProof::Refuted);
    let error = manager
        .encoder_for_file(&refuted, crate::process_control::ChildClass::Background)
        .await
        .expect_err("a refuted proof refuses");
    assert!(unsupported_build_reason(&error).is_some(), "{error}");
    assert_eq!(
        manager
            .dovi_proofs
            .verdict(&TranscodeManager::dovi_proof_key(&refuted)),
        Some(false)
    );
}

/// The advertised ladder's ceiling runs ahead of the session start inside
/// one create. It reads the remembered pixel verdict and never opens the
/// proof: it used to run both 30-second probes at the background class, and
/// once an unfinished proof stopped being memoized the start then ran them a
/// second time at realtime — up to four probes inside one create, past the
/// clients' create deadline.
#[tokio::test]
async fn the_ladder_ceiling_never_starts_a_dovi_pixel_proof() {
    use plurx_core::store::SqliteStore;
    use std::sync::atomic::Ordering;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        dir.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_dovi_reshape(true);
    let file = profile5_file();
    let key = TranscodeManager::dovi_proof_key(&file);
    let hooks = manager.test_hooks();

    let unproven = manager
        .capability_height_ceiling_for_request(Some(&file), false)
        .await;
    assert_eq!(
        hooks.dovi_pixel_proofs_run.load(Ordering::SeqCst),
        0,
        "the ceiling must not open the pixel proof"
    );
    assert_eq!(manager.dovi_proofs.verdict(&key), None);

    // No verdict yet answers what the reshape reaches once proved, the only
    // outcome in which a rung is served.
    manager.dovi_proofs.record(key.clone(), true);
    assert_eq!(
        manager
            .capability_height_ceiling_for_request(Some(&file), false)
            .await,
        unproven
    );
    assert_eq!(
        manager
            .dovi_reshape_encoder_advisory_with_preference(&file, "")
            .await,
        manager
            .encoder_for_file(&file, crate::process_control::ChildClass::Realtime)
            .await
            .expect("proved")
    );
    let mut refuted = profile5_file();
    refuted.mtime = 2;
    manager
        .dovi_proofs
        .record(TranscodeManager::dovi_proof_key(&refuted), false);
    assert_eq!(
        manager
            .dovi_reshape_encoder_advisory_with_preference(&refuted, "")
            .await,
        Encoder::Software
    );
    assert_eq!(hooks.dovi_pixel_proofs_run.load(Ordering::SeqCst), 0);
}

/// The pure mapping: only two successful probes are a verdict.
#[test]
fn dovi_pixel_verdict_never_turns_a_probe_error_into_a_verdict() {
    use crate::ffmpeg::{dovi_pixel_verdict, DoviPixelProof};
    let frames = |hash: &str| Ok(vec![hash.to_owned()]);
    assert_eq!(
        dovi_pixel_verdict(frames("a"), frames("b")),
        DoviPixelProof::Proved
    );
    assert_eq!(
        dovi_pixel_verdict(frames("a"), frames("a")),
        DoviPixelProof::Refuted
    );
    for (enabled, disabled) in [
        (
            Err("Dolby Vision pixel probe timed out".to_owned()),
            frames("a"),
        ),
        (
            frames("a"),
            Err("starting Dolby Vision pixel probe: ENOENT".to_owned()),
        ),
        (
            Err("Dolby Vision pixel probe exited 1".to_owned()),
            Err("Dolby Vision pixel probe timed out".to_owned()),
        ),
    ] {
        let proof = dovi_pixel_verdict(enabled, disabled);
        assert!(
            matches!(proof, DoviPixelProof::Inconclusive(_)),
            "{proof:?}"
        );
        assert_eq!(proof.verdict(), None);
    }
    assert_eq!(DoviPixelProof::Proved.verdict(), Some(true));
    assert_eq!(DoviPixelProof::Refuted.verdict(), Some(false));
}

/// The grade predicate and the renderer predicate answer the same
/// question and must never drift.
///
/// `playback::dolby_vision_needs_rpu_render` decides whether `/decision`
/// may promise HDR10; `TranscodeManager::needs_dovi_reshape` decides
/// which renderer this daemon actually builds. If they disagree, a client
/// is promised a grade the encoder does not produce — an HDR10 badge over
/// a tone-mapped SDR picture, which plays, so nobody reports it.
#[test]
fn the_grade_predicate_and_the_renderer_predicate_agree() {
    let base = profile5_file();
    let variant = |label: Option<&str>, hdr: Option<&str>| {
        let mut file = base.clone();
        file.hdr = hdr.map(str::to_owned);
        file.hdr_format = label.map(str::to_owned);
        file
    };
    let cases = [
        (Some("Dolby Vision · Profile 5"), Some("dolby_vision")),
        (Some("Dolby Vision · Profile 4"), Some("dolby_vision")),
        (Some("Dolby Vision · Profile 7"), Some("dolby_vision")),
        (
            Some("Dolby Vision · Profile 8 (HDR10-compatible)"),
            Some("dolby_vision"),
        ),
        (
            Some("Dolby Vision · Profile 7 (HLG-compatible)"),
            Some("dolby_vision"),
        ),
        (Some("Dolby Vision"), Some("dolby_vision")),
        (None, Some("dolby_vision")),
        (None, Some("hdr10")),
        (None, Some("hlg")),
        (None, None),
    ];
    for (label, hdr) in cases {
        let file = variant(label, hdr);
        assert_eq!(
            plurx_core::playback::dolby_vision_needs_rpu_render(&file),
            TranscodeManager::needs_dovi_reshape(&file) == Ok(true),
            "the two predicates disagree about {label:?} / {hdr:?}"
        );
    }
}

/// The renderer a source's grade names and the pipeline the session
/// actually builds are the same choice, read from one function.
///
/// Both mistakes here are silent, and both are worse than a failure. The
/// Dolby graph handed ordinary PQ frames emits crushed shadows and
/// everything above roughly 70% clipped to white, at exit 0, with
/// correct-looking tags. The plain graph handed a Profile 5 base layer
/// puts a picture that is not an HDR10 grade in any sense on the wire
/// tagged as one. Nothing downstream can tell either from the real thing.
#[test]
fn the_hdr10_rung_builds_the_pipeline_its_route_names() {
    let base = profile5_file();
    let variant = |label: Option<&str>, hdr: Option<&str>| {
        let mut file = base.clone();
        file.hdr = hdr.map(str::to_owned);
        file.hdr_format = label.map(str::to_owned);
        file
    };
    let cases = [
        (
            Some("Dolby Vision · Profile 5"),
            Some("dolby_vision"),
            Some(Pipeline::DoviPassthrough),
        ),
        (
            Some("Dolby Vision · Profile 8 (HDR10-compatible)"),
            Some("dolby_vision"),
            Some(Pipeline::Hdr10Passthrough),
        ),
        (
            Some("Dolby Vision · Profile 7 (HDR10-compatible)"),
            Some("dolby_vision"),
            Some(Pipeline::Hdr10Passthrough),
        ),
        (None, Some("hdr10"), Some(Pipeline::Hdr10Passthrough)),
        (None, Some("hdr10plus"), Some(Pipeline::Hdr10Passthrough)),
        // No HDR10 rung exists for these, so no pipeline should be named.
        (None, Some("hlg"), None),
        (Some("Dolby Vision · Profile 7"), Some("dolby_vision"), None),
        (Some("Dolby Vision"), Some("dolby_vision"), None),
        (None, None, None),
    ];
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let manager = TranscodeManager::new(
        store,
        dir.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    for (label, hdr, expected) in cases {
        let file = variant(label, hdr);
        // Through the production selector, not a re-implementation of it:
        // a test that maps the route itself and asserts its own mapping
        // cannot notice `options_for_tone_map` drifting.
        let opts = manager.options_for_tone_map(
            Encoder::Software,
            &file,
            HDR10_HEIGHT,
            0.0,
            None,
            None,
            None,
            ToneMap::Zscale,
            OutputGrade::Hdr10,
        );
        let expected = expected.unwrap_or(Pipeline::Cpu);
        assert_eq!(opts.pipeline, expected, "{label:?} / {hdr:?}");
        // And whichever pipeline is named must admit the source it was
        // named for -- `handles` is the guard that keeps the Dolby graph
        // away from plain PQ and the plain graph away from an RPU.
        if expected != Pipeline::Cpu {
            assert!(
                expected.handles(transcode::routing_hdr(&file)),
                "{expected:?} refuses the source it was chosen for: {label:?} / {hdr:?}"
            );
            assert_eq!(expected.output_grade(), OutputGrade::Hdr10);
        }
    }
}

/// The HDR10 rung runs only at measured encoder/geometry points, and
/// everything else falls back to the SDR ladder rather than to a guess.
#[test]
fn the_hdr10_rungs_only_admit_the_geometries_they_were_measured_at() {
    let mut file = profile5_file();
    file.width = Some(3840);
    file.height = Some(2160);
    assert!(hdr10_rung_fits(&file, HDR10_HEIGHT, Encoder::Software));
    assert!(hdr10_rung_fits(&file, HDR10_HEIGHT, Encoder::Qsv));
    assert!(hdr10_rung_fits(&file, HDR10_4K_HEIGHT, Encoder::Qsv));
    assert!(!hdr10_rung_fits(&file, HDR10_4K_HEIGHT, Encoder::Software));
    for lower in [360, 480, 720, 900] {
        assert!(!hdr10_rung_fits(&file, lower, Encoder::Qsv), "{lower}");
    }

    // Never upscaled into: a 720p source at the 1080 rung produces a 720p
    // frame, which is not the geometry the codec string describes.
    let mut small = file.clone();
    small.width = Some(1280);
    small.height = Some(720);
    assert!(!hdr10_rung_fits(&small, HDR10_HEIGHT, Encoder::Software));

    // A 2.39:1 frame at 1080 high is past HEVC level 4.0's luma bound, so
    // x265 would encode it at level 5 and `HDR10_HLS_CODEC` would be
    // describing a stream that does not exist.
    let mut scope = file.clone();
    scope.width = Some(5760);
    scope.height = Some(2400);
    let (w, h) = plurx_core::transcode::output_size(&scope, HDR10_HEIGHT).expect("size");
    assert!(w * h > HDR10_MAX_LUMA_SAMPLES, "{w}x{h}");
    assert!(!hdr10_rung_fits(&scope, HDR10_HEIGHT, Encoder::Software));

    // An unprobed source has no geometry to check.
    let mut unprobed = file;
    unprobed.width = None;
    assert!(!hdr10_rung_fits(&unprobed, HDR10_HEIGHT, Encoder::Software));
}

#[test]
fn the_measured_qsv_sdr_reshape_keeps_profile5_at_four_k() {
    let file = profile5_file();
    assert_eq!(
        capability_height_for_encoder(Some(&file), Encoder::Qsv),
        MAX_HEIGHT
    );
    assert_eq!(
        capability_height_for_encoder(Some(&file), Encoder::Nvenc),
        AUTO_HARDWARE_PROBED_HEIGHT,
        "the QSV measurement must not widen an unmeasured family"
    );
    assert_eq!(
        capability_height_for_encoder(Some(&file), Encoder::Software),
        AUTO_SOFTWARE_HEIGHT
    );
}

/// The session's `CODECS` follows the grade, and its shape is what makes
/// the master emit `VIDEO-RANGE=PQ` (see `http::hls`, which is not
/// duplicated here).
#[test]
fn a_transcode_advertises_the_codec_its_grade_produces() {
    assert_eq!(
        transcoded_hls_codecs(OutputGrade::Sdr, 2160, Encoder::Software),
        "avc1,mp4a.40.2"
    );
    assert_eq!(
        transcoded_hls_codecs(OutputGrade::Hdr10, HDR10_HEIGHT, Encoder::Vaapi),
        "hvc1.2.4.H120.B0,mp4a.40.2",
        "VAAPI uses its measured constraint flags"
    );
    let hdr10 = transcoded_hls_codecs(OutputGrade::Hdr10, HDR10_HEIGHT, Encoder::Software);
    assert_eq!(hdr10, "hvc1.2.4.H120.90,mp4a.40.2");
    assert!(
        hdr10.starts_with("hvc1"),
        "the HDR attribute logic keys on this prefix: {hdr10}"
    );
    assert_eq!(
        transcoded_hls_codecs(OutputGrade::Hdr10, HDR10_4K_HEIGHT, Encoder::Qsv),
        "hvc1.2.4.H150.90,mp4a.40.2"
    );
}

/// The whole gate, exercised through the manager rather than asserted
/// about in pieces: what it takes to actually get the HDR10 rung, and the
/// four ways to lose it.
#[tokio::test]
async fn the_hdr10_grade_is_refused_until_every_precondition_is_proved() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let file = profile5_file();
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        dir.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_dovi_reshape(true)
    .with_dovi_passthrough(true);
    manager
        .dovi_proofs
        .record(TranscodeManager::dovi_proof_key(&file), true);

    // Everything proved, and asked for.
    assert_eq!(
        manager
            .hdr10_grade_for(&file, true, HDR10_HEIGHT, Encoder::Software, false)
            .await
            .expect("proved"),
        OutputGrade::Hdr10
    );
    // Not asked for: absent means not proven, and not proven tone-maps.
    assert_eq!(
        manager
            .hdr10_grade_for(&file, false, HDR10_HEIGHT, Encoder::Software, false)
            .await
            .expect("no request"),
        OutputGrade::Sdr
    );
    // Not the measured rung.
    assert_eq!(
        manager
            .hdr10_grade_for(&file, true, 2160, Encoder::Software, false)
            .await
            .expect("wrong rung"),
        OutputGrade::Sdr
    );
    // A plain HDR10 source on a node that proved only the Dolby renderer.
    // It must not borrow that proof: the Dolby graph applies an RPU this
    // file does not have, and emits a broken picture at exit 0 rather than
    // failing.
    let mut hdr10_source = file.clone();
    hdr10_source.hdr = Some("hdr10".into());
    hdr10_source.hdr_format = None;
    assert_eq!(
        manager
            .hdr10_grade_for(&hdr10_source, true, HDR10_HEIGHT, Encoder::Software, false)
            .await
            .expect("non-dv source"),
        OutputGrade::Sdr
    );
    // With the plain encode proved, the same file takes the plain rung —
    // and the pipeline the session builds for it is the plain graph, not
    // the Dolby one.
    let plain = TranscodeManager::new(
        Arc::clone(&store),
        dir.path().join("plain"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_hdr10_passthrough(true);
    assert_eq!(
        plain
            .hdr10_grade_for(&hdr10_source, true, HDR10_HEIGHT, Encoder::Software, false)
            .await
            .expect("plain rung"),
        OutputGrade::Hdr10
    );
    let plain_opts = plain.options_for_tone_map(
        Encoder::Software,
        &hdr10_source,
        HDR10_HEIGHT,
        0.0,
        None,
        None,
        None,
        ToneMap::Zscale,
        OutputGrade::Hdr10,
    );
    assert_eq!(plain_opts.pipeline, Pipeline::Hdr10Passthrough);
    assert_eq!(plain_opts.pipeline.output_grade(), OutputGrade::Hdr10);
    // A burn tone-maps. Subtitle white is a code value, and on a PQ output
    // it lands at the top of the curve — nominally 10,000 nits.
    assert_eq!(
        plain
            .hdr10_grade_for(&hdr10_source, true, HDR10_HEIGHT, Encoder::Software, true)
            .await
            .expect("burned"),
        OutputGrade::Sdr
    );
    // And the Dolby proof alone does not unlock the plain rung's QSV half:
    // `dovi_passthrough_qsv` is gated behind a filter this route never
    // uses, so reusing it would take the 4K rung off a stock-ffmpeg node.
    assert_eq!(
        plain
            .hdr10_grade_for(&hdr10_source, true, HDR10_HEIGHT, Encoder::Qsv, false)
            .await
            .expect("qsv unproved"),
        OutputGrade::Sdr
    );

    // Not proved by this build.
    let unproved = TranscodeManager::new(
        store,
        dir.path().join("unproved"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_dovi_reshape(true);
    assert_eq!(
        unproved
            .hdr10_grade_for(&file, true, HDR10_HEIGHT, Encoder::Software, false)
            .await
            .expect("unproved build"),
        OutputGrade::Sdr
    );

    // And the options the proved case actually builds.
    let opts = manager.options_for_tone_map(
        Encoder::Software,
        &file,
        HDR10_HEIGHT,
        0.0,
        None,
        None,
        None,
        ToneMap::Zscale,
        OutputGrade::Hdr10,
    );
    assert_eq!(opts.pipeline, Pipeline::DoviPassthrough);
    assert_eq!(opts.pipeline.output_grade(), OutputGrade::Hdr10);
    assert_eq!(opts.tone_map, ToneMap::None);
    assert_eq!(
        opts.effective_rate_control,
        EffectiveRateControl::Vbr,
        "x265 has no measured quality-mode setting"
    );
    // …and the SDR grade for the same file is the pre-M5 reshape rung,
    // untouched.
    let sdr = manager.options_for_tone_map(
        Encoder::Software,
        &file,
        HDR10_HEIGHT,
        0.0,
        None,
        None,
        None,
        ToneMap::Zscale,
        OutputGrade::Sdr,
    );
    assert_eq!(sdr.pipeline, Pipeline::DoviTonemapx);
    assert_eq!(sdr.tone_map, ToneMap::Tonemapx);
}

/// An HDR10 request is a different stream, so it cannot recover another
/// request's session through the idempotency key — and an SDR request
/// still fingerprints to exactly the string it always did.
#[test]
fn the_grade_is_part_of_a_request_identity() {
    let request = SessionRequest {
        split_audio: false,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        source_telemetry: None,
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        control_sequence: None,
        file_id: 5,
        playback_id: "player".into(),
        request_id: Some("attempt".into()),
        automatic: false,
        previous_session_id: None,
        reopen_reason: None,
        kind: SessionKind::Transcode { height: 1080 },
        start_seconds: 0.0,
        audio_index: None,
        audio_delivery: None,
        audio_claim: None,
        subtitle_burn: None,
        audio_offset_ms: 0,
        hdr10: false,
        presentation: Default::default(),
        block_budget_secs: None,
        transport: None,
    };
    let hdr10 = SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        hdr10: true,
        ..request.clone()
    };
    assert_ne!(
        request.intent_fingerprint("paul"),
        hdr10.intent_fingerprint("paul")
    );
    assert!(hdr10.intent_fingerprint("paul").contains("t1080+hdr10"));
    assert!(request.intent_fingerprint("paul").contains("\"t1080\""));
    assert_ne!(
        request.intent_fingerprint("old-name"),
        request.intent_fingerprint("new-name"),
        "the legacy process-local key keeps its global username scope"
    );
    assert_eq!(
        request.durable_intent_fingerprint(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 }
        ),
        request.clone().durable_intent_fingerprint(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 }
        ),
        "the replicated key is scoped by immutable user id, not username"
    );
    assert_ne!(
        request.durable_intent_fingerprint(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 }
        ),
        request.durable_intent_fingerprint(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 8 }
        ),
        "different durable users remain distinct"
    );
}

#[tokio::test]
async fn vaapi_plain_hdr10_proof_does_not_admit_dolby_burns_or_four_k() {
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let mut file = profile5_file();
    file.hdr = Some("hdr10".to_owned());
    file.hdr_format = None;
    file.id = seed_file_with_probe_at(
        &store,
        "/media/plain-hdr.mkv",
        plurx_core::domain::ProbeResult {
            raw_json: Some(
                serde_json::json!({"streams":[{"index":0,"codec_type":"video",
                "codec_name":"hevc","profile":"Main 10","width":3840,"height":2160,
                "pix_fmt":"yuv420p10le","color_transfer":"smpte2084","field_order":"progressive",
                "avg_frame_rate":"24/1","r_frame_rate":"24/1","disposition":{"attached_pic":0}}]})
                .to_string(),
            ),
            ..Default::default()
        },
    )
    .await;
    let manager = TranscodeManager::new(
        store,
        dir.path().to_owned(),
        EncoderCaps {
            vaapi: true,
            ..EncoderCaps::default()
        },
        Pipeline::Cpu,
    )
    .with_hdr10_passthrough_vaapi(true);
    assert_eq!(manager.hdr10_ceiling_with_preference("vaapi"), HDR10_HEIGHT);
    for (source, height, burn, expected) in [
        (file.clone(), HDR10_HEIGHT, false, OutputGrade::Hdr10),
        (file.clone(), HDR10_HEIGHT, true, OutputGrade::Sdr),
        (file.clone(), HDR10_4K_HEIGHT, false, OutputGrade::Sdr),
        (profile5_file(), HDR10_HEIGHT, false, OutputGrade::Sdr),
    ] {
        assert_eq!(
            manager
                .hdr10_grade_for_with_preference(
                    &source,
                    true,
                    height,
                    Encoder::Vaapi,
                    burn,
                    Encoder::Vaapi
                )
                .await
                .expect("grade"),
            expected
        );
    }
    let manager = manager.with_hdr10_passthrough_vaapi(false);
    assert_eq!(manager.hdr10_ceiling_with_preference("vaapi"), 0);
    assert_eq!(
        manager
            .hdr10_grade_for_with_preference(
                &file,
                true,
                HDR10_HEIGHT,
                Encoder::Vaapi,
                false,
                Encoder::Vaapi
            )
            .await
            .expect("unavailable graph"),
        OutputGrade::Sdr
    );
}

#[tokio::test]
async fn plain_qsv_hdr_ceiling_does_not_require_a_dolby_renderer() {
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let mut file = profile5_file();
    file.hdr = Some("hdr10".to_owned());
    file.hdr_format = None;
    let manager = TranscodeManager::new(
        store,
        dir.path().to_owned(),
        EncoderCaps {
            qsv: true,
            ..EncoderCaps::default()
        },
        Pipeline::Cpu,
    )
    .with_hdr10_passthrough(true)
    .with_hdr10_passthrough_qsv(true);
    assert!(!manager.dovi_passthrough_qsv);
    assert_eq!(
        manager
            .capability_height_ceiling_for_request(Some(&file), true)
            .await,
        HDR10_4K_HEIGHT
    );
}

#[tokio::test]
async fn vaapi_hdr10_cadence_contract_preserves_high_rate_sdr_and_refuses_stale_plans() {
    let mut file = profile5_file();
    file.hdr = Some("hdr10".into());
    file.hdr_format = None;
    for (average, nominal, admits) in [
        ("24000/1001", "24000/1001", true),
        ("30/1", "30/1", true),
        ("50/1", "50/1", false),
        ("60/1", "60/1", false),
        ("30/1", "60/1", false),
        ("0/0", "0/0", false),
    ] {
        // The seeding helper owns a library named L, so each independent
        // cadence case needs its own store rather than a duplicate library.
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let dir = crate::test_tempdir().expect("work");
        let manager = TranscodeManager::new(
            store.clone(),
            dir.path().to_owned(),
            EncoderCaps {
                vaapi: true,
                ..EncoderCaps::default()
            },
            Pipeline::Cpu,
        )
        .with_hdr10_passthrough_vaapi(true);
        let probe = serde_json::json!({"streams":[{"index":0,"codec_type":"video",
                "codec_name":"hevc","profile":"Main 10","width":3840,"height":2160,
                "pix_fmt":"yuv420p10le","color_transfer":"smpte2084","field_order":"progressive",
                "avg_frame_rate":average,"r_frame_rate":nominal,"disposition":{"attached_pic":0}}]});
        file.id = seed_file_with_probe_at(
            &store,
            &format!("/media/cadence-{}.mkv", file.id),
            plurx_core::domain::ProbeResult {
                raw_json: Some(probe.to_string()),
                ..Default::default()
            },
        )
        .await;
        let grade = manager
            .hdr10_grade_for_with_preference(
                &file,
                true,
                HDR10_HEIGHT,
                Encoder::Vaapi,
                false,
                Encoder::Vaapi,
            )
            .await
            .expect("grade");
        assert_eq!(grade == OutputGrade::Hdr10, admits, "{average}/{nominal}");
        assert_eq!(
            manager.vaapi_hdr10_source_fits(&file, HDR10_HEIGHT).await,
            admits
        );
        let facts = crate::decode_facts::legacy_ordinal_facts(
            &probe,
            TranscodeManager::plan_source_identity(&file).expect("identity"),
            0,
            Some(&DecodeCatalogMetadata::from_media_file(&file).expect("catalog")),
        )
        .expect("facts");
        let options = TranscodeOptions {
            target_height: HDR10_HEIGHT,
            pipeline: Pipeline::Hdr10Passthrough,
            ..Default::default()
        };
        let plan = manager.resolve_movie_plan_with_facts(
            &file,
            &options,
            Encoder::Vaapi,
            &facts,
            &AttemptRestrictions::none(),
        );
        if !admits {
            assert!(plan
                .expect_err("stale HDR preview must not encode")
                .contains("known cadence"));
        }
    }
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let manager = TranscodeManager::new(
        store.clone(),
        dir.path().to_owned(),
        EncoderCaps {
            vaapi: true,
            ..EncoderCaps::default()
        },
        Pipeline::Cpu,
    )
    .with_hdr10_passthrough_vaapi(true);
    file.id = i64::MAX;
    assert!(
        !manager.vaapi_hdr10_source_fits(&file, HDR10_HEIGHT).await,
        "missing cadence is not 24 fps"
    );
}

#[tokio::test]
async fn profile5_hdr10_keeps_the_proved_vaapi_encoder_and_grade() {
    for (renderer, hardware, source_proved, rate, hdr) in [
        (true, true, true, "24000/1001", true),
        (false, true, true, "24000/1001", false),
        (true, false, true, "24000/1001", false),
        (true, true, true, "60/1", false),
        (true, true, false, "24000/1001", false),
    ] {
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let work = crate::test_tempdir().expect("work");
        let mut file = profile5_file();
        let probe = serde_json::json!({"streams":[{"index":0,"codec_type":"video",
            "codec_name":"hevc","profile":"Main 10","width":3840,"height":2160,
            "pix_fmt":"yuv420p10le","field_order":"progressive",
            "avg_frame_rate":rate,"r_frame_rate":rate,"disposition":{"attached_pic":0}}]});
        file.id = seed_file_with_probe_at(
            &store,
            "/media/p5-vaapi.mkv",
            plurx_core::domain::ProbeResult {
                raw_json: Some(probe.to_string()),
                ..Default::default()
            },
        )
        .await;
        let manager = TranscodeManager::new(
            store,
            work.path().to_owned(),
            EncoderCaps {
                vaapi: true,
                ..EncoderCaps::default()
            },
            Pipeline::Cpu,
        )
        .with_dovi_reshape(true)
        .with_dovi_passthrough(renderer)
        .with_hdr10_passthrough_vaapi(hardware);
        manager
            .dovi_proofs
            .record(TranscodeManager::dovi_proof_key(&file), source_proved);
        if !source_proved {
            assert!(
                manager
                    .hdr10_grade_for_with_preference(
                        &file,
                        true,
                        HDR10_HEIGHT,
                        Encoder::Vaapi,
                        false,
                        Encoder::Vaapi
                    )
                    .await
                    .is_err(),
                "unproved source is refused"
            );
            assert!(
                manager
                    .encoder_and_grade_for_with_preference(
                        &file,
                        true,
                        HDR10_HEIGHT,
                        false,
                        "vaapi"
                    )
                    .await
                    .is_err(),
                "the complete route cannot borrow another source's proof"
            );
            continue;
        }
        let grade = manager
            .hdr10_grade_for_with_preference(
                &file,
                true,
                HDR10_HEIGHT,
                Encoder::Vaapi,
                false,
                Encoder::Vaapi,
            )
            .await
            .expect("grade");
        assert_eq!(
            grade == OutputGrade::Hdr10,
            hdr,
            "renderer={renderer}, hardware={hardware}, rate={rate}"
        );
        let (encoder, grade) = manager
            .encoder_and_grade_for_with_preference(&file, true, HDR10_HEIGHT, false, "vaapi")
            .await
            .expect("route");
        assert_eq!(grade == OutputGrade::Hdr10, hdr, "full preferred resolver");
        if hdr {
            assert_eq!((encoder, grade), (Encoder::Vaapi, OutputGrade::Hdr10));
            let options = manager.options_for_tone_map(
                encoder,
                &file,
                HDR10_HEIGHT,
                0.0,
                None,
                None,
                None,
                ToneMap::None,
                grade,
            );
            assert_eq!(options.pipeline, Pipeline::DoviPassthrough);
            assert!(options.pipeline.pairs_with(encoder));
            assert_eq!(
                manager
                    .capability_height_ceiling_for_preference(Some(&file), true, "vaapi")
                    .await,
                HDR10_HEIGHT
            );
        }
    }
}

#[tokio::test]
async fn recovered_vod_copy_keeps_hdr_grade_without_a_processed_profile_marker() {
    for hdr in [None, Some("hdr10"), Some("hlg")] {
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let base = crate::test_tempdir().expect("session");
        let file_id = seed_file_with_probe_at(
            &store,
            "/media/recovered.mkv",
            plurx_core::domain::ProbeResult {
                duration_ms: Some(4000),
                width: Some(1920),
                height: Some(1080),
                video_codec: Some("hevc".into()),
                hdr: hdr.map(str::to_owned),
                ..Default::default()
            },
        )
        .await;
        let manager = TranscodeManager::new(
            store,
            base.path().to_owned(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        manager
            .install_vod_http_test_session("recovered-hdr", file_id, base.path())
            .await;
        let recovered = manager
            .recover("recovered-hdr")
            .await
            .expect("attached session");
        assert_eq!(
            recovered.grade,
            if hdr.is_some() {
                OutputGrade::Hdr10
            } else {
                OutputGrade::Sdr
            }
        );
        assert_eq!(recovered.processed_dv_profile, None);
        assert_eq!(recovered.encoder, "vod");
    }
}

#[tokio::test]
async fn macos_manager_freezes_selected_identity_and_keeps_saved_choice_on_probe_failure() {
    use plurx_core::transcode::{
        MacosProcessingAvailability as Availability, MacosProcessingContext,
        MacosProcessingIdentity,
    };
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let manager = TranscodeManager::new(
        store.clone(),
        dir.path().to_owned(),
        EncoderCaps {
            videotoolbox: true,
            ..EncoderCaps::default()
        },
        Pipeline::Cpu,
    )
    .with_decoders(vec!["hevc".to_owned()]);
    let mut file = profile5_file();
    file.hdr = None;
    file.hdr_format = None;
    file.video_profile = Some("Main".into());
    file.bit_depth = Some(8);
    let probe = serde_json::json!({"streams":[{"index":0,"codec_type":"video",
        "codec_name":"hevc","profile":"Main","width":3840,"height":2160,
        "pix_fmt":"yuv420p","color_transfer":"bt709","color_primaries":"bt709",
        "color_space":"bt709","color_range":"tv","field_order":"progressive",
        "sample_aspect_ratio":"1:1","avg_frame_rate":"24/1","r_frame_rate":"24/1",
        "disposition":{"attached_pic":0}}]});
    file.id = seed_file_with_probe_at(
        &store,
        "/media/mac-manager.mkv",
        plurx_core::domain::ProbeResult {
            raw_json: Some(probe.to_string()),
            ..Default::default()
        },
    )
    .await;
    let identity = MacosProcessingIdentity::new(
        "1".repeat(64),
        "2".repeat(64),
        "3".repeat(64),
        "4".repeat(64),
        "test-os".into(),
        "arm64".into(),
        "Apple test SoC".into(),
    )
    .expect("identity");
    let context = MacosProcessingContext::new(
        false,
        identity.clone(),
        Availability::Available,
        Availability::Available,
    );
    manager.macos_video_probe.publish_context_for_test(&context);
    manager
        .apply_macos_video_processing_setting(true)
        .await
        .expect("save independent of probe preference");
    let options = TranscodeOptions {
        target_height: 1080,
        pipeline: Pipeline::Cpu,
        ..Default::default()
    };
    let selected = manager
        .resolve_movie_plan(&file, &options, Encoder::VideoToolbox)
        .await
        .expect("plan");
    assert_eq!(selected.options().pipeline, Pipeline::VtScaleSdr);
    let frozen_digest = selected.plan_digest();
    manager
        .macos_video_probe
        .publish_context_for_test(&MacosProcessingContext::new(
            false,
            identity,
            Availability::Unavailable,
            Availability::Unavailable,
        ));
    let fallback = manager
        .resolve_movie_plan(&file, &options, Encoder::VideoToolbox)
        .await
        .expect("fallback");
    assert_eq!(fallback.options().pipeline, Pipeline::Cpu);
    assert!(fallback.macos_processing_identity().is_none());
    assert!(
        manager.macos_video_processing_enabled(),
        "probe failure must not rewrite saved true"
    );
    assert_eq!(
        selected.options().pipeline,
        Pipeline::VtScaleSdr,
        "in-flight plan stays frozen"
    );
    assert_eq!(selected.plan_digest(), frozen_digest);
    assert_ne!(
        fallback.plan_digest(),
        frozen_digest,
        "new CPU work cannot reuse native identity"
    );
    manager.macos_video_probe.publish_context_for_test(&context);
    let retry = manager
        .resolve_movie_processing_retry(
            &file,
            &options,
            Encoder::VideoToolbox,
            Pipeline::VtScaleSdr,
        )
        .await
        .expect("existing retry fallback");
    assert_eq!(
        retry.options().pipeline,
        Pipeline::Cpu,
        "failed processing must not be reselected"
    );
    assert!(retry.macos_processing_identity().is_none());
    assert!(manager.macos_video_processing_enabled());
    let next = manager
        .resolve_movie_plan(&file, &options, Encoder::VideoToolbox)
        .await
        .expect("new independent plan");
    assert_eq!(
        next.options().pipeline,
        Pipeline::VtScaleSdr,
        "retry exclusion is attempt-local"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn macos_launch_binds_frozen_plan_to_canonical_encoder_across_alias_retarget() {
    use plurx_core::transcode::{
        MacosProcessingAvailability as Availability, MacosProcessingContext,
        MacosProcessingIdentity,
    };
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = crate::test_tempdir().expect("private encoder objects");
    let encoder_a = dir.path().join("encoder-a");
    let encoder_b = dir.path().join("encoder-b");
    let alias = dir.path().join("configured-encoder");
    for (path, marker) in [(&encoder_a, "encoder-A"), (&encoder_b, "encoder-B")] {
        std::fs::write(path, format!("#!/bin/sh\nprintf '{marker}\n'\n"))
            .expect("encoder stand-in");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .expect("executable stand-in");
    }
    symlink(&encoder_a, &alias).expect("configured alias A");
    let captured_a =
        crate::ffmpeg::EncodedExecutable::capture_program(alias.to_str().expect("alias path"))
            .await
            .expect("capture A");
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let manager = TranscodeManager::new(
        store,
        dir.path().join("work"),
        EncoderCaps {
            videotoolbox: true,
            ..EncoderCaps::default()
        },
        Pipeline::Cpu,
    )
    .with_decoders(vec!["hevc".into()]);
    let mut file = profile5_file();
    file.hdr = None;
    file.hdr_format = None;
    file.video_profile = Some("Main".into());
    file.bit_depth = Some(8);
    let probe = serde_json::json!({"streams":[{"index":0,"codec_type":"video",
        "codec_name":"hevc","profile":"Main","width":3840,"height":2160,
        "pix_fmt":"yuv420p","color_transfer":"bt709","color_primaries":"bt709",
        "color_space":"bt709","color_range":"tv","field_order":"progressive",
        "sample_aspect_ratio":"1:1","avg_frame_rate":"24/1","r_frame_rate":"24/1",
        "disposition":{"attached_pic":0}}]});
    let facts = DecodeFacts::from_ffprobe_json(
        &probe,
        TranscodeManager::plan_source_identity(&file).expect("source"),
    )
    .expect("complete SDR facts");
    let identity = MacosProcessingIdentity::new(
        captured_a.digest.clone(),
        "2".repeat(64),
        "3".repeat(64),
        "4".repeat(64),
        "test-os".into(),
        "arm64".into(),
        "Apple test SoC".into(),
    )
    .expect("frozen report A");
    manager
        .macos_video_probe
        .publish_context_for_test(&MacosProcessingContext::new(
            true,
            identity,
            Availability::Available,
            Availability::Available,
        ));
    manager.set_macos_video_processing_enabled(true);
    let options = TranscodeOptions {
        target_height: 1080,
        pipeline: Pipeline::Cpu,
        ..Default::default()
    };
    let plan = manager
        .resolve_movie_plan_with_facts(
            &file,
            &options,
            Encoder::VideoToolbox,
            &facts,
            &AttemptRestrictions::none(),
        )
        .expect("selected Mac plan A");
    assert_eq!(plan.options().pipeline, Pipeline::VtScaleSdr);
    let frozen = capture_macos_plan_executable(&plan, alias.to_str().expect("alias path"))
        .await
        .expect("matched launch accepted")
        .expect("Mac executable capture");
    assert!(frozen.matches_macos_plan(&plan));
    assert!(frozen.is_current().await);
    // Exercise the actual portable owner without a hardware child: a matched
    // capture reaches its elapsed-budget yield after normal resume inspection.
    let output_path = std::fs::canonicalize(dir.path())
        .expect("canonical output parent")
        .join("portable-output");
    std::fs::create_dir(&output_path).expect("portable staging");
    let output_directory = plurx_core::fs_secure::SecureDirectory::open(&output_path)
        .await
        .expect("held portable staging");
    let request = PortableProduction {
        file: &file,
        opts: &options,
        plan: &plan,
        deadline: Instant::now(),
        yield_to_offline: false,
        cancelled: None,
        offline_package_id: None,
        offline_claim_generation: None,
        publication_fence: None,
        pretranscode_fence: None,
        expected_policy_generation: None,
        expected_source_snapshot: None,
        bound_source: None,
    };
    with_producer_ffmpeg_for_test(alias.to_str().expect("alias path"));
    let accepted = manager
        .produce_into(&output_directory, "mac-portable-A", &request, None)
        .await
        .expect("matched portable encoder accepted");
    assert!(matches!(
        accepted,
        ProductionProgress::Yielded("production_deadline")
    ));
    let resumed_part = output_path.join(crate::produce::part_dir(0));
    std::fs::create_dir(&resumed_part).expect("resumed part marker");
    let marker = resumed_part.join("existing-A-state");
    std::fs::write(&marker, b"do not resume or replace under B").expect("resumed state");
    std::fs::remove_file(&alias).expect("retarget configured alias");
    symlink(&encoder_b, &alias).expect("configured alias B");
    assert_eq!(
        frozen.path,
        std::fs::canonicalize(&encoder_a).expect("canonical A")
    );
    assert!(
        frozen.is_current().await,
        "alias retarget cannot mutate frozen A"
    );
    let output = crate::ffmpeg::bounded_command_output_cancellable(
        tokio::process::Command::new(&frozen.path),
        Duration::from_secs(2),
        1024,
        "frozen Mac encoder fixture",
        None,
        crate::process_control::ChildWork::background("frozen Mac encoder fixture"),
    )
    .await
    .expect("bounded launch of actual captured program");
    assert_eq!(
        output.stdout, b"encoder-A\n",
        "launch uses A, never the retargeted alias B"
    );
    let refusal = capture_macos_plan_executable(&plan, alias.to_str().expect("alias path"))
        .await
        .expect_err("new B capture cannot execute frozen Mac plan A");
    assert!(refusal.starts_with("macos_processing_implementation_changed:"));
    let captured_b =
        crate::ffmpeg::EncodedExecutable::capture_program(alias.to_str().expect("alias path"))
            .await
            .expect("capture B");
    assert!(!captured_b.matches_macos_plan(&plan));
    let offline_refusal = manager
        .produce_into(&output_directory, "mac-portable-A", &request, None)
        .await
        .expect_err("actual portable owner rejects B before resuming A state");
    assert!(offline_refusal.starts_with("macos_processing_implementation_changed:"));
    assert_eq!(
        std::fs::read(&marker).expect("preserved resumed state"),
        b"do not resume or replace under B"
    );
    // Returning the configured alias to A must not rehabilitate a part from
    // a rejected attempt. Invalidate a real older completion, replace bytes
    // with the identical shape, and force bounded cleanup to fail.
    std::fs::remove_file(&alias).expect("restore configured alias");
    symlink(&encoder_a, &alias).expect("configured alias restored to A");
    let part_dir = output_directory
        .open_child_directory(&crate::produce::part_dir(0))
        .await
        .expect("retained part capability");
    part_dir
        .atomic_write_child(
            "index.m3u8",
            b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:1.000,\nseg00000.ts\n#EXT-X-ENDLIST\n",
        )
        .await
        .expect("valid retained playlist");
    part_dir
        .atomic_write_child("seg00000.ts", b"old A bytes")
        .await
        .expect("old part bytes");
    let shape = read_validated_part(&part_dir, MAX_PRETRANSCODE_PART_PLAYLIST_BYTES)
        .await
        .expect("valid old part")
        .shape;
    let receipt = crate::decoder_health::ProducerHealthReceipt::unobserved(
        plan.plan_digest(),
        crate::decoder_health::ExitDisposition::CleanEnd,
    );
    retain_part_health_checked(&part_dir, &shape, &receipt, Some(&captured_a.digest))
        .await
        .expect("old positive completion");
    invalidate_mac_part_completion(&part_dir)
        .await
        .expect("invalidate before replacement child");
    part_dir
        .atomic_write_child("seg00000.ts", b"bad B bytes")
        .await
        .expect("same-shaped rejected part bytes");
    std::fs::create_dir_all(resumed_part.join("too/deep/for/cleanup"))
        .expect("deterministic bounded cleanup failure");
    assert!(
        remove_staged_child(&output_directory, &crate::produce::part_dir(0))
            .await
            .is_err()
    );
    assert!(quarantine_remove_cache_tree(&output_path, 1).await.is_err());
    assert!(
        output_path.is_dir(),
        "failed outer cleanup restores the staging name"
    );
    for _ in 0..2 {
        let retained_refusal = manager
            .produce_into(&output_directory, "mac-portable-A", &request, None)
            .await
            .expect_err("restored A cannot resume rejected bytes after failed cleanup");
        assert!(retained_refusal.contains("removing retained directory"));
        assert_eq!(
            std::fs::read(resumed_part.join("seg00000.ts")).expect("rejected bytes remain"),
            b"bad B bytes"
        );
    }
    std::fs::remove_dir_all(resumed_part.join("too")).expect("allow normal cleanup");
    let repaired = manager
        .produce_into(&output_directory, "mac-portable-A", &request, None)
        .await
        .expect("owner discards incomplete bytes once cleanup succeeds");
    assert!(matches!(
        repaired,
        ProductionProgress::Yielded("production_deadline")
    ));
    assert!(
        !resumed_part.exists(),
        "rejected bytes are never adopted as a completed part"
    );
    manager.set_macos_video_processing_enabled(false);
    let ordinary = manager
        .resolve_movie_plan_with_facts(
            &file,
            &options,
            Encoder::VideoToolbox,
            &facts,
            &AttemptRestrictions::none(),
        )
        .expect("ordinary incumbent plan");
    assert!(captured_b.matches_macos_plan(&ordinary));
    assert!(
        capture_macos_plan_executable(&ordinary, "nonexistent-unused-encoder")
            .await
            .expect("ordinary plan retains existing selection")
            .is_none()
    );
}

#[tokio::test]
async fn local_vod_text_plan_uses_retained_engine_font_authority() {
    use plurx_core::transcode::{
        MacosProcessingAvailability as Availability, MacosProcessingContext, MacosProcessingGraph,
        MacosProcessingIdentity, SubtitleBurn,
    };
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let dir = crate::test_tempdir().expect("work");
    let manager = TranscodeManager::new(
        store,
        dir.path().to_owned(),
        EncoderCaps {
            videotoolbox: true,
            ..EncoderCaps::default()
        },
        Pipeline::Cpu,
    )
    .with_decoders(vec!["hevc".to_owned()]);
    let mut file = profile5_file();
    file.hdr = None;
    file.hdr_format = None;
    file.video_profile = Some("Main".into());
    file.bit_depth = Some(8);
    let probe = serde_json::json!({"streams":[{"index":0,"codec_type":"video",
        "codec_name":"hevc","profile":"Main","width":3840,"height":2160,
        "pix_fmt":"yuv420p","color_transfer":"bt709","color_primaries":"bt709",
        "color_space":"bt709","color_range":"tv","field_order":"progressive",
        "sample_aspect_ratio":"1:1","avg_frame_rate":"24/1","r_frame_rate":"24/1",
        "disposition":{"attached_pic":0}}]});
    let facts = DecodeFacts::from_ffprobe_json(
        &probe,
        TranscodeManager::plan_source_identity(&file).expect("source"),
    )
    .expect("facts");
    let identity = MacosProcessingIdentity::new(
        "1".repeat(64),
        "2".repeat(64),
        "3".repeat(64),
        "4".repeat(64),
        "test-os".into(),
        "arm64".into(),
        "Apple test SoC".into(),
    )
    .expect("identity");
    let digest = "a".repeat(64);
    let context = MacosProcessingContext::new(
        false,
        identity.clone(),
        Availability::Available,
        Availability::Available,
    )
    .with_graph(MacosProcessingGraph::SdrTextBurn, Availability::Available);
    manager
        .macos_video_probe
        .publish_context_with_fonts_for_test(&context, Some(digest.clone()));
    manager
        .apply_macos_video_processing_setting(true)
        .await
        .expect("saved preference");
    let options = TranscodeOptions {
        target_height: 1080,
        pipeline: Pipeline::Cpu,
        subtitle_burn: Some(SubtitleBurn {
            subtitle_index: 0,
            bitmap: false,
        }),
        subtitle_file: Some("/dev/fd/5".into()),
        ..Default::default()
    };
    let selected = manager
        .resolve_held_movie_plan_facts_with_fonts(
            &file,
            &options,
            Encoder::VideoToolbox,
            Ok(facts.clone()),
            Some(&digest),
        )
        .await
        .expect("held font plan");
    assert_eq!(selected.options().pipeline, Pipeline::VtScaleSdr);
    assert_eq!(
        selected.macos_processing_identity(),
        Some(&identity.with_text_fonts(digest.clone()))
    );
    let frozen = selected.plan_digest();
    for authority in [None, Some("b".repeat(64))] {
        let refused = manager
            .resolve_held_movie_plan_facts_with_fonts(
                &file,
                &options,
                Encoder::VideoToolbox,
                Ok(facts.clone()),
                authority.as_deref(),
            )
            .await
            .expect("CPU plan");
        assert_eq!(refused.options().pipeline, Pipeline::Cpu);
        assert_ne!(refused.plan_digest(), frozen);
    }
    assert_eq!(
        selected.plan_digest(),
        frozen,
        "new font decisions cannot mutate the retained recipe"
    );
}
