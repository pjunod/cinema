static FRESH_FOREGROUND_ADMISSION: crate::vodencode::FiniteAdmissionRequest =
    crate::vodencode::FiniteAdmissionRequest {
        priority: crate::admission::Priority::Live,
        prepared: None,
        start_seconds: 0.0,
        successor: None,
    };

// Qualification fixture: Linux, a real selected local store, and a real
// FFmpeg/FFprobe installation with libx264 and physical headroom for one
// retained S plus one additional unknown-peak producer. Missing tools or
// capacity fail explicitly.
// This exercises the ordinary encoded request and HTTP body reader, rather
// than constructing a test-only native receipt or opening published files.
#[tokio::test]
async fn ordinary_selected_finite_vod_retains_s_reuses_producer_claim_and_refunds_on_evict() {
    use plurx_core::adaptive_resources::runtime::finite_vod::FiniteFile;

    testfixtures::require_ffmpeg();
    let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    std::fs::create_dir_all(&target).expect("repo-local fixture root");
    let target = std::fs::canonicalize(target).expect("canonical native fixture ancestry");
    let base = FiniteLifecycleFixtureRoot(
        tempfile::Builder::new()
            .prefix("finite-software-vod-")
            .tempdir_in(&target)
            .expect("repo-local finite fixture"),
    );
    let source_path = base.path().join("source.mkv");
    // A short, actual media source keeps the native writer and test bounded.
    testfixtures::run(
        std::process::Command::new(testfixtures::ffmpeg())
            .args(["-v", "error", "-y", "-i"])
            .arg(testfixtures::source_with_eac3_audio())
            .args(["-t", "2", "-an", "-c:v", "copy"])
            .arg(&source_path),
    );
    let preliminary = media_file_at(source_path.clone(), 2_000);
    let source = crate::fragment_index_cluster::open_source_fence(&preliminary, None)
        .await
        .expect("actual held source");
    let probe_json = crate::ffmpeg::held_source_probe_json(
        &source.handle,
        crate::process_control::ChildWork::background("finite software fixture probe"),
    )
    .await
    .expect("actual source probe");
    let probe = plurx_core::scan::probe::parse_probe_json(
        &serde_json::from_str(&probe_json).expect("probe JSON"),
    );
    drop(source);

    let mut config = crate::owned_cluster_config(&base.path().join("database"));
    crate::canonicalize_storage_roots(&mut config)
        .expect("production non-destructive storage preflight before Store ownership");
    let mut selected_store = crate::sharing_fixture_clock::select_applied_singleton(&config)
        .await
        .expect("actual selected local voter");
    selected_store
        .store
        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "true")
        .await
        .expect("save Source enablement before this fixture's real schema startup");
    assert!(
        Box::pin(selected_store.prepare_source_schema_before_serving())
            .await
            .expect("production pre-serving schema")
    );
    let runtime = crate::resource_runtime::open_cluster_fixture_before_cleanup(&mut selected_store, &config)
        .await
        .expect("production custody startup")
        .expect("Linux finite custody runtime");
    let dirs = crate::create_dirs_for_config(&config).expect("production managed directories");
    let store = Arc::clone(&selected_store.store);
    let playback_cache = crate::playback_cache::authority_budget_fixture(
        Arc::clone(&store),
        vec![dirs.renditions.clone()],
    );
    let library = store
        .create_library(&plurx_core::domain::NewLibrary {
            name: "finite software".into(),
            kind: plurx_core::domain::LibraryKind::Movies,
            paths: vec![base.path().to_owned()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&plurx_core::domain::NewItem {
            library_id: library.id,
            kind: plurx_core::domain::ItemKind::Movie,
            parent_id: None,
            title: "finite software".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let id = store
        .upsert_file(
            item,
            &source_path.to_string_lossy(),
            preliminary.size,
            preliminary.mtime,
            &probe,
        )
        .await
        .expect("source file");
    let file = store
        .get_file(id)
        .await
        .expect("file lookup")
        .expect("file row");
    let serve = VodServe::new_cluster_with_runtime(
        dirs.renditions.clone(),
        dirs.runtime_cache.clone(),
        Arc::clone(&store),
        selected_store.identity.node_id.clone(),
        dirs.cache.join("cluster-index"),
        None,
        None,
        Some(Arc::clone(&runtime)),
    );
    serve.register_playback_cache(&playback_cache);
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store),
        dirs.transcode.clone(),
        plurx_core::transcode::EncoderCaps::default(),
        plurx_core::transcode::Pipeline::Cpu,
    )
    .with_cache(
        dirs.cache.clone(),
        "finite-software-test".into(),
        selected_store.identity.node_id.clone(),
    )
    .with_copy_test_vod(Arc::clone(&serve));
    let mut request_selected = request("finite-software", 0.0);
    request_selected.file_id = id;
    request_selected.kind = SessionKind::Transcode { height: 360 };
    request_selected.audio_index = None;
    request_selected.audio_claim = None;
    let encoding = manager
        .resolve_encoded_output_test(&request_selected, &file)
        .await
        .expect("selected software encoding");
    request_selected.audio_delivery = encoding.options.audio.clone();
    let mut vod_settings = settings();
    vod_settings.materialize_budget = Duration::from_secs(90);
    serve
        .try_create(
            VodRecipeRequest {
                admission_priority: crate::admission::Priority::Live,
                root_admission: None,
                soundtrack: None,
                split_soundtracks: Vec::new(),
                companion: None,
                request: &request_selected,
                encoding: Some(encoding),
                retained_capture: RetainedOutputCapture::New,
                measured_candidate: None,
            },
            &file,
            &vod_settings,
            VodAttribution {
                user_name: "fixture",
                item_title: "finite software",
                supersession_user: "fixture",
            },
            "finite-software-client".into(),
        )
        .await
        .expect("ordinary selected VOD creation");
    let rendition = rendition_of(&serve, "finite-software-client").await;
    assert!(
        rendition.dir.is_finite(),
        "ordinary route must select finite custody"
    );
    let original_producer = rendition
        .dir
        .finite_producer()
        .expect("original finite producer");
    let original_driver_id = original_producer
        .installed_driver_id_for_test()
        .await
        .expect("ordinary publication retained its original task before native entry");
    let producer_generation = original_producer.generation_epoch();
    assert_ne!(producer_generation, 0);
    assert_eq!(rendition.gen_epoch.load(Acquire), producer_generation);
    let output = rendition
        .dir
        .finite_output()
        .expect("finite output selector");
    let initial = runtime.accounting().expect("active producer accounting");
    assert_eq!(initial.unknown_peak_producers, 1);

    let deadline = Instant::now() + Duration::from_secs(90);
    for entry in 0..rendition.plan.len() {
        let name = segment_name(entry as u64);
        let ready = loop {
            assert!(
                Instant::now() < deadline,
                "finite segment {entry} timed out"
            );
            match serve.segment("finite-software-client", &name).await {
                Some(VodPublication {
                    result: Ok(Some(ready)),
                    owner,
                }) => {
                    assert!(
                        serve
                            .commit_resolved_media(
                                "finite-software-client",
                                &owner,
                                Some(entry as u32)
                            )
                            .await
                    );
                    break ready;
                }
                Some(VodPublication {
                    result: Err(VodError::Pending { .. }),
                    ..
                }) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                other => panic!("finite segment {entry}: {}", describe(other)),
            }
        };
        assert!(matches!(&ready.file, ReadyFile::Finite { .. }));
        let mut ready = ready;
        let body = ready
            .file
            .read_all_bounded(ready.len, deadline)
            .await
            .expect("counted HTTP body reader");
        assert!(matches!(&body, ReadyBytes::Finite(_)));
        assert_eq!(body.len() as u64, ready.len);
        assert!(body.windows(4).any(|box_type| box_type == b"moof"));
        let response = body.into_bytes();
        assert_eq!(response.len() as u64, ready.len);
        drop(response);
    }
    let init_len = output
        .file_len(FiniteFile::Init)
        .await
        .expect("durable init lookup")
        .expect("durable init file");
    assert!(init_len > 0);
    let mut init = ReadyFile::Finite {
        output: output.clone(),
        file: FiniteFile::Init,
        len: init_len,
    };
    let init_body = init
        .read_all_bounded(init_len, deadline)
        .await
        .expect("counted init body");
    assert!(matches!(&init_body, ReadyBytes::Finite(_)));
    assert_eq!(init_body.len() as u64, init_len);
    assert!(init_body.windows(4).any(|box_type| box_type == b"moov"));
    drop(init_body);
    drop(init); // Release the counted output alias before final eviction.

    wait_until(
        "normal R-to-S retirement",
        Duration::from_secs(90),
        || async {
            let snapshot = runtime.accounting().expect("retirement accounting");
            snapshot.unknown_peak_producers == 0
                && snapshot.held == 1
                && !crate::playback_cache::is_pinned(output.path())
        },
    )
    .await;
    // R-to-S conserves residual application custody without waiting for
    // this same driver to join itself. Its real original handle remains here
    // after the callback and can be joined repeatedly by an external owner.
    original_producer
        .join_installed_driver()
        .await
        .expect("ordinary original task positively joined after R-to-S");
    assert!(
        original_producer
            .original_driver_joined_for_test(original_driver_id)
            .await
    );
    original_producer
        .join_installed_driver()
        .await
        .expect("same original successful join is idempotent");
    drop(original_producer);
    let retained = runtime.accounting().expect("known retained S accounting");
    assert!(
        !crate::playback_cache::is_pinned(output.path()),
        "known original R-to-S commits and unpins the same conservative hard-bound quota grant"
    );
    let status = serve
        .status("finite-software-client")
        .await
        .expect("ordinary status");
    let service = status
        .resource_service
        .expect("actual finite output diagnostics");
    assert_eq!(service.generation, rendition.gen_epoch.load(Acquire));
    assert_eq!(
        service.phase,
        plurx_core::resource_observation::WorkPhase::Retiring
    );
    assert_eq!(
        service.unit,
        plurx_core::resource_observation::ServiceUnit::MediaMilliseconds
    );
    let end = rendition
        .plan
        .entries
        .last()
        .expect("nonempty ordinary plan")
        .end_ticks();
    let final_ms = u64::try_from(ticks_to_ms(end, rendition.timescale))
        .expect("finite plan duration is nonnegative");
    // This is the last accepted one-second observation, not a synthetic
    // completion sample. A short encode may publish several entries within
    // one observation interval and retain the earlier durable frontier.
    assert!(service.completed > 0 && service.completed <= final_ms);
    let manifest = rendition.manifest.lock().await;
    assert!(rendition.plan.entries.iter().any(|entry| {
        u64::try_from(ticks_to_ms(entry.end_ticks(), rendition.timescale)) == Ok(service.completed)
            && manifest
                .state(entry.index)
                .is_some_and(|state| state.is_materialized() && state.bytes() > 0)
    }));
    drop(manifest);
    assert!(matches!(
        service.units_per_second,
        plurx_core::process::observation::Metric::Unknown(
            plurx_core::process::observation::UnknownReason::InsufficientEvidence
                | plurx_core::process::observation::UnknownReason::Stale
        )
    ));
    assert!(
        rendition
            .recipe
            .encoding
            .as_ref()
            .expect("selected software encoding")
            .active_production_evidence()
            .is_none(),
        "resource service observations must not grant legacy recipe compatibility proof"
    );
    assert!(
        retained.used.peak_memory_bytes < initial.used.peak_memory_bytes,
        "producer-only memory allowance must return after the known R-to-S commit"
    );
    assert!(
        retained.used.scratch_bytes < initial.used.scratch_bytes,
        "unused producer storage allowance must return after the known R-to-S commit"
    );
    assert!(retained.used.handles > 0);
    assert!(retained.used.peak_memory_bytes > 0);
    assert!(retained.used.scratch_bytes > 0);
    // Exercise finite map replacement/removal/refusal with its actual paid
    // allocation; sorted lookup must retain ordinary map semantics.
    {
        let lease = rendition
            .finite_client_lease
            .as_ref()
            .expect("finite client partition");
        let mut table = client_state::ClientTable::<u32, u32>::finite(3, lease)
            .expect("finite client table allocation");
        for (key, value) in [(9, 90), (1, 10), (5, 50)] {
            assert_eq!(table.try_insert(key, value), Ok(None));
        }
        assert_eq!(table.try_insert(5, 51), Ok(Some(50)));
        assert_eq!(table.try_insert(3, 30), Err((3, 30)));
        assert_eq!(table.get(&5), Some(&51));
        assert_eq!(table.remove(&1), Some(10));
        assert_eq!(table.try_insert(3, 30), Ok(None));
        assert_eq!(table.keys().copied().collect::<Vec<_>>(), vec![3, 5, 9]);
        assert_eq!(table.len(), 3);
    }
    // Removing a completed demand cancels the SAME obsolete deadline task.
    // Its future's slot, rather than an abort request, proves actual release.
    {
        let demand = serve
            .shared
            .arm_materialize_watchdog(&rendition, 0)
            .expect("finite demand task admission");
        let slot = {
            let clocks = rendition.demand_since.lock().expect("demand lock");
            Arc::downgrade(
                &clocks[&0]
                    ._finite_slot
                    .as_ref()
                    .expect("finite deadline task slot")
                    .0,
            )
        };
        assert!(slot.upgrade().is_some());
        rendition.clear_demand(0);
        drop(demand);
        wait_until(
            "obsolete finite deadline future drops its original slot",
            Duration::from_secs(5),
            || async { slot.upgrade().is_none() },
        )
        .await;
    }
    // A finite deadline wakes every waiter with the SAME charged payload.
    // Its fully escaped HTTP body must retain that slot after clock/outcome
    // owners have gone, and cancellation of the final body releases it.
    {
        use crate::waitpool::{
            FiniteFailureKind, FiniteWaitFailure, WaitKey, WaitOutcome, WaitPool,
        };
        let client_lease = rendition
            .finite_client_lease
            .as_ref()
            .expect("finite client partition");
        let slot = client_lease
            .reserve(
                FiniteWaitFailure::required_payload_bytes()
                    .expect("bounded finite failure payload"),
            )
            .expect("finite error payload admission");
        let weak_slot = Arc::downgrade(&slot);
        let failure = FiniteWaitFailure::new(
            FiniteFailureKind::Capacity,
            "\0".repeat(FiniteWaitFailure::MESSAGE_BYTES),
            MATERIALIZE_EXPIRY_RETAINED,
            Arc::clone(&slot),
        )
        .expect("bounded maximally escaped diagnostic");
        let pool = WaitPool::new(2, 1);
        let key = WaitKey {
            rendition: rendition.key.clone(),
            index: 0,
        };
        let mut first = pool
            .register(key.clone(), "finite-deadline-a")
            .expect("first finite waiter");
        let mut second = pool
            .register(key, "finite-deadline-b")
            .expect("second finite waiter");
        pool.expire_entry(
            &rendition.key,
            0,
            WaitOutcome::FiniteMaterialization(Arc::clone(&failure)),
        );
        let first_outcome = first.wait(Duration::from_secs(1)).await;
        let second_outcome = second.wait(Duration::from_secs(1)).await;
        let (
            WaitOutcome::FiniteMaterialization(first_failure),
            WaitOutcome::FiniteMaterialization(second_failure),
        ) = (first_outcome, second_outcome)
        else {
            panic!("finite wake lost its original failure owner")
        };
        assert!(Arc::ptr_eq(&first_failure, &second_failure));
        let body = failure.body();
        let wire: serde_json::Value =
            serde_json::from_slice(&body).expect("actual finite failure body JSON");
        assert_eq!(wire["code"], "segment_pending");
        assert_eq!(wire["cause"], "transcode_capacity_pending");
        assert!(wire["message"]
            .as_str()
            .expect("finite failure message")
            .starts_with(&"\0".repeat(512)));
        drop((slot, failure, first_failure, second_failure, first, second));
        assert!(
            weak_slot.upgrade().is_some(),
            "HTTP body still owns its admitted payload"
        );
        let last_body = body.clone();
        drop(body);
        assert!(weak_slot.upgrade().is_some());
        drop(last_body);
        assert!(
            weak_slot.upgrade().is_none(),
            "last actual body releases the in-role slot"
        );
    }
    let retained_len = output
        .file_len(FiniteFile::Segment(0))
        .await
        .expect("retained segment lookup")
        .expect("retained segment");
    let mut retained_file = ReadyFile::Finite {
        output: output.clone(),
        file: FiniteFile::Segment(0),
        len: retained_len,
    };
    let encoding = rendition.recipe.encoding.as_ref().expect("finite encoding");
    let before_cache_read = encoding
        .resource_service_sample(Instant::now())
        .expect("original accepted producer sample")
        .0;
    let policy_before = runtime.finite_policy_service_diagnostics(Instant::now());
    assert!(policy_before.accepted_samples > 0);
    let policy_sample = policy_before
        .last_sample
        .expect("actual materialization reached node policy");
    assert_eq!(policy_sample.generation, before_cache_read.generation);
    assert_eq!(policy_sample.unit, before_cache_read.unit);
    assert!(policy_sample.completed > 0 && policy_sample.completed <= before_cache_read.completed);
    assert!(policy_sample.at <= before_cache_read.at);
    assert_eq!(
        policy_before.growth_refusal,
        Some(plurx_core::resource_policy::TrialRefusal::GrowthNotStable),
        "joined production clears positive evidence without a capacity cooldown"
    );
    let retained_body = retained_file
        .read_all_bounded(retained_len, deadline)
        .await
        .expect("retained S still owns its full response partition");
    assert!(matches!(&retained_body, ReadyBytes::Finite(_)));
    assert_eq!(retained_body.len() as u64, retained_len);
    drop(retained_body);
    drop(retained_file);
    let after_cache_read = encoding
        .resource_service_sample(Instant::now())
        .expect("original producer sample survives retained reads")
        .0;
    assert_eq!(
        (
            after_cache_read.generation,
            after_cache_read.phase,
            after_cache_read.unit,
            after_cache_read.completed,
            after_cache_read.deadline_slack_ms,
            after_cache_read.queued_bytes,
            after_cache_read.at,
        ),
        (
            before_cache_read.generation,
            before_cache_read.phase,
            before_cache_read.unit,
            before_cache_read.completed,
            before_cache_read.deadline_slack_ms,
            before_cache_read.queued_bytes,
            before_cache_read.at,
        ),
        "retained reads cannot refresh the producer event or advance useful work"
    );
    let policy_after = runtime.finite_policy_service_diagnostics(Instant::now());
    assert_eq!(
        policy_after.accepted_samples,
        policy_before.accepted_samples
    );
    assert_eq!(
        policy_after.last_sample.map(|sample| (
            sample.generation,
            sample.phase,
            sample.unit,
            sample.completed,
            sample.at,
        )),
        policy_before.last_sample.map(|sample| (
            sample.generation,
            sample.phase,
            sample.unit,
            sample.completed,
            sample.at,
        )),
        "cached S does not supply a fresh policy service sample"
    );
    drop(output); // The first rendition still owns S; this test alias is done.
                  // A second ordinary selected finite builder really admits another R
                  // while the first S still owns every retained file and reader budget.
    let second_key = "b".repeat(64);
    assert_ne!(second_key, rendition.key);
    let second = finite_software::build(
        &serve.shared,
        &second_key,
        None,
        rendition.recipe.clone(),
        rendition.plan.clone(),
        &vod_settings,
        &FRESH_FOREGROUND_ADMISSION,
    )
    .await
    .expect("new finite R admission while S is retained");
    let second_producer = second
        .dir
        .finite_producer()
        .expect("second original producer");
    assert_eq!(
        runtime
            .accounting()
            .expect("second claim")
            .unknown_peak_producers,
        1
    );
    // Closing before the first wake must let the actual registered driver
    // return while this test still holds the rendition's metadata. The driver
    // cannot wait for a lease it owns; the existing cleanup owner settles it
    // only after those real metadata references have dropped.
    second.closed.store(true, Release);
    second_producer.retain_original_driver(super::driver::spawn_prepared_finite_driver(
        Arc::clone(&serve.shared),
        Arc::clone(&second),
    ));
    tokio::time::timeout(
        Duration::from_secs(2),
        second_producer.join_installed_driver(),
    )
    .await
    .expect("closed-before-entry driver returns without waiting on its own metadata")
    .expect("same original closed-before-entry task positively joins");
    assert_eq!(
        runtime
            .accounting()
            .expect("actual finite accounting")
            .unknown_peak_producers,
        1
    );
    // The detached closing owner keeps the exact fresh R while the test still
    // holds its original producer selector and rendition metadata.
    let second_output = second.dir.finite_output().expect("second finite output");
    let escaped_selector = second_output.clone();
    serve
        .shared
        .retain_unattached_finite(
            &second_key,
            Some(Arc::clone(&second)),
            second_output,
            Arc::clone(&second_producer),
        )
        .await;
    assert_eq!(
        runtime
            .accounting()
            .expect("actual finite accounting")
            .unknown_peak_producers,
        1
    );
    drop(second);
    drop(second_producer);
    assert!(
        crate::playback_cache::is_pinned(&serve.shared.base.join(&second_key)),
        "compact original close retains quota while an actual output alias escapes"
    );
    assert_eq!(
        runtime
            .accounting()
            .expect("actual finite accounting")
            .unknown_peak_producers,
        1,
        "an escaped finite selector holds the original application heap fence"
    );
    drop(escaped_selector);
    wait_until(
        "actual detached finite close returns second R only after aliases drain",
        Duration::from_secs(5),
        || async {
            runtime
                .accounting()
                .expect("actual finite accounting")
                .unknown_peak_producers
                == 0
                && !crate::playback_cache::is_pinned(&serve.shared.base.join(&second_key))
        },
    )
    .await;
    assert_eq!(runtime.accounting().expect("S retained").held, 1);
    assert!(
        !crate::playback_cache::is_pinned(&serve.shared.base.join(&second_key)),
        "only known original terminal close releases the second R quota pin"
    );

    serve.end("finite-software-client", Terminal::Deleted).await;
    let final_key = rendition.key.clone();
    drop(rendition);
    expire_finite_session_tombstone(&serve, "finite-software-client").await;
    // Exercise the production closing owner: it drains the actual rendition
    // metadata before native cleanup and the known journal refund.
    serve
        .shared
        .purge_if_dormant(&final_key, Duration::ZERO)
        .await;
    let final_snapshot = runtime.accounting().expect("final accounting");
    assert_eq!(final_snapshot.held, 0);
    assert_eq!(final_snapshot.unknown_peak_producers, 0);
    assert_eq!(final_snapshot.used, Default::default());
}

/// Keep the failed installation and journal available for diagnosis.
struct FiniteLifecycleFixtureRoot(tempfile::TempDir);

impl std::ops::Deref for FiniteLifecycleFixtureRoot {
    type Target = tempfile::TempDir;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for FiniteLifecycleFixtureRoot {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.disable_cleanup(true);
            eprintln!(
                "retained failed finite lifecycle fixture: {}",
                self.0.path().display()
            );
        }
    }
}

