struct CopyPreparationAuthority;

#[tokio::test]
async fn manual_copy_queued_metadata_and_unsupported_versions_refuse_before_publication() {
    use plurx_core::store::background_jobs::*;
    let base = crate::test_tempdir().expect("manual metadata");
    let path = base.path().join("source.mkv");
    std::fs::copy(fixture_file().path, &path).expect("owned source");
    let file = media_file_at(path, 12_000);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = store.create_library(&plurx_core::domain::NewLibrary {
        name: "metadata".into(), kind: plurx_core::domain::LibraryKind::Movies,
        paths: vec![base.path().to_owned()], anime: false,
    }).await.expect("library");
    let item = store.insert_item(&plurx_core::domain::NewItem {
        library_id: library.id, kind: plurx_core::domain::ItemKind::Movie,
        parent_id: None, title: "metadata".into(), year: None,
        season_number: None, episode_number: None,
    }).await.expect("item");
    let mut probe = plurx_core::domain::ProbeResult {
        duration_ms: file.duration_ms, container: file.container.clone(),
        video_codec: file.video_codec.clone(), width: file.width, height: file.height,
        bit_depth: file.bit_depth, video_profile: file.video_profile.clone(),
        ..Default::default()
    };
    assert_eq!(store.upsert_file(item, &file.path.to_string_lossy(), file.size, file.mtime,
        &probe).await.expect("file"), file.id);
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store), base.path().join("work"),
        plurx_core::transcode::EncoderCaps::default(), plurx_core::transcode::Pipeline::Cpu,
    ).with_cache(base.path().join("cache"), "metadata-test".into(), "test-local".into());
    let mut manual = request("metadata", 0.0);
    manual.audio_claim = Some(plurx_core::playback::audio::AudioClaim { hls_truehd_sample_entry: None,
            muxed_copy: None,
        decoders: vec!["aac".into()], sinks: vec![],
    });
    manual.audio_delivery = Some(plurx_core::playback::audio::resolve_audio(
        None, &manual.audio_claim.as_ref().expect("claim").profile(),
        plurx_core::playback::audio::AudioRoute::Progressive, 0,
    ));
    // A copy larger than the whole retained-output budget can never be
    // published: it is not queued at all.
    let mut cramped = settings();
    cramped.output_budget_bytes = u64::try_from(file.size).expect("size") - 1;
    assert_eq!(
        manager.enqueue_copy_output(&manual, &file, &cramped).await.expect("refusal"),
        None,
    );
    assert!(store.list_jobs(JobQuery { node_id: None, state: None,
        kind: Some(JobKind::CopyOutputPrepare), after_id: None, limit: 10,
    }).await.expect("jobs").jobs.is_empty(), "nothing unrunnable is queued");
    manager.enqueue_copy_output(&manual, &file, &settings()).await.expect("enqueue");
    let mut jobs = store.list_jobs(JobQuery { node_id: None, state: None,
        kind: Some(JobKind::CopyOutputPrepare), after_id: None, limit: 10,
    }).await.expect("jobs").jobs;
    assert_eq!(jobs.len(), 1);
    let job = jobs.remove(0);
    let original = job.supported_payload().expect("supported v2");
    for (version, geometry) in [(3, false), (1, false), (2, true)] {
        let mut changed = original.clone();
        if let JobPayload::CopyOutputPrepare { copy_output_version, intent, .. } = &mut changed {
            *copy_output_version = version; intent.normalized_geometry = geometry;
        }
        assert!(changed.validate().is_err(), "closed version/geometry contract");
    }
    let now = crate::media_sessions::unix_ms();
    let claimed = match store.claim_job(ClaimJob {
        job_id: job.id.clone(), expected_revision: job.revision,
        node_id: "test-local".into(), boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(), kind: JobKind::CopyOutputPrepare,
        payload_version: 1, now_ms: now, dispatched_at_ms: now,
    }).await.expect("claim") {
        ClaimOutcome::Claimed { job } => job,
        other => panic!("claim {other:?}"),
    };
    // Real store metadata replacement, not a changed local test struct; the
    // existing size/mtime trigger correctly leaves this job running.
    probe.container = Some("mp4".into());
    store.upsert_file(item, &file.path.to_string_lossy(), file.size, file.mtime, &probe)
        .await.expect("metadata replacement");
    assert_eq!(store.background_job(&job.id).await.expect("job").expect("row").state,
        JobState::Running);
    let current = store.get_file(file.id).await.expect("file").expect("row");
    let active = crate::background_jobs::ActiveBackgroundJob::start(
        Arc::clone(&store), Arc::new(CopyPreparationAuthority), claimed.token.clone().expect("token"),
        tokio::time::Instant::now() + Duration::from_secs(30), JobKind::CopyOutputPrepare,
    ).await.expect("owner");
    let admission = manager.admit_fragment().await.expect("background admission");
    let error = manager.produce_copy_output_job(&current, &claimed, active.fence(),
        &admission, Instant::now() + Duration::from_secs(20)).await.expect_err("metadata refusal");
    assert_eq!(
        error,
        crate::background_jobs::PreparationError::Fail("manual_copy_source_metadata_changed")
    );
    assert_ne!(store.background_job(&job.id).await.expect("job").expect("row").state,
        JobState::Succeeded, "no historical completion or private publication");
    active.finish().await;
}

#[tokio::test]
async fn manual_copy_manager_queue_worker_and_matching_new_attachment_use_only_local_settled_proof() {
    use plurx_core::store::background_jobs::*;
    let base = crate::test_tempdir().expect("manual copy");
    let path = base.path().join("source.mkv");
    std::fs::copy(fixture_file().path, &path).expect("owned source");
    let (serve, file) = serve_on_file(base.path(), media_file_at(path, 12_000)).await;
    let store = Arc::clone(&serve.shared.store);
    let library = store.create_library(&plurx_core::domain::NewLibrary {
        name: "manual".into(), kind: plurx_core::domain::LibraryKind::Movies,
        paths: vec![base.path().to_owned()], anime: false,
    }).await.expect("library");
    let item = store.insert_item(&plurx_core::domain::NewItem {
        library_id: library.id, kind: plurx_core::domain::ItemKind::Movie,
        parent_id: None, title: "manual".into(), year: None,
        season_number: None, episode_number: None,
    }).await.expect("item");
    assert_eq!(store.upsert_file(item, &file.path.to_string_lossy(), file.size, file.mtime,
        &plurx_core::domain::ProbeResult {
            duration_ms: file.duration_ms, container: file.container.clone(),
            video_codec: file.video_codec.clone(), width: file.width, height: file.height,
            bit_depth: file.bit_depth, video_profile: file.video_profile.clone(),
            ..Default::default()
        }).await.expect("file"), file.id);
    store.put_setting(plurx_core::store::keys::CACHE_MAX_GB, "1").await.expect("retention cap");
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store), base.path().join("work"),
        plurx_core::transcode::EncoderCaps::default(), plurx_core::transcode::Pipeline::Cpu,
    ).with_cache(base.path().join("cache"), "manual-test".into(), "test-local".into())
        .with_copy_test_vod(Arc::clone(&serve));
    // A real cold mid-film attachment leaves a suffix, not a complete output.
    let mut manual = request("cold-manual", 8.0);
    manual.audio_claim = Some(plurx_core::playback::audio::AudioClaim { hls_truehd_sample_entry: None,
            muxed_copy: None,
        decoders: vec!["aac".into()], sinks: vec![],
    });
    manual.audio_delivery = Some(plurx_core::playback::audio::resolve_audio(
        None, &manual.audio_claim.as_ref().expect("claim").profile(),
        plurx_core::playback::audio::AudioRoute::Progressive, 0,
    ));
    assert!(manual.candidate_context.is_none());
    serve.try_create(&manual, &file, &settings(), VodAttribution {
        user_name: "user", item_title: "manual", supersession_user: "user",
    }, "cold-manual".into()).await.expect("ordinary unknown cold playback");
    assert!(serve.shared.sessions.lock().await.get("cold-manual").expect("cold")
        .retained_output.is_none());
    manager.enqueue_copy_output(&manual, &file, &settings()).await.expect("enqueue");
    manager.enqueue_copy_output(&manual, &file, &settings()).await.expect("dedup enqueue");
    let jobs = store.list_jobs(JobQuery { node_id: None, state: None,
        kind: Some(JobKind::CopyOutputPrepare), after_id: None, limit: 10,
    }).await.expect("jobs").jobs;
    assert_eq!(jobs.len(), 1);
    let job = &jobs[0];
    assert!(matches!(job.supported_payload().expect("manual payload"),
        JobPayload::CopyOutputPrepare { copy_output_version: 2, .. }));
    let now = crate::media_sessions::unix_ms();
    let claimed = match store.claim_job(ClaimJob {
        job_id: job.id.clone(), expected_revision: job.revision,
        node_id: "test-local".into(), boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(), kind: JobKind::CopyOutputPrepare,
        payload_version: 1, now_ms: now, dispatched_at_ms: now,
    }).await.expect("claim") {
        ClaimOutcome::Claimed { job } => job,
        other => panic!("claim {other:?}"),
    };
    let active = crate::background_jobs::ActiveBackgroundJob::start(
        Arc::clone(&store), Arc::new(CopyPreparationAuthority),
        claimed.token.clone().expect("token"),
        tokio::time::Instant::now() + Duration::from_secs(30), JobKind::CopyOutputPrepare,
    ).await.expect("owner");
    let admission = manager.admit_fragment().await.expect("existing background admission");
    assert!(manager.produce_copy_output_job(&file, &claimed, active.fence(),
        &admission, Instant::now() + Duration::from_secs(20)).await.expect("real copy worker"));
    drop(admission);
    active.finish().await;
    manual.start_seconds = 0.0;
    serve.try_create(&manual, &file, &settings(), VodAttribution {
        user_name: "user", item_title: "manual", supersession_user: "user",
    }, "later-manual".into()).await.expect("compatible new attachment");
    let later = serve.shared.sessions.lock().await.get("later-manual").expect("later")
        .retained_output.clone().expect("locally minted complete proof");
    assert!(later.candidate.is_none(), "manual preparation never fabricates a candidate");
    assert!(later.private_preparation_origin.get().is_some());
    assert!(serve.shared.sessions.lock().await.get("cold-manual").expect("cold")
        .retained_output.is_none(), "initial unknown capture is immutable");
    drop(fetch(&serve, "later-manual", &segment_name(0)).await);
    let rendition = serve.shared.sessions.lock().await.get("later-manual").expect("later")
        .rendition.clone().expect("rendition");
    let video = rendition.recipe.video;
    let registry = &serve.shared.retained_artifacts;
    for (name, changed) in [
        ("offset", { let mut r = manual.clone(); r.audio_offset_ms = 1; r }),
        ("audio", { let mut r = manual.clone(); r.audio_index = Some(123); r }),
        ("delivery", { let mut r = manual.clone(); r.audio_delivery = None; r }),
        ("hdr", { let mut r = manual.clone(); r.hdr10 = true; r }),
    ] {
        let logical = Some(super::retained_manifest::LogicalOutput::resolve(&changed, None, &file, video));
        assert!(registry.acquire_prepared_manual(&rendition.retained_probe(), &logical, &file).await.is_none(),
            "{name} cannot inherit private artifact facts");
    }
    let mut wrong_container = file.clone();
    wrong_container.container = Some("mp4".into());
    let logical = Some(super::retained_manifest::LogicalOutput::resolve(&manual, None, &file, video));
    assert!(registry.acquire_prepared_manual(&rendition.retained_probe(), &logical, &wrong_container).await.is_none(),
        "incoming metadata, not discarded healthy Recipe, must match");
    let mut forged = later.facts();
    forged.output_identity = "f".repeat(64);
    assert!(registry.acquire_expected_for_request(&forged, &rendition.retained_probe(), &logical).is_none(),
        "serialized facts do not mint private proof");
    let restarted = local_serve(base.path().to_owned(), Arc::clone(&store));
    restarted.try_create(&manual, &file, &settings(), VodAttribution {
        user_name: "user", item_title: "manual", supersession_user: "user",
    }, "restart-manual".into()).await.expect("uncaptured restart playback");
    assert!(restarted.shared.sessions.lock().await.get("restart-manual").expect("restart")
        .retained_output.is_none(), "restart discovery cannot mint manual origin");
    restarted.end("restart-manual", Terminal::Deleted).await;
    let mut changed_source = std::fs::OpenOptions::new().append(true).open(&file.path)
        .expect("owned source");
    std::io::Write::write_all(&mut changed_source, b"new physical incarnation").expect("source change");
    assert!(registry.acquire_prepared_manual(&rendition.retained_probe(), &logical, &file).await.is_none(),
        "changed physical source refuses new attachment authority");
    serve.end("cold-manual", Terminal::Deleted).await;
    serve.end("later-manual", Terminal::Deleted).await;
}