/// Wait for the existing terminal-response retention after actual cleanup.
/// Keep Tokio and std clocks aligned with native deadlines; retention never
/// supplies resource extinction or settlement authority.
async fn expire_finite_session_tombstone(serve: &VodServe, session_id: &str) {
    let cleanup = {
        let sessions = serve.shared.sessions.lock().await;
        sessions
            .get(session_id)
            .expect("terminal session")
            .terminal_cleanup
            .as_ref()
            .cloned()
            .expect("original cleanup owner")
    };
    cleanup.wait().await;
    drop(cleanup);
    tokio::time::sleep(TERMINAL_TOMBSTONE_RETENTION + Duration::from_secs(1)).await;
    // Ordinary maintenance must also obtain its fresh durable non-live check.
    serve.maintain().await;
    assert!(
        serve.shared.sessions.lock().await.get(session_id).is_none(),
        "expired terminal state must release its actual finite client owners"
    );
}

// Real accepted-R fixture for construction cancellation. No synthetic native
// receipt, path-based refund, or scheduler timeout can close its original role.
struct FiniteCancellationFixture {
    recipe: Recipe,
    plan: SegmentPlan,
    settings: VodSettings,
    serve: Arc<VodServe>,
    runtime: Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>,
    _playback_cache: Arc<crate::playback_cache::PlaybackCacheBudget>,
    _selected_store: plurx_core::cluster::migration::SelectedStore,
    _base: tempfile::TempDir,
}