#[tokio::test]
async fn copy_preparation_full_footprint_cap_and_drop_preserve_ordinary_working_set() {
    let base = crate::test_tempdir().expect("preparation accounting");
    let (serve, _) = serve_on_file(base.path(), fixture_file()).await;
    let registry = &serve.shared.retained_artifacts;
    assert!(super::retained::RetainedArtifactRegistry::reserve_preparation(&serve.shared, 1025, 1024).await.is_none());
    let allowance = super::retained::RetainedArtifactRegistry::reserve_preparation(&serve.shared, 1024, 1024)
        .await.expect("bounded reservation");
    assert!(super::retained::RetainedArtifactRegistry::reserve_preparation(&serve.shared, 1, 1024).await.is_none());
    assert!(allowance.begin(256).expect("metadata").commit(false));
    let pending = allowance.begin(768).expect("remaining footprint");
    assert!(allowance.begin(1).is_none(), "inflight bytes count before publication");
    drop(pending);
    assert_eq!(allowance.footprint(), Some(256));
    // Simulate the actual publisher's already-charged media. Exclusion never
    // edits that physical accounting or the pre-existing ordinary charge.
    serve.shared.working_set.store(1500, Relaxed);
    assert!(allowance.begin(500).expect("media").commit(true));
    assert_eq!(serve.shared.preparation_media.load(Relaxed), 500);
    allowance.release();
    allowance.release();
    assert_eq!(serve.shared.preparation_media.load(Relaxed), 0);
    assert_eq!(serve.shared.working_set.load(Relaxed), 1500);
    assert_eq!(registry.test_preparation_count(), 0);
    assert!(allowance.begin(1).is_none());
    let dropped = super::retained::RetainedArtifactRegistry::reserve_preparation(&serve.shared, 1024, 1024)
        .await.expect("released cap reusable");
    drop(dropped);
    assert_eq!(registry.test_preparation_count(), 0);
}
#[plurx_core::cluster::coordination::cluster_job_async_trait]
impl plurx_core::cluster::coordination::ClusterJobAuthority for CopyPreparationAuthority {
    async fn may_run_cluster_jobs(&self) -> bool { true }
}

#[tokio::test]
async fn prepared_copy_private_incarnation_settles_before_new_attachment_and_preserves_incumbent() {
    prepared_copy_consumer(0).await;
}

#[tokio::test]
async fn prepared_copy_foreground_attachment_yields_private_body_without_revoking_incumbent() {
    prepared_copy_consumer(1).await;
}

#[tokio::test]
async fn prepared_copy_source_change_refuses_settlement_and_releases_private_body() {
    prepared_copy_consumer(2).await;
}

#[tokio::test]
async fn prepared_copy_issued_body_survives_later_successful_foreground_attachment() {
    prepared_copy_consumer(3).await;
}

#[tokio::test]
async fn completed_copy_preparation_does_not_spill_into_live_playback() {
    prepared_copy_consumer(4).await;
}

#[tokio::test]
async fn private_output_preparation_publishes_when_ordinary_completed_cache_is_disabled() { prepared_copy_consumer(16).await; }

#[tokio::test]
async fn private_output_preparation_refuses_an_explicit_zero_output_budget() { prepared_copy_consumer(17).await; }