async fn finite_cancellation_fixture() -> FiniteCancellationFixture {
    testfixtures::require_ffmpeg();
    let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    std::fs::create_dir_all(&target).expect("repo-local fixture root");
    let target = std::fs::canonicalize(target).expect("canonical native fixture ancestry");
    let base = tempfile::Builder::new()
        .prefix("finite-software-vod-")
        .tempdir_in(&target)
        .expect("repo-local finite fixture");
    let source_path = base.path().join("source.mkv");
    // A short, actual media source keeps the native writer and test bounded.
    testfixtures::run(
        std::process::Command::new(testfixtures::ffmpeg())
            .args(["-v", "error", "-y", "-i"])
            .arg(testfixtures::source_with_eac3_audio())
            .args(["-t", "2", "-an", "-c:v", "copy"])
            .arg(&source_path),
    );
    let preliminary = media_file_at(source_path.clone(), 2_000);
    let source = crate::fragment_index_cluster::open_source_fence(&preliminary, None)
        .await
        .expect("actual held source");
    let probe_json = crate::ffmpeg::held_source_probe_json(
        &source.handle,
        crate::process_control::ChildWork::background("finite software fixture probe"),
    )
    .await
    .expect("actual source probe");
    let probe = plurx_core::scan::probe::parse_probe_json(
        &serde_json::from_str(&probe_json).expect("probe JSON"),
    );
    drop(source);

    let mut config = crate::owned_cluster_config(&base.path().join("database"));
    crate::canonicalize_storage_roots(&mut config)
        .expect("production non-destructive storage preflight before Store ownership");
    let mut selected_store = crate::sharing_fixture_clock::select_applied_singleton(&config)
        .await
        .expect("actual selected local voter");
    selected_store
        .store
        .put_setting(plurx_core::store::keys::SHARING_ENABLED, "true")
        .await
        .expect("save Source enablement before this fixture's real schema startup");
    assert!(
        Box::pin(selected_store.prepare_source_schema_before_serving())
            .await
            .expect("production pre-serving schema")
    );
    let runtime = crate::resource_runtime::open_cluster_fixture_before_cleanup(&mut selected_store, &config)
        .await
        .expect("production custody startup")
        .expect("Linux finite custody runtime");
    let dirs = crate::create_dirs_for_config(&config).expect("production managed directories");
    let store = Arc::clone(&selected_store.store);
    let playback_cache = crate::playback_cache::authority_budget_fixture(
        Arc::clone(&store),
        vec![dirs.renditions.clone()],
    );
    let library = store
        .create_library(&plurx_core::domain::NewLibrary {
            name: "finite software".into(),
            kind: plurx_core::domain::LibraryKind::Movies,
            paths: vec![base.path().to_owned()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&plurx_core::domain::NewItem {
            library_id: library.id,
            kind: plurx_core::domain::ItemKind::Movie,
            parent_id: None,
            title: "finite software".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let id = store
        .upsert_file(
            item,
            &source_path.to_string_lossy(),
            preliminary.size,
            preliminary.mtime,
            &probe,
        )
        .await
        .expect("source file");
    let file = store
        .get_file(id)
        .await
        .expect("file lookup")
        .expect("file row");
    let serve = VodServe::new_cluster_with_runtime(
        dirs.renditions.clone(),
        dirs.runtime_cache.clone(),
        Arc::clone(&store),
        selected_store.identity.node_id.clone(),
        dirs.cache.join("cluster-index"),
        None,
        None,
        Some(Arc::clone(&runtime)),
    );
    serve.register_playback_cache(&playback_cache);
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store),
        dirs.transcode.clone(),
        plurx_core::transcode::EncoderCaps::default(),
        plurx_core::transcode::Pipeline::Cpu,
    )
    .with_cache(
        dirs.cache.clone(),
        "finite-software-test".into(),
        selected_store.identity.node_id.clone(),
    )
    .with_copy_test_vod(Arc::clone(&serve));
    let mut request_selected = request("finite-software", 0.0);
    request_selected.file_id = id;
    request_selected.kind = SessionKind::Transcode { height: 360 };
    request_selected.audio_index = None;
    request_selected.audio_claim = None;
    let encoding = manager
        .resolve_encoded_output_test(&request_selected, &file)
        .await
        .expect("selected software encoding");
    let mut vod_settings = settings();
    vod_settings.materialize_budget = Duration::from_secs(90);

    let plan = encoding.media_plan(2_000);
    let recipe = Recipe {
        source_telemetry: false,
        retained_logical: None,
        measured_candidate: None,
        file,
        audio_index: None,
        audio_excluded: false,
        aac: false,
        audio_delivery: encoding.options.audio.clone(),
        video: CopyVideoOptions::new(false, false),
        dv_refit_gain: None,
        source_object_version: Some(encoding.source_object_version.clone()),
        cluster_cache_key: None,
        copy_index_init_contract: None,
        split_video_index_artifact: None,
        encoding: Some(encoding),
    };
    FiniteCancellationFixture {
        recipe,
        plan,
        settings: vod_settings,
        serve,
        runtime,
        _playback_cache: playback_cache,
        _selected_store: selected_store,
        _base: base,
    }
}

#[tokio::test]
async fn ordinary_collector_installed_dormant_r_joins_original_driver_and_refunds() {
    let fixture = finite_cancellation_fixture().await;
    fixture
        .serve
        .initialize_ordinary_finalizer(Instant::now() + Duration::from_secs(30))
        .await
        .expect("actual production collector startup");
    let baseline = fixture.runtime.accounting().expect("support-paid baseline");
    let envelope = finite_metadata::closing_owner_heap_bytes(255).expect("actual bounded envelope");
    eprintln!("ordinary closing envelope requested bytes: {envelope}");
    assert!(envelope <= plurx_core::adaptive_resources::runtime::ordinary_finite_collector::DAEMON_CLOSING_ENVELOPE_BYTES);
    let duration_ms = plan_duration_ms(&fixture.plan);
    let identity = fixture
        .recipe
        .encoding
        .as_ref()
        .expect("actual encoding")
        .identity(&fixture.recipe.file, duration_ms as f64 / 1_000.0);
    let key = rendition_key(&fixture.recipe, &identity);
    let attachment = fixture
        .serve
        .shared
        .attach_rendition(
            &key,
            &identity,
            None,
            fixture.recipe.clone(),
            duration_ms,
            &fixture.settings,
        )
        .await
        .expect("ordinary installation")
        .expect("nonempty rendition");
    let producer = attachment
        .rendition
        .dir
        .finite_producer()
        .expect("actual R producer");
    let original_id = producer
        .installed_driver_id_for_test()
        .await
        .expect("same original driver retained before publication");
    assert_eq!(
        fixture
            .runtime
            .accounting()
            .expect("actual R")
            .unknown_peak_producers,
        1
    );
    let escaped = attachment
        .rendition
        .dir
        .finite_output()
        .expect("actual output alias");
    let original_slot = producer.collector_slot().expect("same paid collector slot");
    drop(attachment);
    fixture
        .serve
        .shared
        .purge_if_dormant(&key, Duration::ZERO)
        .await;
    producer
        .join_installed_driver()
        .await
        .expect("positive original driver join");
    assert!(producer.original_driver_joined_for_test(original_id).await);
    drop(producer);
    assert_eq!(
        fixture
            .runtime
            .accounting()
            .expect("alias holds R")
            .unknown_peak_producers,
        1
    );
    drop(escaped);
    wait_until(
        "same paid service consumes native completion",
        Duration::from_secs(30),
        || async {
            fixture
                .runtime
                .accounting()
                .expect("actual accounting")
                .used
                == baseline.used
                && fixture.serve.shared.finite_closing.lock().await.is_empty()
        },
    )
    .await;
    original_slot
        .wait_terminal(Instant::now() + Duration::from_secs(30))
        .await
        .expect("actual original ticket consumed before Terminal");
    drop(original_slot);
    let incoming_guard = fixture
        .serve
        .shared
        .rendition_build_gate(&key)
        .expect("same original gate after stop")
        .lock_owned()
        .await;
    let restarted = finite_software::build(
        &fixture.serve.shared,
        &key,
        None,
        fixture.recipe.clone(),
        fixture.plan.clone(),
        &fixture.settings,
        &FRESH_FOREGROUND_ADMISSION,
    )
    .await
    .expect("same-key real R restart while incoming guard owns the original mutex");
    assert_eq!(
        fixture
            .runtime
            .accounting()
            .expect("actual restarted R")
            .unknown_peak_producers,
        1
    );
    drop(restarted);
    assert_eq!(
        fixture
            .runtime
            .accounting()
            .expect("original gate still excludes refund")
            .unknown_peak_producers,
        1
    );
    drop(incoming_guard);
    wait_until(
        "same-key restarted R closes through original gate",
        Duration::from_secs(30),
        || async {
            fixture
                .runtime
                .accounting()
                .expect("actual restart refund")
                .used
                == baseline.used
                && fixture.serve.shared.finite_closing.lock().await.is_empty()
        },
    )
    .await;
    fixture
        .serve
        .shutdown_ordinary_finalizer(Instant::now() + Duration::from_secs(30))
        .await
        .expect("original collector and support close");
}

#[tokio::test]
async fn ordinary_collector_saturation_and_shutdown_preserve_the_same_held_gate() {
    let fixture = finite_cancellation_fixture().await;
    fixture
        .serve
        .initialize_ordinary_finalizer(Instant::now() + Duration::from_secs(30))
        .await
        .expect("actual production collector startup");
    let key = "ordinary-saturation-0";
    let held_gate = fixture
        .serve
        .shared
        .rendition_build_gate(key)
        .expect("original directory gate")
        .lock_owned()
        .await;
    let mut slots = Vec::with_capacity(256);
    slots.push(
        fixture
            .serve
            .shared
            .reserve_collector_slot(key)
            .expect("same held gate is adopted")
            .expect("installed pool"),
    );
    let same_gate = fixture
        .serve
        .shared
        .rendition_build_gate(key)
        .expect("same directory remains available");
    assert!(
        same_gate.try_lock_owned().is_err(),
        "slot adoption must not fork the held mutex"
    );
    for index in 1..256 {
        slots.push(
            fixture
                .serve
                .shared
                .reserve_collector_slot(&format!("ordinary-saturation-{index}"))
                .expect("fixed production capacity")
                .expect("installed pool"),
        );
    }
    assert!(
        fixture
            .serve
            .shared
            .reserve_collector_slot("ordinary-saturation-overflow")
            .is_err(),
        "the 257th simultaneous unbound reservation must defer before R"
    );
    assert_eq!(
        fixture
            .runtime
            .accounting()
            .expect("no R grant")
            .unknown_peak_producers,
        0
    );
    for slot in &slots {
        slot.cancel_unbound()
            .expect("core verifies no real grant occurred");
    }
    for slot in &slots {
        slot.wait_terminal(Instant::now() + Duration::from_secs(30))
            .await
            .expect("core-known never-granted rollback wakes retained observers");
    }
    drop(slots);
    assert!(
        fixture
            .serve
            .shutdown_ordinary_finalizer(Instant::now() + Duration::from_secs(1))
            .await
            .is_err(),
        "the actual held gate prevents support destruction"
    );
    assert!(
        fixture
            .serve
            .shared
            .rendition_build_gate("legacy-fallback-during-close")
            .is_err(),
        "global Closing must refuse lookup before any legacy fallback"
    );
    assert!(
        fixture
            .serve
            .shared
            .reserve_collector_slot("fresh-r-during-close")
            .is_err(),
        "Closing must not manufacture a replacement slot"
    );
    assert_eq!(
        fixture
            .runtime
            .accounting()
            .expect("Closing refuses before R")
            .unknown_peak_producers,
        0
    );
    drop(held_gate);
    fixture
        .serve
        .shutdown_ordinary_finalizer(Instant::now() + Duration::from_secs(30))
        .await
        .expect("same shutdown owner retries after original gate release");
}

#[tokio::test]
async fn ordinary_shutdown_keeps_its_deadline_while_a_rendition_cannot_retire() {
    let fixture = finite_cancellation_fixture().await;
    fixture
        .serve
        .initialize_ordinary_finalizer(Instant::now() + Duration::from_secs(30))
        .await
        .expect("actual production collector startup");
    let duration_ms = plan_duration_ms(&fixture.plan);
    let identity = fixture
        .recipe
        .encoding
        .as_ref()
        .expect("actual encoding")
        .identity(&fixture.recipe.file, duration_ms as f64 / 1_000.0);
    let key = rendition_key(&fixture.recipe, &identity);
    let attachment = fixture
        .serve
        .shared
        .attach_rendition(
            &key,
            &identity,
            None,
            fixture.recipe.clone(),
            duration_ms,
            &fixture.settings,
        )
        .await
        .expect("ordinary installation")
        .expect("nonempty rendition");
    drop(attachment);
    // The purge reads this map first, so holding it stops the retirement.
    let held = fixture.serve.shared.finite_closing.lock().await;
    let stopped = tokio::time::timeout(
        Duration::from_secs(20),
        fixture
            .serve
            .shutdown_ordinary_finalizer(Instant::now() + Duration::from_secs(5)),
    )
    .await
    .expect("shutdown ends at its own deadline");
    assert_eq!(
        stopped,
        Err("ordinary rendition shutdown deadline elapsed".to_owned())
    );
    drop(held);
    fixture
        .serve
        .shutdown_ordinary_finalizer(Instant::now() + Duration::from_secs(30))
        .await
        .expect("the same shutdown owner finishes once retirement can run");
}

struct FiniteMetadataPause {
    key: String,
    pause: Arc<crate::seam_hooks::AsyncPause>,
}

macro_rules! finite_build_ready_hook {
    ($name:ident) => {
        fn $name(&self) -> crate::seam_hooks::HookFuture<'_> {
            Box::pin(crate::seam_hooks::HookReady)
        }
    };
}

impl VodSharedHooks for FiniteMetadataPause {
    fn before_finite_metadata_reservation(&self, key: &str) -> crate::seam_hooks::HookFuture<'_> {
        let selected = key == self.key;
        Box::pin(async move {
            if selected {
                let _released = self.pause.hold().await;
            }
        })
    }
    finite_build_ready_hook!(before_terminal_replay_join);
    finite_build_ready_hook!(after_control_applied);
    finite_build_ready_hook!(after_segment_wait_registered);
    finite_build_ready_hook!(before_segment_ready_open);
    finite_build_ready_hook!(before_terminal_detach);
    finite_build_ready_hook!(after_rendition_installed);
    finite_build_ready_hook!(after_dormant_purge_removed);
    fn terminal_route_outcome(&self, _: &str) -> Option<bool> {
        None
    }
}