#[allow(clippy::disallowed_methods)]
async fn prepared_copy_consumer(control: u8) {
    use plurx_core::store::background_jobs::*;
    let base = crate::test_tempdir().expect("prepared copy consumer");
    let original = fixture_file();
    let source_path = base.path().join("source.mkv");
    std::fs::copy(&original.path, &source_path).expect("owned immutable source fixture");
    let file = media_file_at(source_path, 12_000);
    let (serve, file) = serve_on_file(base.path(), file).await;
    let store = Arc::clone(&serve.shared.store);
    let library = store.create_library(&plurx_core::domain::NewLibrary {
        name: "copy consumer".into(), kind: plurx_core::domain::LibraryKind::Movies,
        paths: vec![base.path().to_path_buf()], anime: false,
    }).await.expect("library");
    let item = store.insert_item(&plurx_core::domain::NewItem {
        library_id: library.id, kind: plurx_core::domain::ItemKind::Movie, parent_id: None,
        title: "copy consumer".into(), year: None, season_number: None, episode_number: None,
    }).await.expect("item");
    assert_eq!(store.upsert_file(item, &file.path.to_string_lossy(), file.size, file.mtime,
        &plurx_core::domain::ProbeResult::default()).await.expect("source row"), file.id);
    let mut playback_settings = settings();
    let mut preparation_settings = settings();
    if control == 16 {
        playback_settings.completed_cache_bytes = 0;
        preparation_settings.completed_cache_bytes = 0;
        // The private 64 MiB reservation coexists with the incumbent's
        // already-materialized ordinary output in the shared retention budget.
        preparation_settings.output_budget_bytes = 128 << 20;
    } else if control == 6 {
        // Isolate the capacity check from any completed incumbent artifact.
        playback_settings.completed_cache_bytes = 0;
    } else if control == 17 {
        preparation_settings.output_budget_bytes = 0;
    }
    let mut owed = None;
    let viewer_pause = (control == 4).then(|| serve.shared.test_hooks().ordinary_materialize.arm("owed foreground media"));
    let mut viewer_held = None;
    if control == 4 {
        playback_settings.working_set_bytes = 1 << 20;
        let short_path = base.path().join("ordinary-short.mkv");
        testfixtures::run(std::process::Command::new(testfixtures::ffmpeg())
            .args(["-v", "error", "-y", "-i"]).arg(&file.path)
            .args(["-t", "4", "-c", "copy"]).arg(&short_path));
        let mut ordinary = media_file_at(short_path, 4000); ordinary.id = 42;
        let (_, index) = store_with_index(&ordinary).await;
        store.put_fragment_index(ordinary.id, &index).await.expect("ordinary title index");
        let pause = viewer_pause.as_ref().expect("foreground barrier owner");
        create(&serve, &ordinary, "incumbent", "original", &playback_settings).await;
        viewer_held = Some(pause.reached().await);
        owed = Some({ let serve = Arc::clone(&serve); tokio::spawn(async move { fetch(&serve, "incumbent", &segment_name(1)).await }) });
    } else {
        create(&serve, &file, "incumbent", "original", &playback_settings).await;
        drop(fetch(&serve, "incumbent", &segment_name(0)).await);
    }
    let incumbent = serve.shared.sessions.lock().await.get("incumbent").expect("incumbent")
        .rendition.clone().expect("partial rendition");
    let incoming = request("prepared", 0.0);
    let source = crate::fragment_index_cluster::open_source_fence(&file, None).await.expect("source proof");
    let object = source.object_version().to_owned();
    let intent = CopyOutputIntent {
        target_node_id: "test-local".into(), audio_index: None, audio_offset_ms: 0, audio_claim: None,
        audio_delivery: plurx_core::playback::audio::AudioDelivery {
            source_index: None,
            action: plurx_core::playback::audio::AudioAction::None, downmix: None, reason: "no_audio".into(),
        }, aac: true, preserve_dolby_vision: false, convert_dolby_vision: false,
        hdr10_requested: false, grade: plurx_core::transcode::OutputGrade::Sdr, normalized_geometry: true, profile: None,
        width: 640, height: 360, video_identity: "a".repeat(64), pipeline_identity: "b".repeat(64),
    };
    let id = uuid::Uuid::new_v4().to_string();
    let now = crate::media_sessions::unix_ms();
    assert!(matches!(store.enqueue_job(EnqueueJob {
        id: id.clone(), payload: JobPayload::CopyOutputPrepare {
            copy_output_version: 1, file_id: file.id, source_generation: object.clone(),
            source_size: file.size, source_mtime: file.mtime, source_object_version: object.clone(),
            policy_generation: "copy:1".into(), intent: intent.clone(), scratch_bytes: 64 << 20,
            candidate_catalog: None,
            reason: "recent_demand".into(),
        }, dedupe_key: "copy:consumer".into(), priority: 1, not_before_ms: now, now_ms: now,
        request: JobRequest {
            scope: "copy".into(), request_id: "copy:consumer".into(), request_digest: "c".repeat(64),
            consumer_kind: "copy_output".into(), consumer_ref: file.id.to_string(),
            target_node_id: Some("test-local".into()), deadline_ms: None, retain_identity: false,
        },
    }).await.expect("enqueue"), EnqueueOutcome::Accepted { .. }));
    let job = match store.claim_job(ClaimJob {
        job_id: id.clone(), expected_revision: 0, node_id: "test-local".into(),
        boot_id: uuid::Uuid::new_v4().to_string(), claim_id: uuid::Uuid::new_v4().to_string(),
        kind: JobKind::CopyOutputPrepare, payload_version: 1, now_ms: now + 1, dispatched_at_ms: now + 1,
    }).await.expect("claim") {
        ClaimOutcome::Claimed { job } => job,
        outcome => panic!("unexpected claim {outcome:?}"),
    };
    let active = crate::background_jobs::ActiveBackgroundJob::start(
        Arc::clone(&store), Arc::new(CopyPreparationAuthority), job.token.expect("token"),
        tokio::time::Instant::now() + Duration::from_secs(30), JobKind::CopyOutputPrepare,
    ).await.expect("active owner");
    if (10..=15).contains(&control) {
        let hooks = serve.shared.test_hooks();
        let pause = match control {
            10 => hooks.private_marker.arm("constructor before marker"),
            11 => hooks.rendition_installed.arm("constructor installed"),
            12 => hooks.preparation_snapshot.arm("construction before fence snapshot"),
            13 | 15 => hooks.private_materialize.arm("owned publication before write"),
            _ => hooks.private_registration.arm("owned child before registration"),
        };
        let task = { let serve = Arc::clone(&serve); let incoming = incoming.clone(); let file = file.clone(); let object = object.clone(); let fence = active.fence();
            tokio::spawn(async move { serve.prepare_copy_output((&incoming).into(), &file, &settings(), &object, 64 << 20, fence, Instant::now() + Duration::from_secs(15), crate::admission::Admissions::new(),
                (Arc::new(crate::ffmpeg::EncodedExecutable::capture().await.expect("executable")), crate::ffmpeg::EncodedEngine::capture(None).await.expect("engine")), || true).await }) };
        let mut held = Some(pause.reached().await);
        let private_source = serve.shared.renditions.lock().await.values().find(|rendition| rendition.private_storage.is_some()).cloned();
        let reap_fault = Arc::new(PrivateWaitFailure { fail: AtomicBool::new(true), attempts: AtomicU64::new(0) });
        let snapshot_source = (control == 12).then(|| private_source.as_ref().expect("installed private rendition"));
        if let Some(source) = snapshot_source {
            // The constructor has returned at the snapshot barrier. Hold
            // cleanup at unlink so its reservation can be inspected after abort.
            hooks.private_failures.lock().expect("unlink fault").insert(format!("unlink:{}", source.key));
        }
        if control == 15 {
            let source = private_source.as_ref().expect("registered private producer");
            assert!(!matches!(source.slot.belief().await, Producer::Absent { .. }));
            source.slot.set_reap_hooks(reap_fault.clone()).await;
            hooks.private_failures.lock().expect("unlink fault").insert(format!("unlink:{}", source.key));
        }
        task.abort(); assert!(task.await.is_err_and(|error| error.is_cancelled()));
        serve.shared.preparation_storage.maintain(&serve.shared).await;
        assert_eq!(serve.shared.retained_artifacts.test_preparation_count(), 1, "private storage still owns capacity");
        { let ordinary = incumbent.manifest.lock().await;
            let owned = if ordinary.is_admitted() { 0 } else { ordinary.materialized_bytes() };
            assert_eq!(serve.shared.working_set.load(Relaxed), owned, "private teardown never adds to the incumbent's ordinary pressure");
        }
        if control == 15 {
            let source = private_source.as_ref().expect("source");
            // The publication pause holds the exact-key build gate. Let its
            // already-owned write settle so cleanup can acquire the gate and
            // exercise the registered child reaper with the wait fault set.
            held.take().expect("publication pause").release();
            tokio::time::timeout(Duration::from_secs(5), async {
                while reap_fault.attempts.load(Acquire) < 2 {
                    serve.shared.preparation_storage.maintain(&serve.shared).await;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }).await.expect("real child.wait failures are retried by the owning reaper");
            assert!(source.dir.path().join(super::preparation_storage::MARKER).exists());
            let other_key = "9".repeat(64);
            let other = private_storage_fixture(&serve, &other_key, 4096, 50 << 30).await;
            other.release();
            tokio::time::timeout(Duration::from_secs(5), async {
                while base.path().join(&other_key).exists() {
                    serve.shared.preparation_storage.maintain(&serve.shared).await;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }).await.expect("independent cleanup progresses during reap failure");
            assert!(!base.path().join(&other_key).exists(), "another cleanup progresses while this reaper fails");
            reap_fault.fail.store(false, Release);
        }
        if let Some(held) = held { held.release(); }
        if control == 15 {
            serve.shared.preparation_storage.maintain(&serve.shared).await;
            assert_eq!(serve.shared.retained_artifacts.test_preparation_count(), 1, "unlink fault remains owned after child reap clears");
            hooks.private_failures.lock().expect("clear unlink").clear();
        }
        if let Some(source) = snapshot_source {
            assert!(source.dir.path().join(super::preparation_storage::MARKER).exists());
            hooks.private_failures.lock().expect("clear unlink").remove(&format!("unlink:{}", source.key));
        }
        drain_private_cleanup(&serve).await;
        if let Some(source) = snapshot_source {
            assert!(!source.dir.path().exists(), "cleanup removed the private directory");
        }
        assert_eq!(serve.shared.preparation_media.load(Relaxed), 0);
        assert_eq!(serve.shared.retained_artifacts.test_preparation_count(), 0);
        serve.end("incumbent", Terminal::Deleted).await; active.finish().await;
        return;
    }
    if control == 6 {
        let mut failures = serve.shared.test_hooks().private_failures.lock().expect("fault");
        failures.insert("link_after_init".into()); failures.insert("unlink".into());
    }
    let prepared_result = tokio::time::timeout(Duration::from_secs(15), serve.prepare_copy_output(
        (&incoming).into(), &file, &preparation_settings, &object, 64 << 20,
        active.fence(), Instant::now() + Duration::from_secs(15), crate::admission::Admissions::new(),
        (Arc::new(crate::ffmpeg::EncodedExecutable::capture().await.expect("executable")),
         crate::ffmpeg::EncodedEngine::capture(None).await.expect("engine")), || true,
    )).await.expect("bounded preparation");
    if control == 17 {
        assert!(matches!(prepared_result, Err(crate::background_jobs::PreparationError::Yield("retention_capacity"))), "an explicit zero output budget cannot borrow ordinary cache capacity");
        assert!(serve.shared.renditions.lock().await.values().all(|rendition| rendition.private_storage.is_none()), "refusal occurs before private media production");
        assert_ne!(store.background_job(&id).await.expect("job").expect("row").state, JobState::Succeeded);
        assert_eq!(serve.shared.preparation_media.load(Relaxed), 0);
        assert_eq!(serve.shared.retained_artifacts.test_preparation_count(), 0);
        serve.end("incumbent", Terminal::Deleted).await;
        active.finish().await;
        return;
    }
    if control == 6 {
        assert!(prepared_result.is_err(), "partial link failure is a refused preparation");
        serve.shared.preparation_storage.maintain(&serve.shared).await;
        let held_capacity = serve.shared.retained_artifacts.test_capacity_snapshot();
        assert_eq!(serve.shared.retained_artifacts.test_preparation_count(), 1);
        assert!(held_capacity.0 > 0 && held_capacity.1 > 0);
        serve.shared.retained_artifacts.collect(base.path()).await;
        assert_eq!(serve.shared.retained_artifacts.test_capacity_snapshot(), held_capacity, "failed partial artifact remains pinned while scratch unlink fails");
        assert!(super::retained::RetainedArtifactRegistry::reserve_preparation(&serve.shared, 1, held_capacity.0 + held_capacity.1).await.is_none(), "cleanup failure cannot open a capacity-reuse gap");
        serve.shared.test_hooks().private_failures.lock().expect("clear fault").clear();
        drain_private_cleanup(&serve).await;
        assert_eq!(serve.shared.preparation_media.load(Relaxed), 0);
        // A collection pass can defer when another owner holds the collector.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                serve.shared.retained_artifacts.collect(base.path()).await;
                if serve.shared.retained_artifacts.test_capacity_snapshot().0 == 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.expect("the partial retained charge releases after source settlement");
        serve.end("incumbent", Terminal::Deleted).await; active.finish().await;
        return;
    }
    let prepared = prepared_result.expect("actual completed copy body");
    if control == 16 {
        assert_eq!(incumbent.completed_cache_budget, 0, "ordinary playback retains its disabled completed cache");
        assert!(!incumbent.manifest.lock().await.is_admitted(), "private preparation cannot admit the ordinary rendition");
        let private = serve.shared.renditions.lock().await.values().find(|rendition| rendition.private_storage.is_some()).cloned().expect("actual private output owner");
        assert_eq!(private.completed_cache_budget, preparation_settings.output_budget_bytes);
        assert!(private.completed_cache_budget > 0);
    }
    let wire_bytes = prepared.private_wire_bytes();
    let facts = prepared.private_facts();
    assert!(facts.valid());
    assert!(!serve.shared.retained_artifacts.test_has_artifact(&facts),
        "private assembly cannot expose candidate cost before settlement");
    if control == 2 {
        let mut changed = std::fs::OpenOptions::new().append(true).open(&file.path)
            .expect("owned source mutation");
        std::io::Write::write_all(&mut changed, b"changed source incarnation")
            .expect("source incarnation change");
        assert!(!prepared.settle_and_expose(&intent).await.expect("changed source refusal"));
        assert!(!serve.shared.retained_artifacts.test_has_artifact(&facts));
        drain_private_cleanup(&serve).await;
        assert_eq!(serve.shared.preparation_media.load(Relaxed), 0);
        assert_eq!(serve.shared.retained_artifacts.test_preparation_count(), 0);
        assert_ne!(store.background_job(&id).await.expect("job").expect("row").state, JobState::Succeeded);
        serve.end("incumbent", Terminal::Deleted).await;
        active.finish().await;
        return;
    }
    if control == 1 {
        create(&serve, &file, "new-foreground", "foreground", &settings()).await;
        assert!(!prepared.settle_and_expose(&intent).await.expect("yielded preparation"));
        assert!(!serve.shared.retained_artifacts.test_has_artifact(&facts));
        drain_private_cleanup(&serve).await;
        assert_eq!(serve.shared.preparation_media.load(Relaxed), 0);
        assert_eq!(serve.shared.retained_artifacts.test_preparation_count(), 0);
        assert!(Arc::ptr_eq(serve.shared.sessions.lock().await.get("incumbent")
            .expect("incumbent remains attached").rendition.as_ref().expect("rendition"), &incumbent));
        assert!(serve.segment("new-foreground", &segment_name(0)).await.expect("foreground answer")
            .result.expect("playable foreground").is_some());
        serve.end("new-foreground", Terminal::Deleted).await;
        serve.end("incumbent", Terminal::Deleted).await;
        active.finish().await;
        return;
    }
    let ordinary_before = if control == 4 { 0 } else { let manifest = incumbent.manifest.lock().await;
        if manifest.is_admitted() { 0 } else { manifest.materialized_bytes() } };
    let private_key = serve.shared.renditions.lock().await.values().find(|rendition| rendition.private_storage.is_some()).expect("private source rendition").key.clone();
    if control == 5 || control == 7 { serve.shared.test_hooks().private_failures.lock().expect("fault").insert(if control == 7 { "store" } else { "unlink" }.into()); }
    assert!(prepared.settle_and_expose(&intent).await.expect("atomic settlement"));
    if control == 5 || control == 7 {
        serve.shared.preparation_storage.maintain(&serve.shared).await;
        let blocked = serve.shared.retained_artifacts.test_capacity_snapshot();
        assert_eq!(serve.shared.retained_artifacts.test_preparation_count(), 1);
        assert!(blocked.0 > 0 && blocked.1 > 0, "retained body and residual scratch have distinct backed owners");
        serve.shared.retained_artifacts.test_expire_artifact(&facts);
        serve.shared.retained_artifacts.collect(base.path()).await;
        assert!(serve.shared.retained_artifacts.test_has_artifact(&facts), "a truly expired artifact stays pinned while source cleanup is blocked");
        assert_eq!(serve.shared.retained_artifacts.test_capacity_snapshot(), blocked, "GC cannot uncharge the cleanup pin");
        assert!(super::retained::RetainedArtifactRegistry::reserve_preparation(&serve.shared, 1, blocked.0 + blocked.1).await.is_none(), "near-full retained budget cannot reuse pending cleanup capacity");
        serve.shared.test_hooks().private_failures.lock().expect("clear fault").clear();
    }
    if control == 4 {
        let ordinary_after = serve.shared.working_set.load(Relaxed);
        assert_eq!(ordinary_after, ordinary_before, "settlement cannot turn full-title scratch into viewer pressure");
        assert!(wire_bytes > playback_settings.working_set_bytes, "full-title preparation is larger than playback budget");
        assert!(!owed.as_ref().expect("owed foreground segment").is_finished());
        viewer_held.take().expect("foreground barrier").release();
        drop(tokio::time::timeout(Duration::from_secs(5), owed.take().expect("foreground GET")).await.expect("in-budget viewer progresses").expect("foreground task"));
        assert!(!matches!(*incumbent.capacity_hold.lock().expect("hold"), Some(crate::prodsched::Hold::WorkingSetFull { .. }) | Some(crate::prodsched::Hold::NoRoom { .. })));
    }
    assert_eq!(store.background_job(&id).await.expect("job").expect("job row").state, JobState::Succeeded);
    drain_private_cleanup(&serve).await;
    assert_eq!(serve.shared.preparation_media.load(Relaxed), 0, "private media retired exactly once");
    assert_eq!(serve.shared.retained_artifacts.test_preparation_count(), 0);
    assert!(!store.forget_rendition_plan(&private_key).await.expect("private plan already retired"));
    if control == 5 || control == 7 {
        let before_gc = serve.shared.retained_artifacts.test_capacity_snapshot().0;
        serve.shared.retained_artifacts.test_expire_artifact(&facts);
        serve.shared.retained_artifacts.collect(base.path()).await;
        assert!(!serve.shared.retained_artifacts.test_has_artifact(&facts));
        assert!(serve.shared.retained_artifacts.test_capacity_snapshot().0 < before_gc);
        serve.end("incumbent", Terminal::Deleted).await; active.finish().await;
        return;
    }
    serve.try_create(VodRecipeRequest {
        split_soundtracks: Vec::new(),
        admission_priority: crate::admission::Priority::Live, root_admission: None, soundtrack: None, companion: None,
        request: &incoming, encoding: None, measured_candidate: None,
        retained_capture: RetainedOutputCapture::Restore(Some(facts.clone())),
    }, &file, &settings(), VodAttribution { user_name: "paul", item_title: "fixture", supersession_user: "user" },
        "prepared".into()).await.expect("compatible NEW presentation captures prepared body");
    if control == 3 {
        create(&serve, &file, "later-foreground", "foreground", &settings()).await;
    }
    let first = serve.segment("prepared", &segment_name(0)).await.expect("first wire answer");
    assert_eq!(first.owner.retained_output_facts(), Some(facts));
    assert!(first.result.expect("publication").expect("media").retained_lease.is_some());
    assert!(Arc::ptr_eq(serve.shared.sessions.lock().await.get("incumbent").expect("incumbent preserved")
        .rendition.as_ref().expect("incumbent rendition"), &incumbent));
    serve.end("prepared", Terminal::Deleted).await;
    if control == 3 {
        serve.end("later-foreground", Terminal::Deleted).await;
    }
    serve.end("incumbent", Terminal::Deleted).await;
    active.finish().await;
}

// ---- D2 (main-merge defects 2026-10-04): an executor, a switch, a drain ----

/// A queued copy preparation row for `target`, enqueued directly: the drain
/// and the claim filter never look past the row.
async fn d2_queue_copy_row(store: &Arc<dyn Store>, file: &MediaFile, target: &str, tag: &str) -> String {
    d2_queue_copy_row_sized(store, file, target, tag, file.size, 64 << 20).await
}

/// A queued copy row as a VOD start wrote it for a source of `source_size`
/// bytes, asking for `scratch_bytes`.
async fn d2_queue_copy_row_sized(
    store: &Arc<dyn Store>, file: &MediaFile, target: &str, tag: &str, source_size: i64, scratch_bytes: i64,
) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    d2_queue_copy_row_with_id(store, file, target, tag, source_size, scratch_bytes, id).await
}

/// [`d2_queue_copy_row_sized`] with a chosen job id, to fix scan order.
#[allow(clippy::too_many_arguments)]
async fn d2_queue_copy_row_with_id(
    store: &Arc<dyn Store>, file: &MediaFile, target: &str, tag: &str, source_size: i64, scratch_bytes: i64,
    id: String,
) -> String {
    use plurx_core::store::background_jobs::*;
    let intent = CopyOutputIntent {
        target_node_id: target.into(), audio_index: None, audio_offset_ms: 0, audio_claim: None,
        audio_delivery: plurx_core::playback::audio::AudioDelivery {
            source_index: None,
            action: plurx_core::playback::audio::AudioAction::None, downmix: None, reason: "no_audio".into(),
        }, aac: true, preserve_dolby_vision: false, convert_dolby_vision: false,
        hdr10_requested: false, grade: plurx_core::transcode::OutputGrade::Sdr, normalized_geometry: true, profile: None,
        width: 640, height: 360, video_identity: "a".repeat(64), pipeline_identity: "b".repeat(64),
    };
    let now = crate::media_sessions::unix_ms();
    let dedupe = format!("copy-{tag}");
    assert!(matches!(store.enqueue_job(EnqueueJob {
        id: id.clone(), payload: JobPayload::CopyOutputPrepare {
            copy_output_version: 1, file_id: file.id, source_generation: "g".repeat(16),
            source_size, source_mtime: file.mtime, source_object_version: "g".repeat(16),
            policy_generation: "copy:1".into(), intent, scratch_bytes,
            candidate_catalog: None, reason: "recent_demand".into(),
        }, dedupe_key: dedupe.clone(), priority: 1, not_before_ms: now, now_ms: now,
        request: JobRequest {
            scope: "copy".into(), request_id: dedupe, request_digest: "c".repeat(64),
            consumer_kind: "copy_output".into(), consumer_ref: file.id.to_string(),
            target_node_id: Some(target.into()), deadline_ms: None, retain_identity: false,
        },
    }).await.expect("enqueue"), EnqueueOutcome::Accepted { .. }));
    id
}

async fn d2_store_with_file() -> (Arc<dyn Store>, MediaFile, tempfile::TempDir) {
    d2_store_with_source_len(None).await
}

/// [`d2_store_with_file`] with the source extended (sparsely) to `len`
/// bytes, for a title as large as a real remux without writing one.
async fn d2_store_with_source_len(len: Option<u64>) -> (Arc<dyn Store>, MediaFile, tempfile::TempDir) {
    let base = crate::test_tempdir().expect("d2");
    let path = base.path().join("source.mkv");
    std::fs::copy(fixture_file().path, &path).expect("owned source");
    if let Some(len) = len {
        std::fs::OpenOptions::new().write(true).open(&path).expect("owned source")
            .set_len(len).expect("sparse source");
    }
    let file = media_file_at(path, 12_000);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = store.create_library(&plurx_core::domain::NewLibrary {
        name: "d2".into(), kind: plurx_core::domain::LibraryKind::Movies,
        paths: vec![base.path().to_owned()], anime: false,
    }).await.expect("library");
    let item = store.insert_item(&plurx_core::domain::NewItem {
        library_id: library.id, kind: plurx_core::domain::ItemKind::Movie,
        parent_id: None, title: "d2".into(), year: None, season_number: None, episode_number: None,
    }).await.expect("item");
    let probe = plurx_core::domain::ProbeResult {
        duration_ms: file.duration_ms, container: file.container.clone(),
        video_codec: file.video_codec.clone(), width: file.width, height: file.height,
        ..Default::default()
    };
    assert_eq!(store.upsert_file(item, &file.path.to_string_lossy(), file.size, file.mtime, &probe)
        .await.expect("file"), file.id);
    (store, file, base)
}

async fn d2_job_state(store: &Arc<dyn Store>, id: &str) -> plurx_core::store::background_jobs::JobState {
    store.background_job(id).await.expect("job").expect("row").state
}

#[tokio::test]
async fn disabled_queued_rows_are_cancelled_without_a_claim() {
    use plurx_core::store::background_jobs::JobState;
    let (store, file, base) = d2_store_with_file().await;
    // Schedule off, no capacity, and a target node that does not exist: a
    // claim could never take this row. The drain still cancels it.
    let id = d2_queue_copy_row(&store, &file, "absent-node", "absent").await;
    let jobs = Arc::new(crate::job_manager::JobManager::new(Arc::clone(&store), base.path().join("art")));
    assert_eq!(jobs.drain_disabled_output_preparation(crate::vodserve::OutputPreparation::Off).await, 1);
    assert_eq!(d2_job_state(&store, &id).await, JobState::Cancelled);
    // A second node (or tick) finds nothing left.
    assert_eq!(jobs.drain_disabled_output_preparation(crate::vodserve::OutputPreparation::Off).await, 0);
    // An admitted kind is left alone.
    let kept = d2_queue_copy_row(&store, &file, "absent-node", "kept").await;
    assert_eq!(jobs.drain_disabled_output_preparation(crate::vodserve::OutputPreparation::Copy).await, 0);
    assert_eq!(d2_job_state(&store, &kept).await, JobState::Queued);
}

/// A4 review: the preparation lane opens on the applied view, but the drain
/// cancels work, so it acts on the Store's switch. A view that still says
/// copy does not save a row the Store's switch has turned off, and a view
/// that has not applied an enable does not cancel a row the Store admits.
#[tokio::test]
async fn the_output_drain_acts_on_the_store_switch_not_the_view() {
    use plurx_core::store::background_jobs::JobState;
    use crate::vodserve::OutputPreparation;
    let (store, file, base) = d2_store_with_file().await;
    let view: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("view store"));
    let jobs = Arc::new(
        crate::job_manager::JobManager::new(Arc::clone(&store), base.path().join("art"))
            .with_applied_view(plurx_core::store::AppliedView::authority(Arc::clone(&view))),
    );
    let key = plurx_core::store::keys::VOD_OUTPUT_PREPARATION;

    view.put_setting(key, OutputPreparation::COPY).await.expect("view on");
    store.put_setting(key, OutputPreparation::OFF).await.expect("store off");
    let cancelled = d2_queue_copy_row(&store, &file, "absent-node", "store-off").await;
    assert_eq!(jobs.drain_output_preparation_from_store().await, 1);
    assert_eq!(d2_job_state(&store, &cancelled).await, JobState::Cancelled);

    view.put_setting(key, OutputPreparation::OFF).await.expect("view off");
    store.put_setting(key, OutputPreparation::COPY).await.expect("store on");
    let kept = d2_queue_copy_row(&store, &file, "absent-node", "store-on").await;
    assert_eq!(jobs.drain_output_preparation_from_store().await, 0);
    assert_eq!(d2_job_state(&store, &kept).await, JobState::Queued);
}

/// Regression: copy rows queued before enqueue refused a source larger than
/// the retained-output budget stayed queued for a week. Each asks for the
/// whole budget, so no claim pass ever admits it, and nothing retired it: a
/// node held 17 such rows (56-74 GiB sources, 50 GiB budget) and completed
/// no copy preparation. The Store-driven drain cancels them and keeps a
/// copy the budget can hold.
#[tokio::test]
async fn the_output_drain_cancels_copies_the_budget_can_never_hold() {
    use plurx_core::store::background_jobs::{JobKind, JobState};
    use crate::vodserve::OutputPreparation;
    let (store, file, base) = d2_store_with_file().await;
    let jobs = Arc::new(crate::job_manager::JobManager::new(Arc::clone(&store), base.path().join("art")));
    store.put_setting(plurx_core::store::keys::VOD_OUTPUT_PREPARATION, OutputPreparation::COPY)
        .await.expect("output preparation on");
    store.put_setting(plurx_core::store::keys::CACHE_MAX_GB, "50").await.expect("budget");
    let budget: i64 = 50 << 30;
    // As a VOD start queued it: the cap is clamped to the whole budget.
    let oversized = d2_queue_copy_row_sized(&store, &file, "test-local", "oversized", 56 << 30, budget).await;

    // Unclaimable: once the retained registry holds anything, the row never fits.
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store), base.path().join("work"),
        plurx_core::transcode::EncoderCaps::default(), plurx_core::transcode::Pipeline::Cpu,
    ).with_cache(base.path().join("cache"), "oversize-test".into(), "test-local".into());
    let mut capabilities = manager.pretranscode_capabilities();
    capabilities.scratch_bytes = i64::MAX;
    assert!(crate::background_jobs::claim_pretranscode(
        Arc::clone(&store), Arc::new(CopyPreparationAuthority), &manager, "test-local",
        &[JobKind::CopyOutputPrepare], &capabilities, i64::MAX, budget - 1, &[],
    ).await.expect("claim pass").is_none(), "no claim pass admits a copy larger than the budget");

    let fits = d2_queue_copy_row(&store, &file, "test-local", "fits").await;
    assert_eq!(jobs.drain_output_preparation_from_store().await, 1);
    assert_eq!(d2_job_state(&store, &oversized).await, JobState::Cancelled);
    assert_eq!(d2_job_state(&store, &fits).await, JobState::Queued,
        "a copy the budget can hold stays queued");
    assert_eq!(jobs.drain_output_preparation_from_store().await, 0, "the drain settles once");

    // A budget the copy's footprint fits keeps the row; the enqueue guard's predicate.
    let kept_cap = super::retained::copy_preparation_footprint(49 << 30, 0).expect("footprint") as i64;
    let kept = d2_queue_copy_row_sized(&store, &file, "test-local", "kept", 49 << 30, kept_cap).await;
    assert_eq!(jobs.drain_output_preparation_from_store().await, 0);
    assert_eq!(d2_job_state(&store, &kept).await, JobState::Queued);

    // A 30 GiB copy queued under the former cap, min(2 x source, budget),
    // asks for the whole budget: superseded by its footprint, so retired.
    let legacy = d2_queue_copy_row_sized(&store, &file, "test-local", "legacy", 30 << 30, budget).await;
    assert_eq!(jobs.drain_output_preparation_from_store().await, 1);
    assert_eq!(d2_job_state(&store, &legacy).await, JobState::Cancelled);
    assert_eq!(d2_job_state(&store, &kept).await, JobState::Queued);
}