#[tokio::test]
async fn cancelled_finite_metadata_wait_keeps_the_installed_original_cleanup_owner() {
    finite_metadata_wait_abandonment(false, false).await;
}

#[tokio::test]
async fn finite_metadata_deadline_arms_the_same_original_cleanup_owner() {
    finite_metadata_wait_abandonment(true, false).await;
}

#[tokio::test]
async fn ordinary_collector_cancelled_metadata_wait_retains_alias_and_refunds_original_r() {
    finite_metadata_wait_abandonment(false, true).await;
}

#[tokio::test]
async fn ordinary_collector_metadata_deadline_uses_same_paid_service() {
    finite_metadata_wait_abandonment(true, true).await;
}

async fn finite_metadata_wait_abandonment(exhaust_deadline: bool, collected: bool) {
    let mut fixture = finite_cancellation_fixture().await;
    if collected {
        fixture
            .serve
            .initialize_ordinary_finalizer(Instant::now() + Duration::from_secs(30))
            .await
            .expect("actual production collector startup");
    }
    fixture
        .serve
        .shared
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "0")
        .await
        .expect("actual serialized software policy");
    let encoding = Arc::clone(
        fixture
            .recipe
            .encoding
            .as_ref()
            .expect("actual frozen software request"),
    );
    let compatibility_baseline = encoding.admissions.snapshot();
    let legacy = encoding
        .admissions
        .try_admit_software(0, 1, crate::admission::Priority::Live)
        .expect("real legacy idle-pool owner");
    let before_refusal = fixture
        .runtime
        .accounting()
        .expect("before occupied pool")
        .used;
    let refused = finite_software::build(
        &fixture.serve.shared,
        &"b".repeat(64),
        None,
        fixture.recipe.clone(),
        fixture.plan.clone(),
        &fixture.settings,
        &FRESH_FOREGROUND_ADMISSION,
    )
    .await;
    let error = match refused {
        Err(error) => error,
        Ok(_) => panic!("selected R must not bypass the original legacy zero-budget owner"),
    };
    assert!(
        error.contains("compatibility pool"),
        "actual compatibility refusal: {error}"
    );
    assert_eq!(
        fixture.runtime.accounting().expect("pre-R refusal").used,
        before_refusal
    );
    assert_eq!(
        encoding.admissions.snapshot().software_used,
        compatibility_baseline.software_used + 1
    );
    drop(legacy);
    assert_eq!(encoding.admissions.snapshot(), compatibility_baseline);
    if exhaust_deadline {
        fixture.settings.materialize_budget = Duration::from_secs(3);
    }
    let baseline = fixture
        .runtime
        .accounting()
        .expect("initial actual accounting");
    let key = "c".repeat(64);
    let build_gate = fixture
        .serve
        .shared
        .rendition_build_gate(&key)
        .expect("running rendition gate directory")
        .lock_owned()
        .await;
    let pause = crate::seam_hooks::AsyncPause::new("accepted finite metadata reservation");
    let _hooks = fixture.serve.shared.hooks.get_or_install(|| {
        Box::new(FiniteMetadataPause {
            key: key.clone(),
            pause: Arc::clone(&pause),
        })
    });
    let build = {
        let shared = Arc::clone(&fixture.serve.shared);
        let key = key.clone();
        let recipe = fixture.recipe.clone();
        let plan = fixture.plan.clone();
        let settings = fixture.settings.clone();
        tokio::spawn(async move {
            finite_software::build(
                &shared,
                &key,
                None,
                recipe,
                plan,
                &settings,
                &FRESH_FOREGROUND_ADMISSION,
            )
            .await
        })
    };
    let held = pause.reached().await;
    let held_compatibility = encoding.admissions.snapshot().software_used;
    assert!(held_compatibility > compatibility_baseline.software_used);
    assert!(
        encoding
            .admissions
            .try_admit_software(0, 1, crate::admission::Priority::Live)
            .is_none(),
        "same actual selected R blocks another legacy zero-budget owner"
    );
    let original = fixture
        .serve
        .shared
        .finite_closing
        .lock()
        .await
        .get(&key)
        .cloned()
        .expect("original selector is installed before the metadata await");
    let cleanup = shared::PreparedAttemptCleanup::from_closing(original.clone());
    let escaped = cleanup.original_output_for_test().await;
    assert_eq!(
        fixture
            .runtime
            .accounting()
            .expect("accepted R")
            .unknown_peak_producers,
        1
    );
    fixture
        .serve
        .shared
        .purge_if_dormant(&key, Duration::ZERO)
        .await;
    assert!(
        !cleanup.known_closed(),
        "active construction is not cleanup authority"
    );
    if exhaust_deadline {
        match build
            .await
            .expect("original builder returns its real deadline result")
        {
            Err(error) => assert!(error.contains("finite metadata reservation deadline elapsed")),
            Ok(_) => panic!("held original metadata reservation must reach its deadline"),
        }
    } else {
        build.abort();
        let cancelled = match build.await {
            Err(error) => error,
            Ok(_) => panic!("original builder must be cancelled before returning a rendition"),
        };
        assert!(cancelled.is_cancelled());
    }
    drop(held);
    drop(build_gate);
    assert!(
        fixture
            .serve
            .shared
            .finite_closing
            .lock()
            .await
            .get(&key)
            .is_some_and(|current| shared::FiniteClosingRef::ptr_eq(current, &original)),
        "same original cleanup selector"
    );
    assert!(
        !cleanup.known_closed(),
        "actual escaped output still holds the application fence"
    );
    assert_eq!(
        fixture
            .runtime
            .accounting()
            .expect("alias retained")
            .unknown_peak_producers,
        1
    );
    assert_eq!(
        encoding.admissions.snapshot().software_used,
        held_compatibility,
        "cancellation/deadline and original output alias do not release compatibility credit"
    );
    drop(escaped);
    wait_until(
        "original never-entered R known close",
        Duration::from_secs(30),
        || async { cleanup.known_closed() },
    )
    .await;
    assert!(
        !crate::playback_cache::is_pinned(&fixture.serve.shared.base.join(&key)),
        "original closing owner releases the same quota grant after known close"
    );
    assert_eq!(
        encoding.admissions.snapshot(),
        compatibility_baseline,
        "only known original native/app close releases the same compatibility claim"
    );
    let final_accounting = fixture.runtime.accounting().expect("known original refund");
    assert_eq!(final_accounting.unknown_peak_producers, 0);
    assert_eq!(final_accounting.used, baseline.used);
    assert!(!fixture
        .serve
        .shared
        .finite_closing
        .lock()
        .await
        .contains_key(&key));
    if collected {
        // Observation aliases keep the independently paid closing allocation
        // alive after R refund; releasing them permits original pool shutdown.
        drop(original);
        drop(cleanup);
        fixture
            .serve
            .shutdown_ordinary_finalizer(Instant::now() + Duration::from_secs(30))
            .await
            .expect("actual service join and support release");
    }
}