#[tokio::test]
async fn the_oversized_copy_drain_waits_while_the_cache_is_off() {
    use plurx_core::store::background_jobs::JobState;
    use crate::vodserve::OutputPreparation;
    let (store, file, base) = d2_store_with_file().await;
    let jobs = Arc::new(crate::job_manager::JobManager::new(Arc::clone(&store), base.path().join("art")));
    store.put_setting(plurx_core::store::keys::VOD_OUTPUT_PREPARATION, OutputPreparation::COPY)
        .await.expect("output preparation on");
    let row = d2_queue_copy_row_sized(&store, &file, "test-local", "small", 1 << 30, 3 << 30).await;
    // Off is no budget, not a zero budget: claims pause and the row waits.
    store.put_setting(plurx_core::store::keys::CACHE_MAX_GB, "0").await.expect("cache off");
    assert_eq!(jobs.drain_output_preparation_from_store().await, 0);
    assert_eq!(d2_job_state(&store, &row).await, JobState::Queued);
    store.put_setting(plurx_core::store::keys::CACHE_MAX_GB, "not a number").await.expect("unusable");
    assert_eq!(jobs.drain_output_preparation_from_store().await, 0);
    assert_eq!(d2_job_state(&store, &row).await, JobState::Queued);
}

#[tokio::test]
async fn the_oversized_copy_drain_reaches_rows_behind_a_full_tick_of_fitting_ones() {
    use plurx_core::store::background_jobs::JobState;
    use crate::vodserve::OutputPreparation;
    let (store, file, base) = d2_store_with_file().await;
    let jobs = Arc::new(crate::job_manager::JobManager::new(Arc::clone(&store), base.path().join("art")));
    store.put_setting(plurx_core::store::keys::VOD_OUTPUT_PREPARATION, OutputPreparation::COPY)
        .await.expect("output preparation on");
    store.put_setting(plurx_core::store::keys::CACHE_MAX_GB, "50").await.expect("budget");
    // More fitting rows than one tick examines (8 pages of 32), all ordered
    // ahead of the oversized row.
    let fitting_cap = super::retained::copy_preparation_footprint(1 << 30, 0).expect("footprint") as i64;
    for n in 0..300 {
        d2_queue_copy_row_with_id(
            &store, &file, "test-local", &format!("fits-{n}"), 1 << 30, fitting_cap,
            format!("00000000-0000-4000-8000-{n:012}"),
        ).await;
    }
    let oversized = d2_queue_copy_row_with_id(
        &store, &file, "test-local", "oversized", 56 << 30, 50 << 30,
        "ffffffff-ffff-4fff-8fff-ffffffffffff".into(),
    ).await;
    assert_eq!(jobs.drain_output_preparation_from_store().await, 0, "the first tick stops short");
    assert_eq!(d2_job_state(&store, &oversized).await, JobState::Queued);
    assert_eq!(jobs.drain_output_preparation_from_store().await, 1, "the next tick resumes there");
    assert_eq!(d2_job_state(&store, &oversized).await, JobState::Cancelled);
}

#[tokio::test]
async fn a_row_claimed_during_the_drain_settles_and_never_stays_cancelling() {
    use plurx_core::store::background_jobs::*;
    let (store, file, base) = d2_store_with_file().await;
    let jobs = Arc::new(crate::job_manager::JobManager::new(Arc::clone(&store), base.path().join("art")));
    // The drain lists the row as queued; a node claims it in the window
    // between that list and the drain's cancel. The hook is that window.
    let token = Arc::new(std::sync::Mutex::new(None));
    let claim_in_window = |job_id: String| {
        let store = Arc::clone(&store);
        let token = Arc::clone(&token);
        async move {
            let queued = store.background_job(&job_id).await.expect("job").expect("row");
            assert_eq!(queued.state, JobState::Queued, "the drain listed it as queued");
            let now = crate::media_sessions::unix_ms();
            match store.claim_job(ClaimJob {
                job_id, expected_revision: queued.revision, node_id: "test-local".into(),
                boot_id: uuid::Uuid::new_v4().to_string(), claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::CopyOutputPrepare, payload_version: 1, now_ms: now, dispatched_at_ms: now,
            }).await.expect("claim") {
                ClaimOutcome::Claimed { job } => {
                    // The executor accepts physical custody before the drain
                    // cancels its claim; cancellation cannot create a new owner.
                    let active = crate::background_jobs::ActiveBackgroundJob::start(
                        Arc::clone(&store), Arc::new(CopyPreparationAuthority),
                        job.token.expect("claimed owner"),
                        tokio::time::Instant::now() + Duration::from_secs(30),
                        JobKind::CopyOutputPrepare,
                    ).await.expect("owner accepted before cancellation");
                    *token.lock().expect("owner slot") = Some(active);
                }
                other => panic!("claim {other:?}"),
            }
        }
    };
    // Executor alive: the drain's cancel lands on a running row, which goes
    // to cancelling, and its owner settles the cancel.
    let live = d2_queue_copy_row(&store, &file, "test-local", "live").await;
    assert_eq!(
        jobs.drain_disabled_output_preparation_with(
            crate::vodserve::OutputPreparation::Off, &claim_in_window).await,
        1,
        "the row claimed between list and cancel is still cancelled"
    );
    assert_eq!(d2_job_state(&store, &live).await, JobState::Cancelling,
        "a row claimed during the drain goes to cancelling, never back to queued");
    let active = token.lock().expect("owner slot").take().expect("accepted before the drain");
    active.fence().settle(JobSettlement::Cancel).await.expect("owner settles the cancel");
    active.finish().await;
    assert_eq!(d2_job_state(&store, &live).await, JobState::Cancelled);
    // Executor gone: the same race, and store upkeep settles at lease expiry.
    let orphaned = d2_queue_copy_row(&store, &file, "test-local", "orphaned").await;
    let now = crate::media_sessions::unix_ms();
    assert_eq!(
        jobs.drain_disabled_output_preparation_with(
            crate::vodserve::OutputPreparation::Off, &claim_in_window).await,
        1
    );
    let _ = token.lock().expect("token slot").take().expect("claimed in the window");
    assert_eq!(d2_job_state(&store, &orphaned).await, JobState::Cancelling);
    store.maintain_jobs(now + 24 * 60 * 60 * 1_000).await.expect("upkeep");
    assert_ne!(d2_job_state(&store, &orphaned).await, JobState::Cancelling,
        "a cancelling row whose executor is gone settles at lease expiry");
}

/// Regression: a copy preparation reserved twice its source, clamped to the
/// retained-output budget, so with `cache.max_gb = 50` every source over
/// 25 GiB asked for the whole budget and was claimed only while nothing else
/// was retained. A copy writes one re-wrapped copy of the source (publication
/// hard-links it), so a 30 GiB copy a VOD start queues is claimed, and its
/// reservation admitted, beside 12 GiB of retained output.
#[tokio::test]
async fn a_30_gib_copy_is_claimed_and_reserved_beside_retained_output() {
    use plurx_core::playback::audio::{AudioAction, AudioDelivery};
    use plurx_core::store::background_jobs::*;
    let source: u64 = 30 << 30;
    let (store, file, work) = d2_store_with_source_len(Some(source)).await;
    assert_eq!(file.size as u64, source);
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store), work.path().join("work"),
        plurx_core::transcode::EncoderCaps::default(), plurx_core::transcode::Pipeline::Cpu,
    ).with_cache(work.path().join("cache"), "footprint-test".into(), "test-local".into());
    let settings = settings();
    let budget = settings.output_budget_bytes;
    assert_eq!(budget, 50 << 30);

    // Queued by the VOD start's own enqueue.
    let mut manual = request("thirty", 0.0);
    manual.audio_claim = Some(plurx_core::playback::audio::AudioClaim { hls_truehd_sample_entry: None,
        muxed_copy: None, decoders: vec!["aac".into()], sinks: vec![],
    });
    manual.audio_delivery = Some(plurx_core::playback::audio::resolve_audio(
        None, &manual.audio_claim.as_ref().expect("claim").profile(),
        plurx_core::playback::audio::AudioRoute::Progressive, 0,
    ));
    manager.enqueue_copy_output(&manual, &file, &settings).await.expect("enqueue");
    let row = store.list_jobs(JobQuery { node_id: None, state: Some(JobState::Queued),
        kind: Some(JobKind::CopyOutputPrepare), after_id: None, limit: 10,
    }).await.expect("jobs").jobs.pop().expect("a 30 GiB copy is queued");
    let Ok(JobPayload::CopyOutputPrepare { scratch_bytes, intent, .. }) = row.supported_payload() else {
        panic!("copy payload");
    };
    let cap = u64::try_from(scratch_bytes).expect("cap");
    assert_eq!(Some(cap), super::retained::copy_output_cap(file.size, file.duration_ms, &intent.audio_delivery));
    assert!(cap >= source + (64 << 20), "never less than the source and its metadata");
    assert!(cap <= budget - (12 << 30), "not the whole budget: {cap}");

    // Claimed against the remainder the preparation loop passes.
    let base = crate::test_tempdir().expect("footprint");
    let (serve, _) = serve_on_file(base.path(), fixture_file()).await;
    let registry = &serve.shared.retained_artifacts;
    registry.test_hold_retained_bytes(12 << 30);
    let remaining = registry.remaining(budget);
    assert_eq!(remaining, budget - (12 << 30));
    let mut capabilities = manager.pretranscode_capabilities();
    capabilities.scratch_bytes = i64::MAX;
    match crate::background_jobs::claim_pretranscode(
        Arc::clone(&store), Arc::new(CopyPreparationAuthority), &manager, "test-local",
        &[JobKind::CopyOutputPrepare], &capabilities, i64::MAX, remaining as i64, &[],
    ).await.expect("claim pass") {
        Some(crate::background_jobs::PreparationClaim::Copy(job, active, _)) => {
            assert_eq!(job.id, row.id);
            active.finish().await;
        }
        _ => panic!("a 30 GiB copy is claimed beside 12 GiB of retained output"),
    }

    // And the executor's reservation is admitted beside the same bytes.
    let allowance = super::retained::RetainedArtifactRegistry::reserve_preparation(&serve.shared, cap, budget)
        .await
        .expect("the reservation fits beside retained output");
    assert_eq!(allowance.cap, cap);
    drop(allowance);

    // A soundtrack the copy encodes is reserved for its whole duration; one
    // with no known duration cannot be bounded, so it is never queued.
    let encoded = AudioDelivery {
        action: AudioAction::Encode {
            codec: "aac".into(), channels: 2, layout: None, bitrate_kbps: 256,
            sample_rate: plurx_core::playback::audio::AUDIO_SAMPLE_RATE,
        },
        downmix: None, source_index: None, reason: "encode".into(),
    };
    assert_eq!(super::retained::copy_added_audio_bytes(&encoded, Some(8_000)), Some(256_000));
    assert_eq!(super::retained::copy_output_cap(file.size, None, &encoded), None);
    assert!(!super::retained::copy_fits_output_budget(None, budget));
}

/// The drain retires queued copy rows the new cap would not have queued: one
/// still asking for the former clamped cap waits beside the row the next
/// playback queues with its footprint, and one whose footprint (not just its
/// source) exceeds the budget can never be admitted.
#[test]
fn the_drain_judges_queued_copy_caps_by_the_current_footprint() {
    use super::retained::{copy_preparation_footprint, queued_copy_cap, QueuedCopyCap};
    let budget: u64 = 50 << 30;
    let source: i64 = 30 << 30;
    let current = copy_preparation_footprint(source, 0);
    let fits = current.expect("footprint") as i64;
    assert_eq!(queued_copy_cap(fits, current, true, budget), QueuedCopyCap::Keep);
    // Queued under min(2 x source + 64 MiB, budget).
    assert_eq!(queued_copy_cap(budget as i64, current, true, budget), QueuedCopyCap::Superseded);
    // Only a floor (duration unreadable): never superseded on a guess.
    assert_eq!(queued_copy_cap(budget as i64, current, false, budget), QueuedCopyCap::Keep);
    // A source the budget holds whose footprint it does not.
    let edge = copy_preparation_footprint(budget as i64 - (1 << 20), 0);
    assert_eq!(queued_copy_cap(budget as i64, edge, true, budget), QueuedCopyCap::Unpublishable);
    assert_eq!(queued_copy_cap(budget as i64, edge, false, budget), QueuedCopyCap::Unpublishable);
    // Unboundable (encoded soundtrack, unknown duration) or a bad cap.
    assert_eq!(queued_copy_cap(fits, None, true, budget), QueuedCopyCap::Unpublishable);
    assert_eq!(queued_copy_cap(-1, current, true, budget), QueuedCopyCap::Unpublishable);
    assert_eq!(queued_copy_cap(budget as i64 + 1, current, true, budget), QueuedCopyCap::Unpublishable);
}