#[tokio::test]
async fn dropped_finite_build_before_publication_keeps_its_original_cleanup_arm() {
    let mut fixture = finite_cancellation_fixture().await;
    Arc::get_mut(
        fixture
            .recipe
            .encoding
            .as_mut()
            .expect("actual frozen encoding"),
    )
    .expect("unpublished original encoding")
    .options
    .software_threads = None;
    fixture
        .serve
        .shared
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "0")
        .await
        .expect("actual serialized software policy");
    let encoding = Arc::clone(
        fixture
            .recipe
            .encoding
            .as_ref()
            .expect("actual frozen software request"),
    );
    let compatibility_baseline = encoding.admissions.snapshot();
    let baseline = fixture
        .runtime
        .accounting()
        .expect("initial actual accounting");
    let key = "d".repeat(64);
    let observation_deadline = Instant::now() + Duration::from_secs(90);
    let epoch = fixture
        .runtime
        .refresh_admission_capacity(observation_deadline)
        .await
        .expect("actual hard capacity observation");
    let (projection, finalized_threads) = finite_profile::compile(
        &fixture.serve.shared,
        &key,
        &fixture.recipe,
        None,
        &fixture.plan,
        epoch,
        fixture
            .runtime
            .accounting()
            .expect("actual node capacity")
            .capacity,
        0,
        0.0,
    )
    .expect("actual finalized encoder creation bound with inherited None");
    drop(projection); // pure projection has no native/admission authority
    let build_gate = fixture
        .serve
        .shared
        .rendition_build_gate(&key)
        .expect("running rendition gate directory")
        .lock_owned()
        .await;
    let rendition = finite_software::build(
        &fixture.serve.shared,
        &key,
        None,
        fixture.recipe.clone(),
        fixture.plan.clone(),
        &fixture.settings,
        &FRESH_FOREGROUND_ADMISSION,
    )
    .await
    .expect("accepted dormant finite build");
    let before_adoption = encoding.admissions.snapshot().software_used;
    assert_eq!(
        before_adoption - compatibility_baseline.software_used,
        encoding
            .resources()
            .cpu_threads
            .max(usize::try_from(finalized_threads).expect("actual bound fits host")),
        "claim covers the actual finalized encoder even above the legacy estimate"
    );
    let original_alias = rendition
        .retained_admission
        .current()
        .expect("same finite compatibility binding");
    assert!(
        original_alias.clone().try_claim_worker().is_none(),
        "actual original worker claim is exclusive"
    );
    let family = VodServe::reserve_media_group(
        &[Arc::clone(&rendition)],
        crate::admission::Priority::Speculative,
    )
    .await
    .expect("family adopts same authentic selected finite credit");
    assert_eq!(family.len(), 1);
    assert!(family[0].same_reservation(&original_alias));
    assert_eq!(
        encoding.admissions.snapshot().software_used,
        before_adoption,
        "family attachment does not charge the same physical request twice"
    );
    assert!(family[0].clone().try_claim_worker().is_none());
    drop(family);
    drop(original_alias);
    let original = fixture
        .serve
        .shared
        .finite_closing
        .lock()
        .await
        .get(&key)
        .cloned()
        .expect("post-build publication still retains the original selector");
    let cleanup = rendition
        .dir
        .finite_build_cleanup_selector()
        .expect("completed build still owns its dormant cleanup arm");
    let escaped = rendition
        .dir
        .finite_output()
        .expect("original output alias");
    assert!(!fixture
        .serve
        .shared
        .renditions
        .lock()
        .await
        .contains_key(&key));
    assert!(!cleanup.known_closed());
    assert!(
        crate::playback_cache::is_pinned(&fixture.serve.shared.base.join(&key)),
        "unpublished original R is globally reserved before its first post-R await"
    );
    assert!(
        rendition
            .dir
            .finite_producer()
            .expect("unpublished original producer")
            .driver_never_registered(),
        "cancellation before exact publication remains genuinely never-spawned"
    );
    drop(rendition);
    drop(build_gate);
    assert!(
        fixture
            .serve
            .shared
            .finite_closing
            .lock()
            .await
            .get(&key)
            .is_some_and(|current| shared::FiniteClosingRef::ptr_eq(current, &original)),
        "same original cleanup selector"
    );
    assert!(
        !cleanup.known_closed(),
        "escaped actual selector prevents final refund"
    );
    assert_eq!(
        fixture
            .runtime
            .accounting()
            .expect("alias retained")
            .unknown_peak_producers,
        1
    );
    assert_eq!(
        encoding.admissions.snapshot().software_used,
        before_adoption,
        "post-build handoff Drop retains the original worker claim through escaped app alias"
    );
    drop(escaped);
    wait_until(
        "post-build original R known close",
        Duration::from_secs(30),
        || async { cleanup.known_closed() },
    )
    .await;
    assert_eq!(
        encoding.admissions.snapshot(),
        compatibility_baseline,
        "same known original close releases post-build compatibility claim"
    );
    let final_accounting = fixture.runtime.accounting().expect("known original refund");
    assert_eq!(final_accounting.unknown_peak_producers, 0);
    assert_eq!(final_accounting.used, baseline.used);
    assert!(!fixture
        .serve
        .shared
        .finite_closing
        .lock()
        .await
        .contains_key(&key));
}

#[path = "finite_software/actor_application.rs"]
mod actor_application;

#[tokio::test]
async fn finite_operator_zero_cache_budget_refuses_before_original_r_entry() {
    let fixture = finite_cancellation_fixture().await;
    let compatibility_pool = fixture
        .recipe
        .encoding
        .as_ref()
        .expect("actual frozen encoding")
        .admissions
        .clone();
    let compatibility_baseline = compatibility_pool.snapshot();
    let before = fixture.runtime.accounting().expect("before quota refusal");
    fixture
        .serve
        .shared
        .store
        .put_setting(plurx_core::store::keys::CACHE_MAX_GB, "0")
        .await
        .expect("operator cache disabled");
    let key = "7".repeat(64);
    let result = finite_software::build(
        &fixture.serve.shared,
        &key,
        None,
        fixture.recipe.clone(),
        fixture.plan.clone(),
        &fixture.settings,
        &FRESH_FOREGROUND_ADMISSION,
    )
    .await;
    let error = result
        .err()
        .expect("zero global budget refuses actual finite builder");
    assert!(error.contains("cache quota"));
    assert!(!fixture
        .serve
        .shared
        .finite_closing
        .lock()
        .await
        .contains_key(&key));
    assert!(!fixture.serve.shared.base.join(&key).exists());
    let after = fixture
        .runtime
        .accounting()
        .expect("quota refusal accounting");
    assert_eq!(after.used, before.used);
    assert_eq!(after.unknown_peak_producers, before.unknown_peak_producers);
    assert_eq!(
        compatibility_pool.snapshot(),
        compatibility_baseline,
        "actual pre-R quota refusal releases only the original unentered compatibility claim"
    );
}
#[tokio::test]
async fn foreign_committed_fence_closes_same_finite_owner_after_stale_cancel_and_coordinator_join()
{
    Box::pin(foreign_finite_fence_cleanup(false, false)).await;
}

#[tokio::test]
async fn refused_adopt_then_committed_fence_closes_same_finite_owner_after_original_aliases() {
    Box::pin(foreign_finite_fence_cleanup(true, false)).await;
}

#[tokio::test]
async fn refused_adopt_past_original_deadline_fences_same_finite_owner_without_origin() {
    Box::pin(foreign_finite_fence_cleanup(true, true)).await;
}

#[tokio::test]
async fn adopted_finite_owner_publishes_its_route_before_reporting_adopted() {
    Box::pin(finite_attempt_case(FiniteAttemptCase::Adopted {
        lose_serving_after_adopt: false,
    })).await;
}

#[tokio::test]
async fn committed_finite_adopt_ends_without_attaching_or_refunding_early() {
    Box::pin(finite_attempt_case(FiniteAttemptCase::Adopted {
        lose_serving_after_adopt: true,
    })).await;
}

async fn foreign_finite_fence_cleanup(refused_adopt: bool, expire_after_refusal: bool) {
    finite_attempt_case(FiniteAttemptCase::Fenced {
        refused_adopt,
        expire_after_refusal,
    })
    .await;
}

enum FiniteAttemptCase {
    Fenced {
        refused_adopt: bool,
        expire_after_refusal: bool,
    },
    Adopted { lose_serving_after_adopt: bool },
}