#[tokio::test]
async fn claim_pretranscode_honors_allowed_kinds() {
    use plurx_core::store::background_jobs::JobKind;
    let (store, file, base) = d2_store_with_file().await;
    d2_queue_copy_row(&store, &file, "test-local", "allowed").await;
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store), base.path().join("work"),
        plurx_core::transcode::EncoderCaps::default(), plurx_core::transcode::Pipeline::Cpu,
    ).with_cache(base.path().join("cache"), "d2-test".into(), "test-local".into());
    let mut capabilities = manager.pretranscode_capabilities();
    capabilities.scratch_bytes = i64::MAX;
    let claim = |allowed: &'static [JobKind]| {
        let store = Arc::clone(&store);
        let manager = &manager;
        let capabilities = capabilities.clone();
        async move {
            crate::background_jobs::claim_pretranscode(
                store, Arc::new(CopyPreparationAuthority), manager, "test-local",
                allowed, &capabilities, i64::MAX, i64::MAX, &[],
            ).await.expect("claim pass")
        }
    };
    assert!(claim(&[JobKind::TranscodePrepare]).await.is_none(),
        "the speculative lane never takes a viewer-demand row");
    // An output lane whose retained registry is full does not claim either.
    let full = crate::background_jobs::claim_pretranscode(
        Arc::clone(&store), Arc::new(CopyPreparationAuthority), &manager, "test-local",
        &[JobKind::CopyOutputPrepare], &capabilities, i64::MAX, 0, &[],
    ).await.expect("claim pass");
    assert!(full.is_none(), "output rows are bounded by the retained registry's remainder");
    match claim(&[JobKind::CopyOutputPrepare]).await {
        Some(crate::background_jobs::PreparationClaim::Copy(_, active, _)) => active.finish().await,
        _ => panic!("the copy lane claims its row"),
    }
}

#[tokio::test]
async fn output_prepare_rows_carry_a_deadline() {
    use plurx_core::store::background_jobs::*;
    let (store, file, base) = d2_store_with_file().await;
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store), base.path().join("work"),
        plurx_core::transcode::EncoderCaps::default(), plurx_core::transcode::Pipeline::Cpu,
    ).with_cache(base.path().join("cache"), "d2-deadline".into(), "test-local".into());
    let mut manual = request("deadline", 0.0);
    manual.audio_claim = Some(plurx_core::playback::audio::AudioClaim { hls_truehd_sample_entry: None,
            muxed_copy: None,
        decoders: vec!["aac".into()], sinks: vec![],
    });
    manual.audio_delivery = Some(plurx_core::playback::audio::resolve_audio(
        None, &manual.audio_claim.as_ref().expect("claim").profile(),
        plurx_core::playback::audio::AudioRoute::Progressive, 0,
    ));
    manager.enqueue_copy_output(&manual, &file, &settings()).await.expect("enqueue");
    let job = store.list_jobs(JobQuery { node_id: None, state: Some(JobState::Queued),
        kind: Some(JobKind::CopyOutputPrepare), after_id: None, limit: 10,
    }).await.expect("jobs").jobs.pop().expect("queued row");
    // Past the request retention window, viewer demand has expired: upkeep
    // retires the row instead of leaving it to hold a slot forever.
    let now = crate::media_sessions::unix_ms();
    store.maintain_jobs(now + REQUEST_RETENTION_MS + 60_000).await.expect("upkeep");
    assert_ne!(d2_job_state(&store, &job.id).await, JobState::Queued,
        "an output preparation row nothing executes expires");
}