async fn finite_attempt_case(case: FiniteAttemptCase) {
    let (refused_adopt, expire_after_refusal) = match case {
        FiniteAttemptCase::Fenced {
            refused_adopt,
            expire_after_refusal,
        } => (refused_adopt, expire_after_refusal),
        FiniteAttemptCase::Adopted { .. } => (false, false),
    };
    use plurx_core::store::adaptive_resource_attempts::{
        AttemptClaim, AttemptKey, MutationContext, RequestBinding, RequestKey,
    };
    let fixture = finite_cancellation_fixture().await;
    // Match main: both support services exist before an adaptive R is built.
    // An uncollected R correctly refuses once any support service is present.
    fixture
        .serve
        .initialize_ordinary_finalizer(Instant::now() + Duration::from_secs(30))
        .await
        .expect("actual production ordinary collector before attempt root");
    let store = Arc::clone(&fixture.serve.shared.store);
    let user = store
        .create_user(
            &format!("foreign-fence-{}", uuid::Uuid::new_v4()),
            "unused-fixture-password-hash",
            false,
        )
        .await
        .expect("actual local principal");
    let root = uuid::Uuid::new_v4();
    let mut request = request("foreign-fence-original", 0.0);
    request.file_id = fixture.recipe.file.id;
    request.request_id = Some(root.to_string());
    request.playback_id = uuid::Uuid::new_v4().to_string();
    request.kind = SessionKind::Transcode { height: 360 };
    // A worker envelope carries an immutable VOD request; the fixture default
    // is the live presentation, which worker ingress refuses.
    request.presentation = crate::transcode::Presentation::Vod;
    request.audio_index = fixture.recipe.audio_index;
    request.audio_delivery = fixture.recipe.audio_delivery.clone();
    let mut envelope = crate::media_sessions::RemoteStartRequest {
        retained_output_receiver: None,
        retained_output: None,
        candidate_catalog: None,
        candidate_id: None,
        presentation_target: None,
        decoder_caps: None,
        protocol_version: crate::media_pool::PROTOCOL_VERSION,
        incarnation_id: root.to_string(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
            user_id: user.id,
        },
        source_size: fixture.recipe.file.size,
        source_mtime: fixture.recipe.file.mtime,
        typeless_playlist: false,
        library_channel: None,
        request,
    };
    assert!(envelope.is_valid(), "actual worker envelope shape");
    let snapshot = store
        .playback_planning_snapshot(
            fixture.recipe.file.id,
            &crate::transcode::QUALITY_PLANNING_KEYS,
        )
        .await
        .expect("real planning snapshot")
        .expect("actual source row");
    let source_scope = if matches!(case, FiniteAttemptCase::Adopted { .. }) {
        Some(
            store
                .adaptive_source_scope(
                    snapshot.file.id,
                    snapshot.file.size,
                    snapshot.file.mtime,
                    snapshot.generation,
                )
                .await
                .expect("actual source scope authority")
                .expect("ordinary finite source"),
        )
    } else {
        None
    };
    let binding = RequestBinding {
        version: 1,
        key: RequestKey {
            request_id: format!("foreign-fence-{root}"),
            request_incarnation_id: root,
        },
        principal: envelope.principal.clone(),
        request_fingerprint: crate::media_sessions::bounded_adaptive_digest(&envelope)
            .expect("actual request fingerprint"),
        playback_id: envelope.request.playback_id.clone(),
        recovery_epoch: uuid::Uuid::new_v4(),
        planning_generation: snapshot.generation,
        planning_source_digest: crate::media_sessions::bounded_adaptive_digest(&(
            fixture.recipe.file.id,
            fixture.recipe.file.size,
            fixture.recipe.file.mtime,
        ))
        .expect("actual source row digest"),
        source_scope,
        settings_digest: crate::media_sessions::bounded_adaptive_digest(&snapshot.settings)
            .expect("actual settings digest"),
        intent_digest: envelope
            .adaptive_intent_digest()
            .expect("root-scoped actual intent"),
        // The expiry case needs the original deadline to pass during the
        // test; Prepared and the refused Adopt finish well inside it.
        original_deadline_ms: crate::media_sessions::unix_ms()
            + if expire_after_refusal { 30_000 } else { 90_000 },
        expected_predecessor_incarnation_id: None,
        expected_predecessor_owner_epoch: None,
        expected_desired_revision: None,
    };
    let route = uuid::Uuid::new_v4();
    envelope.incarnation_id = route.to_string();
    envelope.request.request_id = Some(route.to_string());
    let selected_recipe_json =
        serde_json::to_string(&envelope).expect("actual owned worker recipe serializer");
    let node = fixture._selected_store.identity.node_id.clone();
    let domains = binding.source_scope.as_ref().map_or_else(
        || vec![node.clone()],
        |source| source.attempt_domains(&node),
    );
    let claim = AttemptClaim {
        context: MutationContext {
            operation_id: uuid::Uuid::new_v4(),
            expected_request_sequence: 0,
            expected_attempt_sequence: 0,
            now_ms: crate::media_sessions::unix_ms(),
        },
        key: AttemptKey {
            request: binding.key.clone(),
            attempt_id: uuid::Uuid::new_v4(),
            route_incarnation_id: route,
            session_id: uuid::Uuid::new_v4(),
            worker_node_id: node.clone(),
            owner_epoch: 1,
            ordinal: 1,
        },
        binding,
        worker_instance_id: fixture.runtime.owner().owner_id,
        serving_generation: 1,
        domains,
    };
    claim.validate().expect("real Store Claim contract");
    let base = fixture._base.path();
    let manager = Arc::new(
        crate::transcode::TranscodeManager::new(
            Arc::clone(&store),
            base.join("transcode"),
            Default::default(),
            plurx_core::transcode::Pipeline::Cpu,
        )
        .with_cache_layout(
            base.join("cache"),
            base.join("runtime"),
            base.join("subs"),
            fixture.serve.shared.base.clone(),
            "foreign-fence-test".into(),
            node,
            None,
            None,
            Some(Arc::clone(&fixture.runtime)),
        )
        .with_copy_test_vod(Arc::clone(&fixture.serve)),
    );
    let shared = Arc::clone(&fixture.serve.shared);
    let recipe = fixture.recipe.clone();
    let settings = fixture.settings.clone();
    let duration_ms = plan_duration_ms(&fixture.plan);
    let identity = recipe
        .encoding
        .as_ref()
        .expect("actual frozen software encoding")
        .identity(&recipe.file, duration_ms as f64 / 1_000.0);
    let key = rendition_key(&recipe, &identity);
    let key_capacity = key.capacity();
    let serving = crate::serving_fence::ServingFence::new(
        fixture
            ._selected_store
            .replication_monitor()
            .metrics_handle(),
    );
    // Use the real serving-fence state machine to obtain generation1, which
    // the existing original Claim already names. No native/closure fact is set.
    serving.validation_set_ready(true).await;
    serving.validation_set_ready(false).await;
    serving.validation_set_ready(true).await;
    assert_eq!(serving.authority().admit(), Some(claim.serving_generation));
    if let FiniteAttemptCase::Adopted { lose_serving_after_adopt } = case {
        // Adopt attaches through the envelope's own request, so the pending
        // owner is resolved and built from that request the production way.
        let serve = Arc::clone(&fixture.serve);
        let request = envelope.request.clone();
        let file = recipe.file.clone();
        let encoding = Arc::clone(
            recipe
                .encoding
                .as_ref()
                .expect("actual frozen software encoding"),
        );
        manager
            .adopted_publication_regression(
                claim,
                selected_recipe_json,
                key_capacity,
                fixture.settings.clone(),
                &serving,
                lose_serving_after_adopt,
                move |application_bytes| async move {
                    let mut recipe_request = VodRecipeRequest {
                        admission_priority: crate::admission::Priority::Live,
                        request: &request,
                        root_admission: None,
                        soundtrack: None,
                        split_soundtracks: Vec::new(),
                        companion: None,
                        encoding: Some(encoding),
                        retained_capture: RetainedOutputCapture::New,
                        measured_candidate: None,
                    };
                    let prepared = serve
                        .resolve_adaptive_recipe(&mut recipe_request, &file, &settings)
                        .await
                        .expect("same actual selected recipe");
                    let pending = serve
                        .build_adaptive_recipe(prepared, &settings, application_bytes, None, None)
                        .await
                        .unwrap_or_else(|error| {
                            panic!("actual original finite pending: {}", error.message)
                        });
                    let alias = pending
                        .rendition()
                        .dir
                        .finite_output()
                        .expect("actual same output alias");
                    (pending, alias)
                },
            )
            .await;
        fixture
            .serve
            .shutdown_ordinary_finalizer(Instant::now() + Duration::from_secs(30))
            .await
            .expect("same original ordinary collector closes adopted fixture R/S");
        return;
    }
    let make_pending = move |application_bytes| async move {
        let pending = shared
            .prepare_adaptive_attempt(
                key,
                identity,
                None,
                recipe,
                duration_ms,
                &settings,
                crate::vodencode::FiniteAdmissionRequest {
                    priority: crate::admission::Priority::Live,
                    prepared: None,
                    start_seconds: 0.0,
                    #[cfg(target_os = "linux")]
                    successor: None,
                },
                application_bytes,
                None,
                None,
            )
            .await
            .unwrap_or_else(|error| panic!("actual original finite pending: {}", error.message));
        let alias = pending
            .rendition()
            .dir
            .finite_output()
            .expect("actual same output alias");
        (pending, alias)
    };
    manager
        .foreign_fence_cleanup_regression(
            claim,
            selected_recipe_json,
            key_capacity,
            fixture.settings.clone(),
            refused_adopt.then(|| serving.authority()),
            expire_after_refusal,
            make_pending,
        )
        .await;
    fixture
        .serve
        .shutdown_ordinary_finalizer(Instant::now() + Duration::from_secs(30))
        .await
        .expect("same original ordinary collector closes after fenced fixture R/S");
}

#[tokio::test]
async fn selected_copy_request_uses_core_segment_cap_and_admits_same_original_owner() {
    let fixture = finite_cancellation_fixture().await;
    let base = fixture._base.path();
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&fixture.serve.shared.store),
        base.join("profile-transcode"),
        Default::default(),
        plurx_core::transcode::Pipeline::Cpu,
    )
    .with_cache_layout(
        base.join("profile-cache"),
        base.join("profile-runtime"),
        base.join("profile-subs"),
        fixture.serve.shared.base.clone(),
        "selected-copy-profile-test".into(),
        fixture._selected_store.identity.node_id.clone(),
        None,
        None,
        Some(Arc::clone(&fixture.runtime)),
    )
    .with_copy_test_vod(Arc::clone(&fixture.serve));
    manager
        .selected_copy_profile_admission_regression(fixture.recipe.file.id)
        .await;
}

#[tokio::test]
async fn selected_copy_quota_waits_for_original_native_ticket_after_actor_and_app_aliases() {
    selected_copy_quota_fixture(0).await;
}
#[tokio::test]
async fn selected_copy_quota_refuses_only_with_exact_before_r_provenance() {
    selected_copy_quota_fixture(1).await;
}
#[tokio::test]
async fn selected_copy_zero_operator_quota_refuses_actual_start_before_r() {
    selected_copy_quota_fixture(2).await;
}
#[tokio::test]
async fn selected_copy_shutdown_drain_settles_a_close_parked_before_settlement() {
    selected_copy_quota_fixture(3).await;
}
#[tokio::test]
async fn selected_copy_shutdown_drain_ends_live_sessions_and_their_grace() {
    selected_copy_quota_fixture(4).await;
}
async fn selected_copy_quota_fixture(case: u8) {
    let fixture = finite_cancellation_fixture().await;
    let base = fixture._base.path();
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&fixture.serve.shared.store),
        base.join("quota-transcode"),
        Default::default(),
        plurx_core::transcode::Pipeline::Cpu,
    )
    .with_cache_layout(
        base.join("quota-cache"),
        base.join("quota-runtime"),
        base.join("quota-subs"),
        fixture.serve.shared.base.clone(),
        "selected-copy-quota-test".into(),
        fixture._selected_store.identity.node_id.clone(),
        None,
        None,
        Some(Arc::clone(&fixture.runtime)),
    )
    .with_copy_test_vod(Arc::clone(&fixture.serve));
    match case {
        0 => {
            manager
                .selected_copy_quota_terminal_regression(fixture.recipe.file.id)
                .await
        }
        1 => {
            manager
                .selected_copy_quota_refusal_regression(fixture.recipe.file.id)
                .await
        }
        2 => {
            manager
                .selected_copy_zero_quota_regression(fixture.recipe.file.id)
                .await
        }
        3 => {
            manager
                .selected_copy_shutdown_drain_regression(fixture.recipe.file.id)
                .await
        }
        4 => {
            manager
                .selected_copy_shutdown_sessions_regression(fixture.recipe.file.id)
                .await
        }
        _ => unreachable!("closed quota fixture cases"),
    }
}

async fn original_driver_pending(
    fixture: &FiniteCancellationFixture,
) -> (String, shared::PreparedAttemptRendition) {
    let duration_ms = plan_duration_ms(&fixture.plan);
    let identity = fixture
        .recipe
        .encoding
        .as_ref()
        .expect("frozen software recipe")
        .identity(&fixture.recipe.file, duration_ms as f64 / 1_000.0);
    let key = rendition_key(&fixture.recipe, &identity);
    // Charge the concrete prepared owner and its actual abandoned-cleanup
    // frame. This focused fixture has no remote registry/coordinator fields.
    let application_bytes = std::mem::size_of::<shared::PreparedAttemptRendition>()
        + key.capacity()
        + shared::prepared_attempt_cleanup_frame_bytes();
    let pending = fixture
        .serve
        .shared
        .prepare_adaptive_attempt(
            key.clone(),
            identity,
            None,
            fixture.recipe.clone(),
            duration_ms,
            &fixture.settings,
            crate::vodencode::FiniteAdmissionRequest {
                priority: crate::admission::Priority::Live,
                prepared: None,
                start_seconds: 0.0,
                #[cfg(target_os = "linux")]
                successor: None,
            },
            application_bytes,
            None,
            None,
        )
        .await
        .unwrap_or_else(|failure| panic!("actual prepared owner: {}", failure.message));
    (key, pending)
}

#[tokio::test]
async fn ordinary_collector_abandon_registers_before_external_application_release() {
    let fixture = finite_cancellation_fixture().await;
    fixture
        .serve
        .initialize_ordinary_finalizer(Instant::now() + Duration::from_secs(30))
        .await
        .expect("actual production collector startup");
    let baseline = fixture.runtime.accounting().expect("support-paid baseline");
    let (_key, mut pending) = original_driver_pending(&fixture).await;
    pending
        .prepare_worker_binding(Instant::now() + Duration::from_secs(30))
        .await
        .expect("original dormant driver registered before Prepared");
    let original_id = pending
        .original_driver_id_for_test()
        .expect("actual original task");
    let producer = pending
        .rendition()
        .dir
        .finite_producer()
        .expect("original producer");
    let application_lease = pending
        .take_application_lease()
        .expect("actual external registry fence");
    let mut observation = pending.begin_abandon().expect("same paid closing service");
    let cleanup = tokio::time::timeout(Duration::from_secs(5), observation.wait_registered())
        .await
        .expect("registration must precede caller-held application release")
        .expect("original AbandonRegistered observation");
    producer
        .join_installed_driver()
        .await
        .expect("same actual original task joined");
    assert!(producer.original_driver_joined_for_test(original_id).await);
    assert!(
        !cleanup.known_closed(),
        "registration is not native completion"
    );
    assert_eq!(
        fixture
            .runtime
            .accounting()
            .expect("external fence holds R")
            .unknown_peak_producers,
        1
    );
    drop(producer);
    drop(application_lease);
    wait_until(
        "original external application fence drains",
        Duration::from_secs(30),
        || async { cleanup.known_closed() },
    )
    .await;
    assert_eq!(
        fixture.runtime.accounting().expect("actual R refund").used,
        baseline.used
    );
    drop(cleanup);
    fixture
        .serve
        .shutdown_ordinary_finalizer(Instant::now() + Duration::from_secs(30))
        .await
        .expect("same original root release");
}

#[tokio::test]
async fn adopted_prepared_rendition_installs_the_same_original_dormant_driver() {
    let fixture = finite_cancellation_fixture().await;
    let baseline = fixture.runtime.accounting().expect("baseline");
    let (key, mut pending) = original_driver_pending(&fixture).await;
    assert!(pending.original_driver_id_for_test().is_none());
    let producer = pending
        .rendition()
        .dir
        .finite_producer()
        .expect("original producer");
    pending
        .prepare_worker_binding(Instant::now() + Duration::from_secs(30))
        .await
        .expect("original held input binding");
    let original_id = pending
        .original_driver_id_for_test()
        .expect("registered before Prepared");
    // Even a stray notification cannot turn registration into trial entry.
    pending.rendition().kick();
    tokio::task::yield_now().await;
    assert!(producer.driver_dormant_for_test());
    pending
        .prepare_worker_binding(Instant::now() + Duration::from_secs(30))
        .await
        .expect("same binding is idempotent");
    assert_eq!(pending.original_driver_id_for_test(), Some(original_id));
    pending
        .install_after_adoption()
        .await
        .expect("publish original prepared owner");
    assert!(pending.original_driver_id_for_test().is_none());
    assert_eq!(
        producer.installed_driver_id_for_test().await,
        Some(original_id)
    );
    tokio::task::yield_now().await;
    assert!(producer.driver_waiting_for_demand_for_test());
    assert!(fixture
        .serve
        .shared
        .renditions
        .lock()
        .await
        .contains_key(&key));
    drop(pending);
    drop(producer);
    fixture
        .serve
        .shared
        .purge_if_dormant(&key, Duration::ZERO)
        .await;
    wait_until(
        "same original installed task and native owner close",
        Duration::from_secs(30),
        || async {
            fixture
                .runtime
                .accounting()
                .expect("actual accounting")
                .used
                == baseline.used
        },
    )
    .await;
}

#[tokio::test]
async fn cancelled_prepared_binding_joins_original_driver_despite_cancelled_cleanup_waiter() {
    let fixture = finite_cancellation_fixture().await;
    let baseline = fixture.runtime.accounting().expect("baseline");
    let (key, mut pending) = original_driver_pending(&fixture).await;
    let producer = pending
        .rendition()
        .dir
        .finite_producer()
        .expect("original producer");
    // Hold the actual owner lock, not a replacement input implementation, so
    // preparation must suspend after registration but before acquiring inputs.
    let held_owner = producer.hold_original_owner_for_test().await;
    {
        let mut binding =
            Box::pin(pending.prepare_worker_binding(Instant::now() + Duration::from_secs(30)));
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(std::future::Future::poll(binding.as_mut(), &mut context).is_pending());
    }
    assert!(pending.original_driver_id_for_test().is_some());
    assert!(producer.driver_dormant_for_test());
    // Block only closing registration. The original driver can return, while
    // a cancelled waiter cannot consume the cleanup task that owns its join.
    let original_closing = fixture
        .serve
        .shared
        .finite_closing
        .lock()
        .await
        .get(&key)
        .cloned()
        .expect("original pre-entry closing owner");
    let held_registration = original_closing.hold_registration_for_test().await;
    let mut task = pending
        .begin_abandon()
        .expect("transfer exact original driver");
    drop(held_owner);
    assert!(producer
        .wait_driver_quiescent(Instant::now() + Duration::from_secs(30))
        .await
        .expect("original dormant driver returns after stop"));
    assert!(!task.registration_ready());
    assert!(tokio::time::timeout(Duration::ZERO, task.wait_registered())
        .await
        .is_err());
    assert!(!task.registration_ready());
    drop(held_registration);
    let cleanup = task
        .wait_registered()
        .await
        .expect("recover same retained cleanup task");
    drop(producer);
    wait_until(
        "same original prepared cleanup known close",
        Duration::from_secs(30),
        || async { cleanup.known_closed() },
    )
    .await;
    assert_eq!(
        fixture
            .runtime
            .accounting()
            .expect("actual known close")
            .used,
        baseline.used
    );
}

#[tokio::test]
async fn aborted_original_prepared_driver_never_grants_known_close_or_refund() {
    let fixture = finite_cancellation_fixture().await;
    let (_key, mut pending) = original_driver_pending(&fixture).await;
    let producer = pending
        .rendition()
        .dir
        .finite_producer()
        .expect("original producer");
    let held_owner = producer.hold_original_owner_for_test().await;
    {
        let mut binding =
            Box::pin(pending.prepare_worker_binding(Instant::now() + Duration::from_secs(30)));
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(std::future::Future::poll(binding.as_mut(), &mut context).is_pending());
    }
    assert!(producer.driver_dormant_for_test());
    let held = fixture
        .runtime
        .accounting()
        .expect("original full R charge");
    assert_eq!(held.unknown_peak_producers, 1);
    // No await has followed registration: abort the actual original task
    // before its first poll, then retain and join that same handle in cleanup.
    pending.abort_original_driver_for_test();
    let mut task = pending
        .begin_abandon()
        .expect("retain aborted original join");
    drop(held_owner);
    let cleanup = task
        .wait_registered()
        .await
        .expect("original cleanup registration task");
    assert!(!producer
        .wait_driver_quiescent(Instant::now() + Duration::from_secs(30))
        .await
        .expect("actual task recorded an aborted outcome"));
    wait_until(
        "original aborted closing pass returns without settlement",
        Duration::from_secs(30),
        || async { cleanup.close_driver_idle_for_test() },
    )
    .await;
    assert!(!cleanup.known_closed());
    let after = fixture
        .runtime
        .accounting()
        .expect("unknown original charge remains held");
    assert_eq!(after.used, held.used);
    assert_eq!(after.unknown_peak_producers, held.unknown_peak_producers);
}

#[tokio::test]
async fn cancelled_installed_original_driver_join_retains_the_same_dormant_task() {
    let fixture = finite_cancellation_fixture().await;
    let baseline = fixture.runtime.accounting().expect("original baseline");
    let (key, mut pending) = original_driver_pending(&fixture).await;
    let producer = pending
        .rendition()
        .dir
        .finite_producer()
        .expect("original producer");
    pending
        .prepare_worker_binding(Instant::now() + Duration::from_secs(30))
        .await
        .expect("original dormant driver registration");
    let original_id = pending
        .original_driver_id_for_test()
        .expect("same registered original task");
    {
        // The producer retains the original handle before the first binding
        // await. Cancelling a pre-Adopt join only drops this observer; the
        // dormant original task and its handle remain in that same producer.
        let mut join = Box::pin(producer.join_installed_driver());
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(std::future::Future::poll(join.as_mut(), &mut context).is_pending());
    }
    assert_eq!(
        producer.installed_driver_id_for_test().await,
        Some(original_id)
    );
    pending
        .install_after_adoption()
        .await
        .expect("publish the same original task");
    {
        let mut join = Box::pin(producer.join_installed_driver());
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(std::future::Future::poll(join.as_mut(), &mut context).is_pending());
    }
    assert_eq!(
        producer.installed_driver_id_for_test().await,
        Some(original_id)
    );
    pending.rendition().closed.store(true, Release);
    pending.rendition().kick();
    producer
        .join_installed_driver()
        .await
        .expect("cancelled waiter rejoins the same original task");
    assert!(producer.original_driver_joined_for_test(original_id).await);
    drop(pending);
    drop(producer);
    fixture
        .serve
        .shared
        .purge_if_dormant(&key, Duration::ZERO)
        .await;
    wait_until(
        "same original task and native owner positively retire",
        Duration::from_secs(30),
        || async {
            fixture
                .runtime
                .accounting()
                .expect("actual accounting")
                .used
                == baseline.used
        },
    )
    .await;
}

#[tokio::test]
async fn returned_original_driver_destructor_panic_remains_failed_on_every_join() {
    let fixture = finite_cancellation_fixture().await;
    let (key, mut pending) = original_driver_pending(&fixture).await;
    let producer = pending
        .rendition()
        .dir
        .finite_producer()
        .expect("original producer");
    pending
        .prepare_worker_binding(Instant::now() + Duration::from_secs(30))
        .await
        .expect("original dormant driver registration");
    let original_id = pending
        .original_driver_id_for_test()
        .expect("same registered original task");
    pending
        .install_after_adoption()
        .await
        .expect("publish the same original driver");
    let held = fixture.runtime.accounting().expect("original R charge");
    producer.panic_original_driver_after_return_for_test();
    pending.rendition().closed.store(true, Release);
    pending.rendition().kick();
    assert!(producer.join_installed_driver().await.is_err());
    assert!(producer
        .wait_driver_quiescent(Instant::now() + Duration::from_secs(30))
        .await
        .expect("successful callback precedes the actual destructor panic"));
    assert_eq!(
        producer.installed_driver_id_for_test().await,
        Some(original_id)
    );
    for _ in 0..2 {
        assert!(producer.join_installed_driver().await.is_err());
        assert_eq!(
            producer.installed_driver_id_for_test().await,
            Some(original_id)
        );
    }
    assert!(!producer.original_driver_joined_for_test(original_id).await);
    drop(pending);
    fixture
        .serve
        .shared
        .purge_if_dormant(&key, Duration::ZERO)
        .await;
    let closing = fixture
        .serve
        .shared
        .finite_closing
        .lock()
        .await
        .get(&key)
        .cloned()
        .expect("same original failed join remains in closing custody");
    let cleanup = shared::PreparedAttemptCleanup::from_closing(closing);
    wait_until(
        "original failed join closing pass returns without positive settlement",
        Duration::from_secs(30),
        || async { cleanup.close_driver_idle_for_test() },
    )
    .await;
    assert!(!cleanup.known_closed());
    let after = fixture
        .runtime
        .accounting()
        .expect("failed original charge stays held");
    assert_eq!(after.used, held.used);
    assert_eq!(after.unknown_peak_producers, held.unknown_peak_producers);
}