async fn drain_private_cleanup(serve: &Arc<VodServe>) {
    let cleanup_deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < cleanup_deadline {
        serve.shared.preparation_storage.maintain(&serve.shared).await;
        if serve.shared.preparation_storage.diagnostics(&serve.shared).await.pending_cleanup_count == 0 { return; }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("private cleanup did not settle");
}

#[tokio::test]
async fn preparation_constructor_cancellation_before_marker_has_a_cleanup_owner() { prepared_copy_consumer(10).await; }
#[tokio::test]
async fn preparation_constructor_cancellation_after_installation_has_a_cleanup_owner() { prepared_copy_consumer(11).await; }
#[tokio::test]
async fn preparation_cancellation_during_fence_snapshot_has_a_cleanup_owner() { prepared_copy_consumer(12).await; }
#[tokio::test]
async fn preparation_publication_and_release_barrier_conserves_private_bytes() { prepared_copy_consumer(13).await; }
#[tokio::test]
async fn preparation_child_registration_barrier_retains_storage_until_confirmed_reap() { prepared_copy_consumer(14).await; }

#[tokio::test]
async fn prepared_copy_cleanup_failure_pins_retained_capacity_through_collection() { prepared_copy_consumer(5).await; }
#[tokio::test]
async fn preparation_partial_retained_assembly_failure_keeps_source_cleanup_owned() { prepared_copy_consumer(6).await; }

#[tokio::test]
async fn prepared_copy_cleanup_store_failure_keeps_marker_and_capacity_for_retry() { prepared_copy_consumer(7).await; }

struct PrivateWaitFailure { fail: AtomicBool, attempts: AtomicU64 }
impl crate::prodrun::ProducerReapHooks for PrivateWaitFailure {
    fn wait<'a>(&'a self, child: &'a mut tokio::process::Child) -> std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<std::process::ExitStatus>> + Send + 'a>> {
        Box::pin(async move {
            self.attempts.fetch_add(1, AcqRel);
            if self.fail.load(Acquire) { Err(io::ErrorKind::Interrupted.into()) } else { child.wait().await }
        })
    }
}

#[tokio::test]
async fn preparation_real_wait_and_unlink_failure_retries_preserve_capacity_and_cleanup_fairness() { prepared_copy_consumer(15).await; }

#[tokio::test]
async fn indexed_resume_preparation_reaps_before_releasing_custody_and_play_uses_its_window() {
    use plurx_core::cluster::coordination::{LeaseClaim, StoreCoordinator};
    use plurx_core::store::background_jobs_resources::{
        BackgroundSourceOwner, BackgroundSourceRegistration,
    };

    let base = crate::test_tempdir().expect("resume preparation fixture");
    let original = fixture_file();
    let path = base.path().join("resume-source.mkv");
    testfixtures::run(
        std::process::Command::new(testfixtures::ffmpeg())
            .args(["-v", "error", "-y", "-stream_loop", "4", "-i"])
            .arg(&original.path)
            .args(["-map", "0:v:0", "-t", "48", "-c", "copy"])
            .arg(&path),
    );
    let (serve, file) = serve_on_file(base.path(), media_file_at(path, 48_000)).await;
    let store = Arc::clone(&serve.shared.store);
    let library = store
        .create_library(&plurx_core::domain::NewLibrary {
            name: "resume preparation".into(),
            kind: plurx_core::domain::LibraryKind::Movies,
            paths: vec![base.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&plurx_core::domain::NewItem {
            library_id: library.id,
            kind: plurx_core::domain::ItemKind::Movie,
            parent_id: None,
            title: "resume preparation".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    assert_eq!(
        store
            .upsert_file(
                item,
                &file.path.to_string_lossy(),
                file.size,
                file.mtime,
                &plurx_core::domain::ProbeResult::default(),
            )
            .await
            .expect("source row"),
        file.id,
    );
    let settings = settings();
    let initial = request("prepare-resume", 0.0);
    let (attachment, _, _) = serve
        .resolve_rendition(&mut (&initial).into(), &file, &settings, None, None, None, true)
        .await
        .expect("ordinary indexed recipe");
    let rendition = Arc::clone(&attachment.rendition);
    drop(attachment);
    let start = rendition
        .plan
        .entry(1)
        .expect("resume entry")
        .start_ticks as f64
        / f64::from(rendition.timescale);
    let start_ms = (start * 1_000.0).round() as i64;
    let window = super::vod_startup_prediction::startup_window(&rendition.plan, start_ms)
        .expect("startup decode window");
    let first = window.first;
    let last = window.last;
    let next = rendition
        .plan
        .entry(last + 1)
        .expect("continuation entry")
        .index;
    let coordinator = StoreCoordinator::new(Arc::clone(&store), "test-local").expect("coordinator");
    let LeaseClaim::Acquired(lease) = coordinator
        .acquire("subtitle-read-attest:test-local:0", Duration::from_secs(60))
        .await
        .expect("lease")
    else {
        panic!("test resume source slot is free");
    };
    let owner = BackgroundSourceOwner::ReadAttestation {
        lease,
        file_id: file.id,
        source_size: file.size,
        source_mtime: file.mtime,
    };
    let BackgroundSourceRegistration::Registered(custody) = store
        .register_background_source_custody(owner.clone(), crate::clock::clock_ms())
        .await
        .expect("register source custody")
    else {
        panic!("test source custody must be admitted");
    };
    // The registered read-preparation lease is already the active reader.
    let cancel = tokio_util::sync::CancellationToken::new();
    let budget = crate::background_jobs::SourceReadBudget::from_existing_custody(
        Arc::clone(&store),
        &custody,
        cancel,
    );
    let reap_fault = Arc::new(PrivateWaitFailure {
        fail: AtomicBool::new(true),
        attempts: AtomicU64::new(0),
    });
    rendition.slot.set_reap_hooks(reap_fault.clone()).await;
    let work = rendition
        .queue_resume_preparation(
            window,
            8 << 20,
            Instant::now() + Duration::from_secs(30),
            budget,
        )
        .expect("queue an exact bounded preparation");
    let reaper_started = tokio::time::timeout(Duration::from_secs(30), async {
        while reap_fault.attempts.load(Acquire) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let early_ack = tokio::time::timeout(Duration::from_millis(200), work.wait_settled()).await;
    let still_charged = store
        .resolve_background_source_custody(custody.clone())
        .await;
    reap_fault.fail.store(false, Release);
    reaper_started.expect("the real prepared producer reached its reaper");
    assert!(
        early_ack.is_err(),
        "the reaper's failed wait must not signal settlement"
    );
    assert!(still_charged.expect("exact custody observation").is_some());
    tokio::time::timeout(Duration::from_secs(10), work.wait_settled())
        .await
        .expect("join child, writer and source input");
    assert!(matches!(
        rendition.slot.belief().await,
        Producer::Absent { .. }
    ));
    crate::background_jobs::settle_read_lease(&store, &owner, Some(custody.clone()), true).await;
    assert!(store
        .resolve_background_source_custody(custody)
        .await
        .expect("read settlement")
        .is_none());

    let prepared_name = segment_name(u64::from(first));
    let prepared = tokio::fs::read(rendition.dir.path().join(&prepared_name))
        .await
        .expect("bounded worker produced real media");
    {
        let manifest = rendition.manifest.lock().await;
        assert_eq!(
            manifest.materialized_count(),
            usize::try_from(last - first + 1).expect("startup window is bounded"),
            "only the requested range was produced"
        );
        assert!(manifest
            .state(last)
            .is_some_and(|entry| entry.is_materialized()));
        assert!(manifest
            .state(next)
            .is_some_and(|entry| !entry.is_materialized()));
    }
    let resumed = request("resume-viewer", start);
    serve
        .try_create(
            &resumed,
            &file,
            &settings,
            VodAttribution {
                user_name: "paul",
                item_title: "Fixture",
                supersession_user: "[\"user_id\",1]",
            },
            "resumed".into(),
        )
        .await
        .expect("ordinary create attaches the indexed resume");
    let session_rendition = serve.shared.sessions.lock().await["resumed"]
        .live_rendition()
        .cloned()
        .expect("ordinary session rendition");
    assert!(Arc::ptr_eq(&session_rendition, &rendition));
    assert_eq!(serve.startup_seek_ready_ms("resumed", start_ms + 100), None);
    tokio::time::timeout(Duration::from_secs(2), async {
        while serve.startup_seek_ready_ms("resumed", start_ms) != Some(start_ms) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the ordinary attachment observes its exact initialized decode window");
    let mut ready = fetch(&serve, "resumed", &prepared_name).await;
    let body = ready
        .file
        .read_all_bounded(ready.len, Instant::now() + Duration::from_secs(30))
        .await
        .expect("read prepared SEG")
        .to_vec();
    assert_eq!(body, prepared);
    let continued = fetch(&serve, "resumed", &segment_name(u64::from(next))).await;
    assert!(
        continued.len > 0,
        "ordinary play continues past the prepared range"
    );
    serve.end("resumed", Terminal::Deleted).await;
}

/// The viewer's mid-playback opt-out cancels the preparation row its own start
/// created while it is still queued, and never a row another session joined.
#[tokio::test]
async fn retain_output_off_cancels_only_an_unshared_queued_own_preparation() {
    use plurx_core::store::background_jobs::*;
    let base = crate::test_tempdir().expect("manual metadata");
    let path = base.path().join("source.mkv");
    std::fs::copy(fixture_file().path, &path).expect("owned source");
    let file = media_file_at(path, 12_000);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = store.create_library(&plurx_core::domain::NewLibrary {
        name: "metadata".into(), kind: plurx_core::domain::LibraryKind::Movies,
        paths: vec![base.path().to_owned()], anime: false,
    }).await.expect("library");
    let item = store.insert_item(&plurx_core::domain::NewItem {
        library_id: library.id, kind: plurx_core::domain::ItemKind::Movie,
        parent_id: None, title: "metadata".into(), year: None,
        season_number: None, episode_number: None,
    }).await.expect("item");
    let probe = plurx_core::domain::ProbeResult {
        duration_ms: file.duration_ms, container: file.container.clone(),
        video_codec: file.video_codec.clone(), width: file.width, height: file.height,
        bit_depth: file.bit_depth, video_profile: file.video_profile.clone(),
        ..Default::default()
    };
    assert_eq!(store.upsert_file(item, &file.path.to_string_lossy(), file.size, file.mtime,
        &probe).await.expect("file"), file.id);
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store), base.path().join("work"),
        plurx_core::transcode::EncoderCaps::default(), plurx_core::transcode::Pipeline::Cpu,
    ).with_cache(base.path().join("cache"), "metadata-test".into(), "test-local".into());
    let mut manual = request("metadata", 0.0);
    manual.audio_claim = Some(plurx_core::playback::audio::AudioClaim { hls_truehd_sample_entry: None,
            muxed_copy: None,
        decoders: vec!["aac".into()], sinks: vec![],
    });
    manual.audio_delivery = Some(plurx_core::playback::audio::resolve_audio(
        None, &manual.audio_claim.as_ref().expect("claim").profile(),
        plurx_core::playback::audio::AudioRoute::Progressive, 0,
    ));
    let job_state = |id: String| {
        let store = Arc::clone(&store);
        async move { store.background_job(&id).await.expect("job read").expect("job").state }
    };
    let (unshared, created) = manager.enqueue_copy_output(&manual, &file, &settings())
        .await.expect("enqueue").expect("a row");
    assert!(created, "the first start creates the row");
    manager.record_queued_output("viewer-a", unshared.clone(), true).await;
    manager.stop_output_retention("viewer-a").await;
    assert_eq!(job_state(unshared).await, JobState::Cancelled);

    let mut second = manual.clone();
    second.playback_id = "metadata-second".into();
    let (job_id, created) = manager.enqueue_copy_output(&second, &file, &settings())
        .await.expect("new enqueue").expect("a row");
    assert!(created, "new demand can prepare an output after cancellation");
    let mut third = manual;
    third.playback_id = "metadata-third".into();
    let (joined, joined_created) = manager.enqueue_copy_output(&third, &file, &settings())
        .await.expect("dedup enqueue").expect("a row");
    assert_eq!((joined.as_str(), joined_created), (job_id.as_str(), false));
    manager.record_queued_output("viewer-b", job_id.clone(), true).await;
    // A peer viewer may join the replicated queue without appearing in this ledger.
    manager.stop_output_retention("viewer-b").await;
    assert_eq!(job_state(job_id.clone()).await, JobState::Queued,
        "the other playback's durable waiter prevents cancellation");
    manager.record_queued_output("viewer-c", joined, false).await;
    manager.stop_output_retention("viewer-c").await;
    assert_eq!(job_state(job_id).await, JobState::Queued,
        "a dedup join is never the joiner's to cancel");
}

/// Once its executor has claimed it, a viewer's opt-out leaves the
/// preparation running.
#[tokio::test]
async fn retain_output_off_never_cancels_a_running_preparation() {
    use plurx_core::store::background_jobs::*;
    let base = crate::test_tempdir().expect("manual metadata");
    let path = base.path().join("source.mkv");
    std::fs::copy(fixture_file().path, &path).expect("owned source");
    let file = media_file_at(path, 12_000);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = store.create_library(&plurx_core::domain::NewLibrary {
        name: "metadata".into(), kind: plurx_core::domain::LibraryKind::Movies,
        paths: vec![base.path().to_owned()], anime: false,
    }).await.expect("library");
    let item = store.insert_item(&plurx_core::domain::NewItem {
        library_id: library.id, kind: plurx_core::domain::ItemKind::Movie,
        parent_id: None, title: "metadata".into(), year: None,
        season_number: None, episode_number: None,
    }).await.expect("item");
    let probe = plurx_core::domain::ProbeResult {
        duration_ms: file.duration_ms, container: file.container.clone(),
        video_codec: file.video_codec.clone(), width: file.width, height: file.height,
        bit_depth: file.bit_depth, video_profile: file.video_profile.clone(),
        ..Default::default()
    };
    assert_eq!(store.upsert_file(item, &file.path.to_string_lossy(), file.size, file.mtime,
        &probe).await.expect("file"), file.id);
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store), base.path().join("work"),
        plurx_core::transcode::EncoderCaps::default(), plurx_core::transcode::Pipeline::Cpu,
    ).with_cache(base.path().join("cache"), "metadata-test".into(), "test-local".into());
    let mut manual = request("metadata", 0.0);
    manual.audio_claim = Some(plurx_core::playback::audio::AudioClaim { hls_truehd_sample_entry: None,
            muxed_copy: None,
        decoders: vec!["aac".into()], sinks: vec![],
    });
    manual.audio_delivery = Some(plurx_core::playback::audio::resolve_audio(
        None, &manual.audio_claim.as_ref().expect("claim").profile(),
        plurx_core::playback::audio::AudioRoute::Progressive, 0,
    ));
    let job_state = |id: String| {
        let store = Arc::clone(&store);
        async move { store.background_job(&id).await.expect("job read").expect("job").state }
    };
    let (job_id, created) = manager.enqueue_copy_output(&manual, &file, &settings())
        .await.expect("enqueue").expect("a row");
    assert!(created, "the first start creates the row");
    let job = store.background_job(&job_id).await.expect("read").expect("job");
    let now = crate::media_sessions::unix_ms();
    match store.claim_job(ClaimJob {
        job_id: job.id.clone(), expected_revision: job.revision,
        node_id: "test-local".into(), boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(), kind: JobKind::CopyOutputPrepare,
        payload_version: 1, now_ms: now, dispatched_at_ms: now,
    }).await.expect("claim") {
        ClaimOutcome::Claimed { .. } => {}
        other => panic!("claim {other:?}"),
    }
    manager.record_queued_output("viewer-d", job_id.clone(), true).await;
    manager.stop_output_retention("viewer-d").await;
    assert_eq!(job_state(job_id).await, JobState::Running,
        "a running preparation is never cancelled by a viewer");
}