#[tokio::test]
async fn finite_vod_reclaims_running_index_only_after_its_original_close() {
    finite_vod_reclaim_fixture(false).await;
}

#[tokio::test]
async fn finite_vod_prepare_deadline_keeps_original_index_charge() {
    finite_vod_reclaim_fixture(true).await;
}

async fn finite_vod_reclaim_fixture(exhaust_deadline: bool) {
    let mut fixture = finite_cancellation_fixture().await;
    if exhaust_deadline {
        fixture.settings.materialize_budget = Duration::from_secs(3);
    }
    let manager = Arc::new(crate::transcode::TranscodeManager::new(
        Arc::clone(&fixture.serve.shared.store),
        fixture._base.path().join("reclaim-index"),
        plurx_core::transcode::EncoderCaps::default(),
        plurx_core::transcode::Pipeline::Cpu,
    ));
    fixture
        .serve
        .shared
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "2")
        .await
        .expect("same saved pool bound for index and foreground");
    let mut recipe = fixture.recipe.clone();
    let encoding = recipe.encoding.as_ref().expect("ordinary selected software recipe");
    recipe.encoding = Some(
        encoding
            .clone_with_admissions_for_test(manager.admissions())
            .await,
    );

    let started = Arc::new(tokio::sync::Notify::new());
    let closed = crate::seam_hooks::AsyncPause::new("original index work closed");
    let index = {
        let manager = Arc::clone(&manager);
        let started = Arc::clone(&started);
        let closed = Arc::clone(&closed);
        let cache = fixture._base.path().join("index-cache");
        std::fs::create_dir_all(&cache).expect("index cache");
        tokio::spawn(async move {
            crate::fragindex::paced_index_until_reclaimed(&manager, &cache, &started, &closed)
                .await;
        })
    };
    tokio::time::timeout(Duration::from_secs(15), started.notified())
        .await
        .expect("actual index child reached its output stage");
    let background = manager.admissions().snapshot();
    let baseline = fixture.runtime.accounting().expect("pre-R ledger").used;
    assert!(background.background_active);
    assert_eq!(background.software_used, 2);

    let key = "d".repeat(64);
    let mut foreground = Box::pin(finite_software::build(
        &fixture.serve.shared,
        &key,
        None,
        recipe,
        fixture.plan.clone(),
        &fixture.settings,
        &FRESH_FOREGROUND_ADMISSION,
    ));
    let close = tokio::select! {
        held = closed.reached() => held,
        _ = &mut foreground => panic!("the original index still owns its compatibility permit"),
    };
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut foreground)
            .await
            .is_err(),
        "a cleanup request or joined child alone cannot release the original admission"
    );
    assert_eq!(manager.admissions().snapshot().software_used, 2);
    assert_eq!(fixture.runtime.accounting().expect("still pre-R").used, baseline);
    if exhaust_deadline {
        let error = match foreground.await {
            Ok(_) => panic!("an expired foreground request must have no R owner"),
            Err(error) => error,
        };
        assert_eq!(
            crate::transcode::vod_refusal(&error),
            Some((
                "vod_family_capacity",
                "the original fragment index still owns capacity at the prepare deadline"
            ))
        );
        assert_eq!(manager.admissions().snapshot().software_used, 2);
        assert_eq!(fixture.runtime.accounting().expect("expired pre-R").used, baseline);
        drop(close);
        index.await.expect("join the original index attempt");
        assert_eq!(manager.admissions().snapshot().software_used, 0);
        return;
    }
    drop(close);
    index.await.expect("join the original index attempt");

    let rendition = foreground.await.expect("same foreground request rechecks and admits");
    assert!(!manager.admissions().snapshot().background_active);
    let cleanup = rendition
        .dir
        .finite_build_cleanup_selector()
        .expect("original foreground R cleanup selector");
    drop(rendition);
    fixture.serve.shared.purge_if_dormant(&key, Duration::ZERO).await;
    wait_until("foreground cleanup", Duration::from_secs(30), || async {
        cleanup.known_closed()
    })
    .await;
    assert_eq!(manager.admissions().snapshot().software_used, 0);
}

/// The fixture's real h264 video-only source as an indexed-eligible copy:
/// the frozen s1 version, a sealed one-entry index and its one-entry plan.
fn indexed_copy_inputs(fixture: &FiniteCancellationFixture) -> (Recipe, FragmentIndex, SegmentPlan) {
    let version = plurx_core::source_identity::SourceIdentity::parse_s1(
        fixture
            .recipe
            .source_object_version
            .as_deref()
            .expect("frozen source version"),
    )
    .expect("the fixture freezes an exact s1 version");
    let file = fixture.recipe.file.clone();
    let index = finite_indexed::tests::sealed_index(&file, version, &[2]);
    let plan = finite_indexed::tests::plan_for(&index, &[2]);
    assert_eq!(plan.len(), 1, "a 2 s source plans one copy entry");
    let recipe =
        finite_indexed::tests::copy_recipe(file, version, &finite_indexed::tests::sealed_contract());
    (recipe, index, plan)
}

/// Finding 3: the shared build tail classifies a refusal after its cache
/// reservation but before core entry as before any effect, and releases
/// the grant. StaleEpoch is the refusal the tail itself makes: the request
/// was compiled at one admission epoch and the capacity refresh sees
/// another.
#[tokio::test]
async fn indexed_stale_epoch_refusal_is_before_effect_and_releases_the_cache_grant() {
    let fixture = finite_cancellation_fixture().await;
    let shared = &fixture.serve.shared;
    let (recipe, index, plan) = indexed_copy_inputs(&fixture);
    let key = "8".repeat(64);
    let deadline = Instant::now() + Duration::from_secs(30);
    let epoch = fixture
        .runtime
        .refresh_admission_capacity(deadline)
        .await
        .expect("admission epoch");
    let accounting = fixture.runtime.accounting().expect("accounting");
    let candidate = finite_indexed::Candidate {
        key: &key,
        recipe: &recipe,
        index: Some(&index),
        plan: &plan,
        private: false,
        ephemeral: false,
        admission: &FRESH_FOREGROUND_ADMISSION,
    };
    let compiled = match finite_indexed::route(
        &candidate,
        finite_indexed::tests::fixed_facts(
            &shared.base,
            &shared.runtime_cache,
            epoch,
            accounting.capacity,
            accounting.used,
        ),
        &*fixture.runtime,
    )
    .await
    {
        finite_indexed::Route::Indexed(compiled) => *compiled,
        finite_indexed::Route::Legacy(reason) => panic!("eligible copy kept legacy: {reason}"),
    };
    let cache_before = fixture._playback_cache.used_bytes().await.expect("cache use");
    let failure = finite_software::build_indexed(
        shared,
        &key,
        Some(index.clone()),
        recipe.clone(),
        plan.clone(),
        &fixture.settings,
        finite_software::IndexedBuild {
            request: compiled.request,
            // Compiled at `epoch`; the tail's refresh observes a different one.
            epoch: epoch.wrapping_add(1),
            admission_deadline: deadline,
            original_policy_cutoff: deadline,
            projected_metadata: compiled.projected_metadata,
        },
    )
    .await
    .err()
    .expect("a stale epoch refuses the indexed build");
    assert!(failure.before_effect, "{}", failure.message);
    assert!(failure.message.contains("StaleEpoch"), "{}", failure.message);
    assert_eq!(
        fixture._playback_cache.used_bytes().await.expect("cache use"),
        cache_before,
        "the refused build released its cache grant"
    );
    let after = fixture.runtime.accounting().expect("accounting");
    assert_eq!(after.used, accounting.used);
    assert!(!shared.finite_closing.lock().await.contains_key(&key));
    assert!(!shared.base.join(&key).exists());
    assert!(!shared.base.join(format!("{key}.ix1")).exists());
}

/// Through the production entry point, an eligible copy refused before any
/// effect and a retained `<key>.ix1` each build the legacy copy in the same
/// call. On a node with a contained finite producer root the first reaches
/// the build tail and is refused by a zero operator cache budget; this
/// fixture's runtime has no such root, so there it is refused by the root
/// probe before any capture. The tail's own pre-effect refusal is
/// `indexed_stale_epoch_refusal_is_before_effect_and_releases_the_cache_grant`.
/// The retained output is refused by the routing rule and left in place.
#[tokio::test]
async fn pre_effect_indexed_refusals_build_the_legacy_copy_in_the_same_call() {
    let fixture = finite_cancellation_fixture().await;
    let shared = &fixture.serve.shared;
    let (recipe, index, plan) = indexed_copy_inputs(&fixture);
    let before = fixture.runtime.accounting().expect("accounting");
    shared
        .store
        .put_setting(plurx_core::store::keys::CACHE_MAX_GB, "0")
        .await
        .expect("operator cache disabled");
    let refused = "9".repeat(64);
    match finite_indexed::build(
        shared,
        finite_indexed::Candidate {
            key: &refused,
            recipe: &recipe,
            index: Some(&index),
            plan: &plan,
            private: false,
            ephemeral: false,
            admission: &FRESH_FOREGROUND_ADMISSION,
        },
        &fixture.settings,
    )
    .await
    {
        finite_indexed::Outcome::Legacy(reason) => {
            let has_root = fixture.runtime.has_finite_native_root();
            let expected = if has_root {
                "cache quota"
            } else {
                "no contained finite producer"
            };
            assert!(reason.contains(expected), "root {has_root}: {reason}");
        }
        finite_indexed::Outcome::Built(_) => panic!("a zero cache budget admitted the build"),
        finite_indexed::Outcome::Failed(error) => panic!("refused after an effect: {error}"),
    }
    let retained = "a".repeat(64);
    let retained_output = shared.base.join(format!("{retained}.ix1"));
    tokio::fs::create_dir(&retained_output)
        .await
        .expect("retained indexed output");
    for key in [&refused, &retained] {
        let rendition = shared
            .build_rendition_with_storage(
                key,
                Some(index.clone()),
                recipe.clone(),
                plan.clone(),
                &fixture.settings,
                None,
                false,
                None,
                super::shared::AttachmentPurpose::Playback,
                &FRESH_FOREGROUND_ADMISSION,
            )
            .await
            .unwrap_or_else(|error| panic!("{key}: the legacy copy was not built: {error}"));
        assert_eq!(rendition.dir.path(), shared.base.join(key));
        assert!(!rendition.dir.is_finite(), "{key} kept the legacy producer");
    }
    assert!(!shared.base.join(format!("{refused}.ix1")).exists());
    assert!(retained_output.is_dir(), "the retained output is left alone");
    assert!(!shared.finite_closing.lock().await.contains_key(&refused));
    let after = fixture.runtime.accounting().expect("accounting");
    assert_eq!(after.used, before.used, "no finite reservation remains");
}
