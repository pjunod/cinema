/// A recovery that was reserved and then failed to install has been
/// attempted, and the row says so.
///
/// This is the whole reason the budget is not refunded. The alternate is
/// installed against a source whose decode already failed once; a refund
/// on the failure path would hand the same playback another try at it, and
/// the reopen loop this effort is named after is exactly a sequence of
/// attempts that each looked like the first.
///
/// The failure is a real one — an unclearable predecessor scratch, the
/// same fixture the fencing test uses — rather than an injected error, so
/// the settle under test is on the path a real transaction takes out.
#[tokio::test]
async fn a_recovery_that_fails_to_install_still_spends_the_budget() {
    use plurx_core::domain::ProducerRecoveryState;
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let file = store.get_file(file_id).await.expect("get").expect("file");
    let (mgr, _work, _cache) = cached_manager(&store);
    let dir = crate::test_tempdir().expect("session dir");
    seeded_session_dir(dir.path(), 1, 4.0).await;
    let served_name = dir.path().join("init.mp4");
    tokio::fs::create_dir(&served_name)
        .await
        .expect("undeletable served-name fixture");
    let session = Arc::new(test_session(dir.path().to_path_buf()));

    let mut opts = mgr.options_for_tone_map(
        Encoder::VideoToolbox,
        &file,
        720,
        0.0,
        None,
        None,
        None,
        ToneMap::Zscale,
        OutputGrade::Sdr,
    );
    opts.pipeline = Pipeline::Cpu;
    let retry = build_test_transcode_retry(
        &mgr,
        &file,
        &opts,
        Encoder::VideoToolbox,
        EffectiveRateControl::Vbr,
        Pacing::unpaced(),
        dir.path(),
        "budget-spent-on-failure",
    )
    .await
    .expect("a CPU-pipeline hardware attempt has a software rung")
    .with_recovery(DecodeRecoveryReservation {
        ledger: crate::playback_control::ProducerRecoveryLedger::new(
            Arc::clone(&store),
            plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            "playback-failing",
            "epoch-failing",
            "incarnation-1",
        )
        .expect("a complete identity"),
        failed_plan_digest: "a".repeat(64),
    });

    let failed_attempt = session
        .control
        .begin_producer_attempt()
        .await
        .expect("admit the predecessor attempt");
    *session.child.lock().await = Some(AttemptChild::new(
        failed_attempt,
        long_running_child(),
        session.control.clone(),
        None,
    ));

    let result = execute_prepublication_transcode_retry(
        Arc::clone(&session),
        &retry,
        1,
        failed_attempt,
        &retry.actor_recipe,
        crate::playback_control::ProducerDecisionReason::SourceDecodeRetry,
        "budget-spent-on-failure",
    )
    .await;
    assert!(
        matches!(&result, Err(error) if error.contains("clearing predecessor scratch")),
        "the fixture must fail inside the transaction, got {result:?}"
    );

    let row = store
        .producer_recovery_for_epoch(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            "playback-failing",
            "epoch-failing",
        )
        .await
        .expect("read the row")
        .expect("the executor reserved before it installed");
    assert_eq!(
        row.state,
        ProducerRecoveryState::Exhausted,
        "a failed install settles the budget rather than leaving it held"
    );
    assert_eq!(row.failed_incarnation_id, "incarnation-1");
    assert_eq!(row.alternate_plan_digest, retry.observation.plan_digest);
    tokio::time::timeout(Duration::from_secs(1), async {
        while !session.control.is_retired() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("storage failure retires actor ownership");
}

#[tokio::test]
async fn production_fallback_stays_fenced_when_predecessor_cleanup_fails() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let file = store.get_file(file_id).await.expect("get").expect("file");
    let (mgr, _work, _cache) = cached_manager(&store);
    let dir = crate::test_tempdir().expect("session dir");
    seeded_session_dir(dir.path(), 1, 4.0).await;
    let served_name = dir.path().join("init.mp4");
    tokio::fs::create_dir(&served_name)
        .await
        .expect("undeletable served-name fixture");
    tokio::fs::write(served_name.join("predecessor-bytes"), b"old")
        .await
        .expect("predecessor bytes");
    let session = Arc::new(test_session(dir.path().to_path_buf()));
    session.refresh_segments().await;
    let predecessor_live_bytes = session.live_bytes.load(Acquire);
    assert!(predecessor_live_bytes >= 1_024);

    let mut opts = mgr.options_for_tone_map(
        Encoder::VideoToolbox,
        &file,
        720,
        0.0,
        None,
        None,
        None,
        ToneMap::Zscale,
        OutputGrade::Sdr,
    );
    opts.pipeline = Pipeline::Cpu;
    // The production retry executor is what clears predecessor scratch,
    // and its transaction is what has to stay fenced when the clear
    // fails. Drive that, not the retired ladder helper.
    let retry = build_test_transcode_retry(
        &mgr,
        &file,
        &opts,
        Encoder::VideoToolbox,
        EffectiveRateControl::Vbr,
        Pacing::unpaced(),
        dir.path(),
        "fallback-clear-failure",
    )
    .await
    .expect("a CPU-pipeline hardware attempt has a software rung");
    let failed_attempt = session
        .control
        .begin_producer_attempt()
        .await
        .expect("admit the predecessor attempt");
    // The executor terminates the exact failed attempt before it clears
    // scratch, so the fixture needs a predecessor child bound to that
    // attempt. Without one the transaction fails at termination and never
    // reaches the clear this test is about.
    *session.child.lock().await = Some(AttemptChild::new(
        failed_attempt,
        long_running_child(),
        session.control.clone(),
        None,
    ));
    let result = execute_prepublication_transcode_retry(
        Arc::clone(&session),
        &retry,
        1,
        failed_attempt,
        &retry.actor_recipe,
        crate::playback_control::ProducerDecisionReason::ProgressDeadline,
        "fallback-clear-failure",
    )
    .await;

    assert!(
        result.is_err(),
        "an unclearable predecessor scratch must fail the retry transaction"
    );
    assert!(served_name.join("predecessor-bytes").exists());
    assert!(session.replacing_child.load(Acquire));
    // The retired helper left a stopped predecessor handle in the slot and
    // this test asserted on it. That was an artifact of the helper's
    // shape, not a property of the system: the production transaction
    // fails before it installs anything. "No successor" is what matters
    // and this is the assertion that says it.
    assert!(
        session.coherent_path_producer_attempt().await.is_none(),
        "a failed retry transaction installs no successor"
    );
    assert_eq!(
        session.live_bytes.load(Acquire),
        predecessor_live_bytes,
        "predecessor bytes remain charged until verified scratch clearing"
    );
    assert!(
        matches!(
            session.failure_reason(),
            PlaylistError::SessionFailed(reason)
                if reason.contains("clearing predecessor scratch")
                    && reason.contains("init.mp4")
        ),
        "the failure names the scratch clear and the file that blocked it, \
             got {:?}",
        session.failure_reason()
    );
    tokio::time::timeout(Duration::from_secs(1), async {
        while !session.control.is_retired() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("storage failure retires actor ownership");
}

/// A playlist request that already resolved the session Arc still observes
/// retirement promptly. The Arc keeps the object alive; it does not make a
/// superseded session an addressable stream until the startup budget ends.
#[tokio::test]
async fn a_waiting_playlist_keeps_current_retirement_retryable_until_registry_removal() {
    use plurx_core::store::SqliteStore;

    let dir = crate::test_tempdir().expect("tempdir");
    let session = watchdog_session(dir.path(), None, false);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let mgr = Arc::new(TranscodeManager::new(
        store,
        dir.path().join("manager-work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    mgr.playlist_wait_override_ms.store(30_000, Relaxed);
    mgr.sessions
        .lock()
        .await
        .insert("retired-session".into(), Arc::clone(&session));

    let mut playlist = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move { mgr.playlist("retired-session").await }
    });
    tokio::time::sleep(PLAYLIST_WAIT_POLL * 2).await;
    assert!(
        !playlist.is_finished(),
        "the playlist request acquired the session and is waiting for publication"
    );
    assert!(
        session
            .control
            .snapshot()
            .await
            .is_some_and(|lease| lease.last_renewal_kind == "test-start"),
        "waiting itself must not renew the lease"
    );
    assert!(
        mgr.retire_session("retired-session", &session).await,
        "the production retirement path must own this live session"
    );

    let refused = tokio::time::timeout(Duration::from_secs(1), &mut playlist)
        .await
        .expect("retirement must beat the 30-second startup budget")
        .expect("playlist task");
    assert!(matches!(refused, Err(PlaylistError::StartupTimedOut(_))));
    assert!(
        !session.failed.load(Relaxed),
        "routine retirement is gone/superseded, not a producer failure"
    );
}

/// Re-evaluating an unchanged running session must be a no-op. Without the
/// state guard, a healthy playlist poll sends SIGCONT and touches the
/// motion clock, which postpones the actor's producer-progress verdict.
#[tokio::test]
async fn unchanged_flow_control_state_does_not_touch_the_motion_clock() {
    use plurx_core::store::SqliteStore;
    let dir = crate::test_tempdir().expect("tempdir");
    seeded_session_dir(dir.path(), 1, 4.0).await;
    let session = test_session(dir.path().to_path_buf());
    session.refresh_segments().await;
    session.progress.moved_at_ms.store(-10_000, Relaxed);
    let before = session.progress.stalled_for();

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let mgr = TranscodeManager::new(
        store,
        dir.path().join("manager-work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    mgr.apply_ahead_window(
        &session,
        "unchanged-running",
        AheadLimits {
            max_secs: 180,
            max_bytes: 2_000_000_000,
            global_max_bytes: 8_000_000_000,
        },
        0,
        0,
        None,
    )
    .await;

    assert!(!session.suspended.load(Relaxed));
    assert!(
        session.progress.stalled_for() >= before,
        "an unchanged flow-control evaluation must not reset motion"
    );
}

#[tokio::test]
async fn refresh_ignores_predecessor_scratch_during_admitted_cutover() {
    let dir = crate::test_tempdir().expect("tempdir");
    seeded_session_dir(dir.path(), 2, 2.0).await;
    let session = test_session(dir.path().to_path_buf());

    session.replacing_child.store(true, Release);
    let successor = session
        .control
        .begin_producer_attempt()
        .await
        .expect("prepublication successor");
    session.reset_compatibility_delivery(successor).await;
    session.refresh_segments().await;

    assert!(session.segments.lock().await.segs.is_empty());
    assert_eq!(
        session
            .control
            .snapshot()
            .await
            .expect("rolling actor")
            .delivery
            .published_segment,
        None,
        "predecessor scratch cannot be attributed to the admitted successor"
    );
    session.replacing_child.store(false, Release);
}

#[tokio::test]
async fn an_older_playlist_read_cannot_land_with_a_newer_catalog_revision() {
    let dir = crate::test_tempdir().expect("tempdir");
    seeded_session_dir(dir.path(), 2, 2.0).await;
    let session = Arc::new(test_session(dir.path().to_path_buf()));
    let pause = session
        .test_hooks()
        .refresh_after_read
        .arm("refresh_after_read");

    let older = tokio::spawn({
        let session = Arc::clone(&session);
        async move { session.refresh_segments().await }
    });
    let pause_held = pause.reached().await;

    // The first refresh already owns the two-second bytes but has not
    // merged them. A second refresh observes a rewritten three-second
    // timeline and must be the only one allowed to spend revision zero.
    seeded_session_dir(dir.path(), 2, 3.0).await;
    session.refresh_segments().await;
    pause_held.release();
    older.await.expect("older refresh task");

    let index = session.segments.lock().await;
    assert_eq!(index.revision, 1);
    assert_eq!(index.end_ms_of(0), Some(3_000));
    assert_eq!(index.produced_playable_end_ms(), Some(6_000));
}

#[tokio::test]
async fn playlist_owner_sampling_cannot_cross_a_complete_replacement_aba() {
    use plurx_core::store::SqliteStore;

    let dir = crate::test_tempdir().expect("tempdir");
    let manager_dir = crate::test_tempdir().expect("manager tempdir");
    seeded_session_dir(dir.path(), 2, 2.0).await;
    let session = Arc::new(test_session(dir.path().to_path_buf()));
    let owner_pause = session
        .test_hooks()
        .path_owner_sample
        .arm("path_owner_sample");
    let replacement_pause = session.test_hooks().replacement.arm("replacement");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let mgr = Arc::new(TranscodeManager::new(
        store,
        manager_dir.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    mgr.sessions
        .lock()
        .await
        .insert("playlist-aba".into(), Arc::clone(&session));

    let playlist = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move { mgr.playlist_with_owner("playlist-aba").await }
    });
    let owner_pause_held = owner_pause.reached().await;
    let successor = tokio::spawn(complete_seeded_replacement(
        Arc::clone(&session),
        dir.path().to_path_buf(),
        16,
        3.0,
        None,
    ));
    let replacement_pause_held = replacement_pause.reached().await;
    owner_pause_held.release();
    replacement_pause_held.release();
    let successor = successor.await.expect("replacement task");

    let (bytes, owner) = playlist
        .await
        .expect("playlist task")
        .unwrap_or_else(|_| panic!("successor playlist"));
    let text = String::from_utf8(bytes).expect("playlist text");
    assert!(text.contains("#EXTINF:3.000"), "{text}");
    assert!(!text.contains("#EXTINF:2.000"), "{text}");
    assert!(matches!(
        owner.0,
        MediaResponseOwnerKind::Rolling {
            producer_attempt,
            ..
        } if producer_attempt == successor
    ));
}

#[tokio::test]
async fn segment_owner_sampling_cannot_cross_a_complete_replacement_aba() {
    use plurx_core::store::SqliteStore;

    let dir = crate::test_tempdir().expect("tempdir");
    let manager_dir = crate::test_tempdir().expect("manager tempdir");
    seeded_session_dir(dir.path(), 1, 2.0).await;
    tokio::fs::write(dir.path().join("seg00000.ts"), b"predecessor")
        .await
        .expect("predecessor segment");
    let session = Arc::new(test_session(dir.path().to_path_buf()));
    let owner_pause = session
        .test_hooks()
        .path_owner_sample
        .arm("path_owner_sample");
    let replacement_pause = session.test_hooks().replacement.arm("replacement");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let mgr = Arc::new(TranscodeManager::new(
        store,
        manager_dir.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    mgr.sessions
        .lock()
        .await
        .insert("segment-aba".into(), Arc::clone(&session));

    let segment = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move { mgr.segment("segment-aba", "seg00000.ts").await }
    });
    let owner_pause_held = owner_pause.reached().await;
    let successor = tokio::spawn(complete_seeded_replacement(
        Arc::clone(&session),
        dir.path().to_path_buf(),
        16,
        3.0,
        Some(b"successor"),
    ));
    let replacement_pause_held = replacement_pause.reached().await;
    owner_pause_held.release();
    replacement_pause_held.release();
    let successor = successor.await.expect("replacement task");

    let mut segment = segment
        .await
        .expect("segment task")
        .expect("segment open")
        .expect("successor segment");
    let mut bytes = Vec::new();
    bytes.extend_from_slice(
        &segment
            .file
            .read_all_bounded(segment.len, Instant::now() + Duration::from_secs(5))
            .await
            .expect("read successor segment"),
    );
    assert_eq!(bytes, b"successor");
    assert!(matches!(
        segment.response_owner().0,
        MediaResponseOwnerKind::Rolling {
            producer_attempt,
            ..
        } if producer_attempt == successor
    ));
}

#[tokio::test]
async fn http_wait_ledger_counts_parked_requests_until_their_guard_drops() {
    let dir = crate::test_tempdir().expect("tempdir");
    let session = Arc::new(test_session(dir.path().to_path_buf()));
    assert_eq!(session.http_waits.snapshot(), HttpWaitSnapshot::default());
    let first = HttpWaitGuard::enter(&session, Some(7));
    std::thread::sleep(Duration::from_millis(5));
    let second = HttpWaitGuard::enter(&session, Some(9));
    let parked = session.http_waits.snapshot();
    assert_eq!(parked.count, 2);
    assert_eq!(
        parked.oldest_segment,
        Some(7),
        "the oldest wait names its segment"
    );
    assert!(parked.oldest_ms.is_some_and(|ms| ms >= 5), "{parked:?}");
    drop(first);
    let after = session.http_waits.snapshot();
    assert_eq!((after.count, after.oldest_segment), (1, Some(9)));
    drop(second);
    assert_eq!(session.http_waits.snapshot(), HttpWaitSnapshot::default());
}

/// The status reading is only honest if a request that is really waiting
/// shows up in it, and one the client abandons mid-wait leaves it again.
#[tokio::test]
async fn a_parked_segment_request_is_counted_until_the_client_drops_it() {
    use plurx_core::store::SqliteStore;

    let dir = crate::test_tempdir().expect("tempdir");
    let manager_dir = crate::test_tempdir().expect("manager tempdir");
    seeded_session_dir(dir.path(), 1, 2.0).await;
    let session = Arc::new(test_session(dir.path().to_path_buf()));
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let mgr = Arc::new(TranscodeManager::new(
        store,
        manager_dir.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    mgr.sessions
        .lock()
        .await
        .insert("parked-wait".into(), Arc::clone(&session));

    let request = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move {
            mgr.segment_for_publication_before(
                "parked-wait",
                "seg00009.ts",
                Instant::now() + Duration::from_secs(30),
            )
            .await
            .map(|_| ())
        }
    });
    let give_up = Instant::now() + Duration::from_secs(5);
    while session.http_waits.snapshot().count == 0 {
        assert!(
            Instant::now() < give_up,
            "a request for an unpublished segment never registered as a wait"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let parked = session.http_waits.snapshot();
    assert_eq!(parked.count, 1);
    assert_eq!(parked.oldest_segment, Some(9));
    // And the status clients poll carries it, rather than the zero it
    // used to report whatever was happening.
    let status = session_info(
        "parked-wait",
        &session,
        AheadLimits {
            max_secs: 0,
            max_bytes: 0,
            global_max_bytes: 0,
        },
        0,
        0,
    )
    .await;
    assert_eq!(status.http_wait_count, 1);
    assert_eq!(status.http_wait_segment, Some(9));
    assert!(status.http_wait_oldest_ms.is_some());

    request.abort();
    let _ = request.await;
    assert_eq!(
        session.http_waits.snapshot(),
        HttpWaitSnapshot::default(),
        "a request the client dropped mid-wait must not stay counted"
    );
}

/// A cached session skips the publication check and waits only at the
/// loop's final sleep, for a file that is not on disk. That wait counts
/// too.
#[tokio::test]
async fn a_parked_request_on_a_cached_session_is_counted() {
    use plurx_core::store::SqliteStore;

    let dir = crate::test_tempdir().expect("tempdir");
    let manager_dir = crate::test_tempdir().expect("manager tempdir");
    seeded_session_dir(dir.path(), 1, 2.0).await;
    let mut session = test_session(dir.path().to_path_buf());
    session.backing = RollingBacking::Cached {
        directory: dir.path().to_path_buf(),
        manifest: None,
        location: None,
        _reader: None,
    };
    let session = Arc::new(session);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let mgr = Arc::new(TranscodeManager::new(
        store,
        manager_dir.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    mgr.sessions
        .lock()
        .await
        .insert("parked-cached".into(), Arc::clone(&session));

    let request = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move {
            mgr.segment_for_publication_before(
                "parked-cached",
                "seg00009.ts",
                Instant::now() + Duration::from_secs(30),
            )
            .await
            .map(|_| ())
        }
    });
    let give_up = Instant::now() + Duration::from_secs(5);
    while session.http_waits.snapshot().count == 0 {
        assert!(
            !request.is_finished(),
            "the cached lookup returned instead of waiting: {:?}",
            request.await.map(|result| result.is_ok())
        );
        assert!(
            Instant::now() < give_up,
            "a cached request for a missing segment never registered as a wait"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(session.http_waits.snapshot().oldest_segment, Some(9));
    request.abort();
    let _ = request.await;
    assert_eq!(session.http_waits.snapshot(), HttpWaitSnapshot::default());
}

#[tokio::test]
async fn refresh_owner_sampling_cannot_cross_a_complete_replacement_aba() {
    let dir = crate::test_tempdir().expect("tempdir");
    seeded_session_dir(dir.path(), 2, 2.0).await;
    let session = Arc::new(test_session(dir.path().to_path_buf()));
    let owner_pause = session
        .test_hooks()
        .path_owner_sample
        .arm("path_owner_sample");
    let replacement_pause = session.test_hooks().replacement.arm("replacement");

    let refresh = tokio::spawn({
        let session = Arc::clone(&session);
        async move { session.refresh_segments().await }
    });
    let owner_pause_held = owner_pause.reached().await;
    let successor = tokio::spawn(complete_seeded_replacement(
        Arc::clone(&session),
        dir.path().to_path_buf(),
        16,
        3.0,
        None,
    ));
    let replacement_pause_held = replacement_pause.reached().await;
    owner_pause_held.release();
    refresh.await.expect("stale refresh task");
    assert!(session.segments.lock().await.segs.is_empty());
    replacement_pause_held.release();
    let successor = successor.await.expect("replacement task");

    session.refresh_segments().await;
    assert_eq!(
        session.segments.lock().await.produced_playable_end_ms(),
        Some(48_000)
    );
    let delivery = session
        .control
        .snapshot()
        .await
        .expect("rolling actor")
        .delivery;
    assert_eq!(delivery.producer_attempt, successor);
    assert_eq!(delivery.published_end_ms, Some(48_000));
}

#[tokio::test]
async fn retention_finishes_predecessor_deletes_before_reused_successor_paths() {
    let dir = crate::test_tempdir().expect("tempdir");
    seeded_session_dir(dir.path(), 100, 4.0).await;
    let session = watchdog_session(dir.path(), Some(long_running_child()), false);
    let raw = tokio::fs::read_to_string(dir.path().join("index.m3u8"))
        .await
        .expect("seed playlist");
    let mut seeded = SegmentIndex {
        segs: parse_playlist(&raw),
        revision: 0,
    };
    for segment in &mut seeded.segs {
        segment.bytes = 1_024;
    }
    *session.segments.lock().await = seeded;
    session.fetched_end_ms.store(300_000, Relaxed);
    expire_seeded_prefix(&session, 30).await;

    let pause = session
        .test_hooks()
        .retention_unlink
        .arm("retention_unlink");
    let pause_batch = session.test_hooks().retention_batch.arm("retention_batch");
    let gc = tokio::spawn({
        let session = Arc::clone(&session);
        async move { gc_expired_segments(&session).await }
    });
    let pause_held = pause.reached().await;
    let queued_during_pause = session
        .retention_cleanup_queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .len();
    assert!(queued_during_pause > 0);
    assert!(session.retention_cleanup_active.load(Acquire));
    gc_expired_segments(&session).await;
    assert_eq!(
        session
            .retention_cleanup_queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len(),
        queued_during_pause,
        "a repeated repair tick cannot enqueue a second cleanup batch"
    );

    let replacement = tokio::spawn({
        let session = Arc::clone(&session);
        let path = dir.path().to_path_buf();
        async move {
            let (replacement, attempt) = session
                .kill_child_for_replacement()
                .await
                .expect("prepublication replacement");
            clear_session_dir(&path).await.expect("clear predecessor");
            session.confirm_predecessor_scratch_cleared();
            seeded_session_dir(&path, 2, 2.0).await;
            *session.child.lock().await = Some(AttemptChild::new(
                session.control.current_producer_attempt(),
                long_running_child(),
                session.control.clone(),
                None,
            ));
            replacement.complete();
            attempt
        }
    });
    gc.await.expect("retention task");
    let successor = tokio::time::timeout(Duration::from_secs(1), replacement)
        .await
        .expect("slow garbage deletion cannot hold the path transition")
        .expect("replacement task");
    pause_held.release();
    let batch_held = pause_batch.reached().await;
    assert!(
        !session.retention_cleanup_active.load(Acquire),
        "the batch point follows the worker clearing its active flag"
    );
    batch_held.release();
    assert_eq!(session.control.current_producer_attempt(), successor);
    assert!(dir.path().join("seg00000.ts").exists());
    assert!(dir.path().join("seg00001.ts").exists());
}

#[tokio::test]
async fn failed_retention_garbage_unlink_cannot_reexpose_a_served_path() {
    use plurx_core::store::SqliteStore;

    let dir = crate::test_tempdir().expect("tempdir");
    seeded_session_dir(dir.path(), 40, 4.0).await;
    // Built against the manager's own ledger, because the global cap is
    // the ledger now: a fixture with no admission contributes nothing,
    // and this test exists to prove failed physical deletion stays inside
    // the cap.
    let ledger_store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let manager = TranscodeManager::new(
        ledger_store,
        dir.path().join("manager-work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let mut fixture = test_session(dir.path().to_path_buf());
    fixture.scratch = Some(
        manager
            .scratch_ledger
            .reserve(0, HLS_SCRATCH_MAX_BYTES_DEFAULT)
            .expect("fixture admission")
            .bound_to("failed-garbage", 0),
    );
    let session = Arc::new(fixture);
    session.refresh_segments().await;
    session.fetched_end_ms.store(300_000, Relaxed);
    expire_seeded_prefix(&session, 30).await;
    let pause = session
        .test_hooks()
        .retention_unlink
        .arm("retention_unlink");
    let pause_batch = session.test_hooks().retention_batch.arm("retention_batch");

    gc_expired_segments(&session).await;
    let pause_held = pause.reached().await;
    let garbage = session
        .retention_cleanup_queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .first()
        .map(|(path, _)| path.clone())
        .expect("handed-off garbage path");
    tokio::fs::remove_file(&garbage)
        .await
        .expect("replace garbage file");
    tokio::fs::create_dir(&garbage)
        .await
        .expect("force remove_file failure");
    pause_held.release();
    let batch_held = pause_batch.reached().await;
    assert!(
        !session.retention_cleanup_active.load(Acquire),
        "the batch point follows the worker clearing its active flag"
    );
    batch_held.release();

    assert!(!dir.path().join("seg00000.ts").exists());
    assert!(session
        .segments
        .lock()
        .await
        .segs
        .first()
        .is_some_and(|segment| {
            segment.visibility == SegmentVisibility::Deleted && segment.bytes == 0
        }));
    assert!(
        tokio::fs::metadata(&garbage)
            .await
            .is_ok_and(|metadata| metadata.is_dir()),
        "cleanup failure remains confined to an unservable garbage name"
    );
    let retained_bytes = 10 * 1_024;
    let charged_garbage = session.retention_garbage_bytes.load(Acquire);
    assert_eq!(
        charged_garbage, 1_024,
        "only the independently failed item remains charged"
    );
    assert_eq!(
        session.live_bytes.load(Acquire),
        retained_bytes + charged_garbage,
        "failed physical deletion remains included in the hard scratch cap"
    );
    manager
        .sessions
        .lock()
        .await
        .insert("failed-garbage".into(), Arc::clone(&session));
    assert_eq!(
        manager.global_flow_bytes().await.0,
        retained_bytes + charged_garbage,
        "the global hard cap includes failed detached cleanup"
    );
    assert!(!session.retention_cleanup_active.load(Acquire));
    assert_eq!(
        session
            .retention_cleanup_queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len(),
        1,
        "the failed item remains retryable without stranding the tail"
    );
    let mut entries = tokio::fs::read_dir(dir.path()).await.expect("session dir");
    let mut hidden_garbage = 0;
    while let Some(entry) = entries.next_entry().await.expect("directory entry") {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(".plurx-retention-")
        {
            hidden_garbage += 1;
        }
    }
    assert_eq!(
        hidden_garbage, 1,
        "the worker attempts and removes every independent tail entry"
    );

    tokio::fs::remove_dir(&garbage)
        .await
        .expect("release failed-cleanup fixture");
    gc_expired_segments(&session).await;
    tokio::time::timeout(Duration::from_secs(1), async {
        while session.retention_cleanup_active.load(Acquire) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("queued retention retry");
    assert!(session
        .retention_cleanup_queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_empty());
    assert_eq!(session.retention_garbage_bytes.load(Acquire), 0);
    assert_eq!(session.live_bytes.load(Acquire), retained_bytes);
    assert_eq!(manager.global_flow_bytes().await.0, retained_bytes);
}

/// Retention is measured back from the DOWNLOAD frontier and must leave a
/// reload margin behind the observed playhead. This asserts the segment set
/// that actually survives pruning, rather than only restating the constants
/// used to calculate the window.
#[tokio::test]
async fn retention_keeps_a_reload_margin_above_the_observed_fetch_lead() {
    let dir = crate::test_tempdir().expect("tempdir");
    let p = dir.path();
    // Begin with the already-served 300s window this steady-state
    // retention regression observes, then extend writer inventory to 400s.
    seeded_session_dir(p, 75, 4.0).await;
    tokio::fs::write(p.join("init.mp4"), b"i")
        .await
        .expect("write init");

    let session = Arc::new(test_session(p.to_path_buf()));
    install_seeded_served_playlist(&session, 0).await;
    seeded_session_dir(p, 100, 4.0).await;
    session.refresh_segments().await;
    assert_eq!(
        session.segments.lock().await.produced_playable_end_ms(),
        Some(400_000)
    );

    // Physical-iPad regression: AVPlayer fetched through 300s while its
    // playhead was around 180s, despite a 60s preferred forward buffer.
    // The final published window must preserve the configured back buffer
    // plus the control exchange guard behind that playhead.
    let observed_playhead_ms = 180_000;
    let observed_fetched_end_ms = 300_000;
    let required_reload_margin_ms = CLIENT_BACK_BUFFER_SECS * 1_000 + ROLLING_PUBLICATION_GUARD_MS;
    session
        .fetched_end_ms
        .store(observed_fetched_end_ms, Relaxed);
    accept_rolling_publication_demand(
        &session,
        1,
        observed_playhead_ms,
        1.0,
        crate::playback_control::PlaybackDemand::Active,
        crate::playback_control::RenderState::Rendering,
    )
    .await;
    assert!(
        commit_rolling_publication_media(&session, 74, observed_fetched_end_ms).await,
        "download frontier must reach the publication actor"
    );
    // This regression starts after presentation; the hand-built segment
    // inventory does not emit the actor's real advancing frame reports.
    session.control.mark_startup_presented_for_test().await;
    expire_seeded_prefix(&session, 30).await;
    gc_expired_segments(&session).await;
    // This fixture expires files directly instead of advancing them
    // through the publication transition, so mirror the logical retention
    // boundary that production installs before selecting a new snapshot.
    session.publication.lock().await.retention_first_segment = Some(30);
    session
        .publication_cycle_at(
            "retained-window",
            Instant::now() + ROLLING_PUBLICATION_TARGET,
        )
        .await
        .expect("retention boundary reaches the served snapshot");

    // Publication may advance the window beyond the download-retention
    // request. Its combined boundary must still protect C - G - B.
    let (first_retained, retained_start_ms) = {
        let index = session.segments.lock().await;
        let first = index.first_retained_index().expect("retained segment");
        let (start, _) = index.window_ms_of(first).expect("retained window");
        (first, start)
    };
    assert!(first_retained >= 30, "the expired prefix cannot reappear");
    assert!(
        observed_playhead_ms - retained_start_ms >= required_reload_margin_ms,
        "the actual retained set must preserve the configured back buffer and guard"
    );
    assert!(!p.join("seg00029.ts").exists(), "just before the boundary");
    assert!(
        p.join(format!("seg{first_retained:05}.ts")).exists(),
        "retention boundary"
    );
    assert!(p.join("seg00074.ts").exists(), "just inside the window");
    // …and only what is older goes.
    assert!(!p.join("seg00000.ts").exists());
    assert!(!p.join("seg00010.ts").exists());
    assert!(p.join("init.mp4").exists(), "init is never a segment");

    // The writer's history remains complete for duration accounting, but
    // the manager's HTTP-facing view advances past every deleted URI.
    let raw = tokio::fs::read_to_string(p.join("index.m3u8"))
        .await
        .expect("raw playlist");
    assert!(raw.contains("#EXT-X-PLAYLIST-TYPE:EVENT"), "{raw}");
    assert!(raw.contains("seg00000.ts"), "{raw}");

    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let mgr = Arc::new(TranscodeManager::new(
        store,
        p.join("manager-work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    mgr.sessions
        .lock()
        .await
        .insert("retained-window".into(), Arc::clone(&session));
    let (served, playlist_owner) = mgr
        .playlist_with_owner("retained-window")
        .await
        .map_err(|error| error.error)
        .expect("served playlist");
    let served = String::from_utf8(served).expect("playlist utf8");
    assert!(
        served.contains(&format!("#EXT-X-MEDIA-SEQUENCE:{first_retained}")),
        "{served}"
    );
    assert!(!served.contains("#EXT-X-PLAYLIST-TYPE:EVENT"), "{served}");
    assert!(!served.contains("seg00029.ts"), "{served}");
    assert!(
        served.contains(&format!("seg{first_retained:05}.ts")),
        "{served}"
    );
    assert!(
        !served.contains(&format!("seg{:05}.ts", first_retained - 1)),
        "{served}"
    );
    for name in served.lines().filter(|line| line.ends_with(".ts")) {
        assert!(p.join(name).exists(), "served segment must exist: {name}");
    }
    assert!(
        mgr.commit_resolved_media(
            "retained-window",
            &playlist_owner,
            "playlist",
            Some("index.m3u8"),
            true,
        )
        .await,
        "the successful playlist delivery commits its exact owner"
    );
    let before_miss = session.control.snapshot().await.expect("rolling actor");
    assert_eq!(before_miss.last_renewal_kind, "playlist");

    assert!(mgr
        .segment("retained-window", "seg00029.ts")
        .await
        .expect("pruned request")
        .is_none());
    let after_miss = session.control.snapshot().await.expect("rolling actor");
    assert_eq!(
        after_miss.last_renewal_kind, "playlist",
        "a pruned media miss must not change the playback lease source"
    );
    assert!(
        after_miss.idle_for >= before_miss.idle_for,
        "a pruned media miss must not renew the playback lease"
    );

    // Subtitle timing still sees the discarded prefix through the full
    // internal index: segment 30 begins at 120 seconds, not at zero.
    assert_eq!(
        mgr.segment_window("retained-window", 30).await,
        Some((120.0, 124.0))
    );

    // A frontier that has not yet passed the window prunes nothing.
    let fresh = crate::test_tempdir().expect("tempdir");
    seeded_session_dir(fresh.path(), 10, 4.0).await;
    let young = test_session(fresh.path().to_path_buf());
    young.refresh_segments().await;
    young.fetched_end_ms.store(40_000, Relaxed);
    gc_expired_segments(&young).await;
    assert!(fresh.path().join("seg00000.ts").exists());
}

/// The reserve in bytes has to shrink when the bytes stop existing, or the
/// budget would hold a session for scratch it already reclaimed.
#[tokio::test]
async fn pruned_bytes_stop_counting_toward_the_budget() {
    let dir = crate::test_tempdir().expect("tempdir");
    seeded_session_dir(dir.path(), 100, 4.0).await;
    let session = test_session(dir.path().to_path_buf());
    session.refresh_segments().await;
    session.fetched_end_ms.store(300_000, Relaxed);
    expire_seeded_prefix(&session, 30).await;

    let before = session.ahead().await.expect("published").bytes;
    gc_expired_segments(&session).await;
    let after = session.ahead().await.expect("published").bytes;
    assert_eq!(
        before, after,
        "pruning happens BEHIND the frontier, so the ahead figure is untouched"
    );
    // What did change is total scratch, which a refresh re-measures.
    session.refresh_segments().await;
    let total: i64 = session
        .segments
        .lock()
        .await
        .segs
        .iter()
        .map(|s| s.bytes)
        .sum();
    assert!(total < 100 * 1024, "pruned files no longer count: {total}");
}

/// Write a real (tiny) H.264 file, because the fixtures elsewhere are
/// deliberately garbage bytes and ffmpeg refuses them — which is fine when
/// the assertion is about bookkeeping, and useless when it is about
/// telemetry that only exists while ffmpeg is genuinely working.
fn write_real_video(path: &std::path::Path, seconds: u32) {
    let status = std::process::Command::new(
        std::env::var("PLURX_FFMPEG").unwrap_or_else(|_| "ffmpeg".into()),
    )
    .args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "lavfi",
        "-i",
        &format!("testsrc=size=160x120:rate=15:duration={seconds}"),
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-g",
        "15",
        "-bf",
        "2",
        "-y",
    ])
    .arg(path)
    .status();
    assert!(
        status.map(|s| s.success()).unwrap_or(false),
        "fixture encode failed — this test needs a working ffmpeg"
    );
}

/// The same, in HEVC.
///
/// The copy path's Dolby Vision branch is inside `copy_video_args`'s
/// `hevc | h265` arm, so an H.264 fixture never reaches the argv this
/// exists to read — and a probe row that merely *claims* `hevc` over
/// H.264 bytes produces an ffmpeg that fails for the wrong reason. 10-bit,
/// because every Dolby Vision base layer is.
async fn write_real_hevc_video(path: &std::path::Path, seconds: u32) {
    let mut command = tokio::process::Command::new(
        std::env::var("PLURX_FFMPEG").unwrap_or_else(|_| "ffmpeg".into()),
    );
    command
        .kill_on_drop(true)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc=size=160x120:rate=15:duration={seconds}"),
            "-pix_fmt",
            "yuv420p10le",
            "-c:v",
            "libx265",
            "-threads",
            "1",
            "-preset",
            "ultrafast",
            "-x265-params",
            "log-level=none:keyint=15:min-keyint=15:pools=none:frame-threads=1",
            "-tag:v",
            "hvc1",
            "-y",
        ])
        .arg(path);
    let output = tokio::time::timeout(std::time::Duration::from_secs(30), command.output())
        .await
        .expect("HEVC fixture encode exceeded its 30-second deadline")
        .expect("failed to start HEVC fixture encode");
    assert!(
        output.status.success(),
        "HEVC fixture encode failed — this test needs an ffmpeg with libx265: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn rolling_real_copy_complete_retention_attaches_new_owner_and_verified_body() {
    super::require_ffmpeg();
    use plurx_core::store::SqliteStore;

    let media = crate::test_tempdir().expect("media");
    let source = media.path().join("retained.mp4");
    write_real_video(&source, 12);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(
        &store,
        &source.to_string_lossy(),
        plurx_core::domain::ProbeResult {
            duration_ms: Some(12_000),
            container: Some("mp4".into()),
            video_codec: Some("h264".into()),
            width: Some(160),
            height: Some(120),
            ..Default::default()
        },
    )
    .await;
    // Retention is optional: a busy capture refuses rather than slowing
    // ordinary publication. Pace this positive fixture without the default
    // 90-second initial burst, just like d3_copy_session below.
    store
        .put_setting(keys::HLS_READRATE, "1")
        .await
        .expect("paced retention");
    store
        .put_setting(keys::HLS_BURST_SECS, "0")
        .await
        .expect("no initial burst");
    store
        .put_setting(keys::CACHE_MAX_GB, "1")
        .await
        .expect("retained allowance");
    let work = crate::test_tempdir().expect("work");
    let manager = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    // No sampler runs in a test: publish the headroom it would have.
    manager.record_retained_headroom(1 << 50);
    let options = CopySessionOptions {
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
        transcode_audio: false,
        preserve_dolby_vision: false,
        hdr10plus_generated: false,
    };
    let initial = manager
        .start_copy(file_id, 0.0, None, options, "owner", "first")
        .await
        .expect("ordinary initial copy");
    let first = manager
        .sessions
        .lock()
        .await
        .get(&initial.session_id)
        .cloned()
        .expect("first owner");
    assert!(
        first.rolling_artifact.is_none(),
        "cold facts remain uncaptured"
    );
    let production = first
        .rolling_provenance
        .as_ref()
        .expect("actual inherited input");
    assert!(
        first.rolling_collection.is_some(),
        "allowance reserved before publication"
    );
    let artifact = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(artifact) = manager.vod.acquire_rolling_output(production) {
                break artifact;
            }
            assert!(
                !first.failed.load(Acquire),
                "copy failed before retained completion: {:?}",
                first.failure_reason()
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
    let artifact = match artifact {
        Ok(artifact) => artifact,
        Err(elapsed) => {
            // Diagnose only after the unchanged completion deadline. Do
            // not poll/reap the child or wait indefinitely on its owners.
            let actor =
                tokio::time::timeout(Duration::from_secs(1), first.control.snapshot()).await;
            let child = first
                .child
                .try_lock()
                .map_err(|_| "child slot locked")
                .map(|child| {
                    child.as_ref().map(|child| {
                        (
                            child.producer_attempt,
                            child.id(),
                            child.terminal_exit_snapshot(),
                        )
                    })
                });
            let collection = first
                .rolling_collection
                .as_ref()
                .map(|collection| (collection.abandoned(), collection.directory_for_test()));
            let failed = first.failed.load(Acquire);
            let failure = failed.then(|| first.failure_reason());
            panic!(
                "normal child and reader completion publish retained inventory: {elapsed:?}; \
                 failed={failed}; failure={failure:?}; actor={actor:?}; \
                 child(attempt,pid,exit)={child:?}; \
                 collection(abandoned,directory)={collection:?}; retained={:?}",
                manager.vod.retained_snapshot(),
            );
        }
    };
    let rates = artifact.bandwidth().expect("complete mux rates");
    assert!(rates.average_bps > 0 && rates.peak_bps >= rates.average_bps);
    assert!(
        !artifact.covers_resume(13.0),
        "retained media cannot serve a seek past its actual end"
    );
    let next = manager
        .start_copy(file_id, 0.0, None, options, "owner", "second")
        .await
        .expect("compatible new attachment");
    let second = manager
        .sessions
        .lock()
        .await
        .get(&next.session_id)
        .cloned()
        .expect("second owner");
    assert!(second.rolling_artifact.is_some());
    assert!(
        second.child.lock().await.is_none(),
        "no new producer owns the retained body"
    );
    let playlist = manager
        .playlist(&next.session_id)
        .await
        .expect("actual playlist owner");
    assert!(std::str::from_utf8(&playlist)
        .expect("playlist")
        .contains("#EXT-X-ENDLIST"));
    // The replay names the lead and the caption clock its producer had.
    let live = manager
        .playlist(&initial.session_id)
        .await
        .expect("live playlist");
    let leads = |playlist: &[u8]| {
        String::from_utf8_lossy(playlist)
            .lines()
            .filter(|line| line.starts_with(plurx_core::fmp4::PICTURE_LEAD_TAG))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(leads(&live).len(), 1, "one lead: {live:?}");
    assert_eq!(leads(&live), leads(&playlist));
    let film_zero = |session: &Session| {
        session
            .frozen_presentation
            .as_ref()
            .expect("frozen presentation")
            .context
            .film_zero_seconds
    };
    let source_file = &first.frozen_presentation.as_ref().expect("frozen").file;
    assert_eq!(
        Some(film_zero(&first)),
        plurx_core::transcode::rolling_copy_film_zero_seconds(source_file, 0.0)
    );
    assert_eq!(film_zero(&first), film_zero(&second));
    let manifest = artifact.manifest().expect("verified inventory");
    let media_name = manifest
        .objects
        .iter()
        .find(|object| object.name.starts_with("seg"))
        .expect("actual media object")
        .name
        .clone();
    let body = manager
        .segment(&next.session_id, &media_name)
        .await
        .expect("verified GET")
        .expect("retained media ready");
    drop(body);
    let resume = manager
        .start_copy(file_id, 4.0, None, options, "owner", "resume")
        .await
        .expect("resume from the same completed output");
    let resumed = manager
        .sessions
        .lock()
        .await
        .get(&resume.session_id)
        .cloned()
        .expect("resume owner");
    assert!(resume.vod);
    assert_eq!(resume.start_seconds, 4.0);
    assert_eq!(resume.media_origin_seconds, 0.0);
    assert_eq!(resumed.start_seconds, 4.0);
    assert_eq!(resumed.media_origin_seconds, 0.0);
    assert!(Arc::ptr_eq(
        resumed.rolling_artifact.as_ref().expect("retained resume"),
        &artifact
    ));
    assert!(
        resumed.child.lock().await.is_none(),
        "resume must not start a second remux"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let (resume_playlist, owner) = manager
        .playlist_with_owner_before(&resume.session_id, deadline)
        .await
        .map_err(|failure| failure.error)
        .expect("resume playlist");
    assert_eq!(
        &playlist[..],
        &*resume_playlist,
        "resume keeps the complete zero-origin timeline"
    );
    let retained_windows: Vec<_> = std::str::from_utf8(&resume_playlist)
        .expect("playlist")
        .lines()
        .filter_map(|line| line.strip_prefix("#EXTINF:"))
        .scan(0.0, |cursor, duration| {
            let start = *cursor;
            *cursor += duration
                .trim_end_matches(',')
                .parse::<f64>()
                .expect("duration");
            Some((start, *cursor))
        })
        .collect();
    let (sequence, &(start, end)) = retained_windows
        .iter()
        .enumerate()
        .find(|(_, (start, end))| *start <= 4.0 && 4.0 < *end)
        .expect("resume segment");
    // Hold the dynamic index so an asynchronous refresh cannot satisfy
    // the first subtitle window request.
    let dynamic_index = resumed.segments.lock().await;
    let window = manager
        .segment_window_for_owner_before(&resume.session_id, sequence as i64, &owner, deadline)
        .await
        .expect("retained subtitle window");
    let (window_start, window_end) = window.expect("subtitle window");
    assert!((window_start - start).abs() < 0.0000005);
    assert!((window_end - end).abs() < 0.0000005);
    assert!(
        manager
            .segment_window_for_owner_before(&next.session_id, sequence as i64, &owner, deadline)
            .await
            .is_err(),
        "the window is scoped to the retained session owner"
    );
    drop(dynamic_index);
    let &(last_start, _) = retained_windows.last().expect("EOF segment");
    assert!(
        !artifact.covers_resume((last_start * 1_000_000.0).round() / 1_000_000.0),
        "the final cut needs explicit evidence of video coverage"
    );
    assert!(
        first.rolling_artifact.is_none(),
        "already-issued cold owner is never rebound"
    );
    manager.stop_session(&resume.session_id, "test_done").await;
    manager.stop_session(&next.session_id, "test_done").await;
    manager.stop_session(&initial.session_id, "test_done").await;
}

#[tokio::test]
async fn rolling_refused_proof_keeps_real_copy_playable_and_source_identity_closed() {
    super::require_ffmpeg();
    use plurx_core::store::SqliteStore;
    let media = crate::test_tempdir().expect("media");
    let source = media.path().join("ordinary.mp4");
    write_real_video(&source, 12);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(
        &store,
        &source.to_string_lossy(),
        plurx_core::domain::ProbeResult {
            duration_ms: Some(12_000),
            container: Some("mp4".into()),
            video_codec: Some("h264".into()),
            width: Some(160),
            height: Some(120),
            ..Default::default()
        },
    )
    .await;
    store
        .put_setting(keys::CACHE_MAX_GB, "1")
        .await
        .expect("allowance");
    store
        .put_setting(keys::HLS_READRATE, "1")
        .await
        .expect("paced producer");
    let work = crate::test_tempdir().expect("work");
    let manager = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    // No sampler runs in a test: publish the headroom it would have.
    manager.record_retained_headroom(1 << 50);
    let info = manager
        .start_copy(
            file_id,
            0.0,
            None,
            CopySessionOptions {
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
                transcode_audio: false,
                preserve_dolby_vision: false,
                hdr10plus_generated: false,
            },
            "owner",
            "refused-proof",
        )
        .await
        .expect("ordinary copy");
    let session = manager
        .sessions
        .lock()
        .await
        .get(&info.session_id)
        .cloned()
        .expect("owner");
    let production = session
        .rolling_provenance
        .as_ref()
        .expect("actual source binding");
    let collection = session
        .rolling_collection
        .as_ref()
        .expect("bounded optional collection");
    // A received/foreign name is never a hardlink target or proof authority.
    collection.capture(
        source.clone(),
        "../foreign.ts",
        crate::rolling_output::CommittedObject {
            bytes: 1,
            digest: [0; 32],
        },
    );
    assert!(manager.vod.acquire_rolling_output(production).is_none());
    let playlist = manager
        .playlist(&info.session_id)
        .await
        .expect("refusal preserves playback");
    let text = std::str::from_utf8(&playlist).expect("playlist");
    let name = text
        .lines()
        .find(|line| line.starts_with("seg") && !line.starts_with('#'))
        .expect("ordinary materialized media");
    let body = manager
        .segment(&info.session_id, name)
        .await
        .expect("ordinary GET")
        .expect("ordinary body survives proof refusal");
    drop(body);
    manager.stop_session(&info.session_id, "test_done").await;
    // Replacement of the pathname cannot turn the held old input into a
    // fresh source fact, even though its old open descriptor still exists.
    let replacement = media.path().join("replacement.mp4");
    write_real_video(&replacement, 1);
    std::fs::rename(&replacement, &source).expect("replace source object");
    assert!(!production.input_current().await);
    assert!(manager.vod.acquire_rolling_output(production).is_none());
    assert!(session.rolling_artifact.is_none());
}

#[tokio::test]
async fn rolling_real_put_complete_ts_attaches_exact_new_owner() {
    super::require_ffmpeg();
    use plurx_core::store::SqliteStore;
    let media = crate::test_tempdir().expect("media");
    let source = media.path().join("put-input.mp4");
    write_real_video(&source, 12);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(
        &store,
        &source.to_string_lossy(),
        plurx_core::domain::ProbeResult {
            duration_ms: Some(12_000),
            container: Some("mp4".into()),
            video_codec: Some("h264".into()),
            width: Some(160),
            height: Some(120),
            ..Default::default()
        },
    )
    .await;
    store
        .put_setting(keys::CACHE_MAX_GB, "1")
        .await
        .expect("allowance");
    store
        .put_setting(keys::HLS_READRATE, "0")
        .await
        .expect("unpaced");
    let work = crate::test_tempdir().expect("work");
    let manager = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    // No sampler runs in a test: publish the headroom it would have.
    manager.record_retained_headroom(1 << 50);
    let first = manager
        .start(file_id, 120, 0.0, None, None, "owner", "first-put")
        .await
        .expect("real PUT transcode");
    let session = manager
        .sessions
        .lock()
        .await
        .get(&first.session_id)
        .cloned()
        .expect("first");
    let production = session
        .rolling_provenance
        .as_ref()
        .expect("held actual input");
    let artifact = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(artifact) = manager.vod.acquire_rolling_output(production) {
                break artifact;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("normal complete PUT inventory");
    let manifest = artifact.manifest().expect("complete inventory");
    assert!(
        !manifest.contains_object("init.mp4"),
        "TS must not invent initialization"
    );
    let name = manifest
        .objects
        .iter()
        .find(|object| object.name.ends_with(".ts"))
        .expect("actual muxed TS")
        .name
        .clone();
    let next = manager
        .start(file_id, 120, 0.0, None, None, "owner", "second-put")
        .await
        .expect("new exact transcode attachment");
    let next_session = manager
        .sessions
        .lock()
        .await
        .get(&next.session_id)
        .cloned()
        .expect("next");
    assert!(next_session.rolling_artifact.is_some());
    assert!(next_session.child.lock().await.is_none());
    let playlist = manager
        .playlist(&next.session_id)
        .await
        .expect("retained TS playlist");
    assert!(std::str::from_utf8(&playlist)
        .expect("playlist")
        .contains("#EXT-X-ENDLIST"));
    let body = manager
        .segment(&next.session_id, &name)
        .await
        .expect("verified TS GET")
        .expect("complete TS body");
    drop(body);
    assert!(session.rolling_artifact.is_none());
    manager.stop_session(&next.session_id, "test_done").await;
    manager.stop_session(&first.session_id, "test_done").await;
}

#[tokio::test]
async fn rolling_integrity_refusal_is_one_way_and_retained_copy_bypasses_full_scratch() {
    super::require_ffmpeg();
    use plurx_core::store::SqliteStore;
    let media = crate::test_tempdir().expect("media");
    let source = media.path().join("integrity.mp4");
    write_real_video(&source, 12);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(
        &store,
        &source.to_string_lossy(),
        plurx_core::domain::ProbeResult {
            duration_ms: Some(12_000),
            container: Some("mp4".into()),
            video_codec: Some("h264".into()),
            width: Some(160),
            height: Some(120),
            ..Default::default()
        },
    )
    .await;
    store
        .put_setting(keys::CACHE_MAX_GB, "1")
        .await
        .expect("allowance");
    // Obtain the complete retained fixture before testing its revocation;
    // optional capture contention belongs to the dedicated busy-owner test.
    store
        .put_setting(keys::HLS_READRATE, "1")
        .await
        .expect("paced retention");
    store
        .put_setting(keys::HLS_BURST_SECS, "0")
        .await
        .expect("no initial burst");
    let work = crate::test_tempdir().expect("work");
    let manager = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    // No sampler runs in a test: publish the headroom it would have.
    manager.record_retained_headroom(1 << 50);
    let options = CopySessionOptions {
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
        transcode_audio: false,
        preserve_dolby_vision: false,
        hdr10plus_generated: false,
    };
    let first = manager
        .start_copy(file_id, 0.0, None, options, "owner", "integrity-first")
        .await
        .expect("real producer");
    let incumbent = manager
        .sessions
        .lock()
        .await
        .get(&first.session_id)
        .cloned()
        .expect("first");
    let production = incumbent.rolling_provenance.as_ref().expect("held source");
    let artifact = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(artifact) = manager.vod.acquire_rolling_output(production) {
                break artifact;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("real complete body");
    let name = artifact
        .manifest()
        .expect("manifest")
        .objects
        .iter()
        .find(|object| object.name.starts_with("seg"))
        .expect("media")
        .name
        .clone();
    // Admission is intentionally impossible for any new producer. Exact
    // retained attachment must resolve before the scratch reservation.
    store
        .put_setting(keys::HLS_SCRATCH_MAX_BYTES, "1")
        .await
        .expect("full scratch");
    assert!(
        manager.scratch_ledger.reserve(1, 1).is_err(),
        "incumbent keeps its real charge"
    );
    let next = manager
        .start_copy(file_id, 0.0, None, options, "owner", "integrity-next")
        .await
        .expect("retained answer bypasses producer admission");
    let session = manager
        .sessions
        .lock()
        .await
        .get(&next.session_id)
        .cloned()
        .expect("retained");
    assert!(session.scratch.is_none());
    assert!(session.child.lock().await.is_none());
    let held_body = manager
        .segment(&next.session_id, &name)
        .await
        .expect("verified GET")
        .expect("issued immutable body");
    std::fs::write(artifact.directory.join(&name), b"corrupt").expect("owned fixture corruption");
    assert!(
        matches!(
            manager
                .segment_for_publication(&next.session_id, &name)
                .await,
            Ok(SegmentPublication::Failed(_))
        ),
        "real HTTP integrity classification"
    );
    assert!(!artifact.acquirable());
    assert!(manager.vod.acquire_rolling_output(production).is_none());
    assert!(
        manager.vod.acquire_rolling_output(production).is_none(),
        "no TTL renewal/reacquisition"
    );
    if let Ok(ordinary) = manager
        .start_copy(file_id, 0.0, None, options, "owner", "integrity-third")
        .await
    {
        let ordinary_session = manager
            .sessions
            .lock()
            .await
            .get(&ordinary.session_id)
            .cloned()
            .expect("ordinary recovery");
        assert!(
            ordinary_session.rolling_artifact.is_none(),
            "bad artifact is not reacquired"
        );
        manager
            .stop_session(&ordinary.session_id, "test_done")
            .await;
    }
    assert!(
        incumbent.rolling_artifact.is_none(),
        "issued cold facts remain unchanged"
    );
    drop(held_body);
    manager.stop_session(&next.session_id, "test_done").await;
    manager.stop_session(&first.session_id, "test_done").await;
}

#[tokio::test]
async fn rolling_busy_optional_capture_never_waits_on_ordinary_publication() {
    super::require_ffmpeg();
    use plurx_core::store::SqliteStore;
    let media = crate::test_tempdir().expect("media");
    let source = media.path().join("busy-proof.mp4");
    write_real_video(&source, 12);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(
        &store,
        &source.to_string_lossy(),
        plurx_core::domain::ProbeResult {
            duration_ms: Some(12_000),
            container: Some("mp4".into()),
            video_codec: Some("h264".into()),
            width: Some(160),
            height: Some(120),
            ..Default::default()
        },
    )
    .await;
    store
        .put_setting(keys::CACHE_MAX_GB, "1")
        .await
        .expect("allowance");
    store
        .put_setting(keys::HLS_READRATE, "1")
        .await
        .expect("paced writer");
    let work = crate::test_tempdir().expect("work");
    let manager = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    // No sampler runs in a test: publish the headroom it would have.
    manager.record_retained_headroom(1 << 50);
    let info = manager
        .start_copy(
            file_id,
            0.0,
            None,
            CopySessionOptions {
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
                transcode_audio: false,
                preserve_dolby_vision: false,
                hdr10plus_generated: false,
            },
            "owner",
            "busy-proof",
        )
        .await
        .expect("ordinary start");
    let session = manager
        .sessions
        .lock()
        .await
        .get(&info.session_id)
        .cloned()
        .expect("session");
    let collection = session
        .rolling_collection
        .as_ref()
        .expect("optional reservation");
    let held = collection.hold_optional_capture_for_test().await;
    // This is the actual synchronous capture boundary used by both writers.
    // A stalled owner cannot be joined by the ordinary commit path.
    collection.capture(
        source,
        "seg00099.m4s",
        crate::rolling_output::CommittedObject {
            bytes: 1,
            digest: [0; 32],
        },
    );
    let playlist =
        tokio::time::timeout(Duration::from_secs(20), manager.playlist(&info.session_id))
            .await
            .expect("ordinary publication independent of optional owner")
            .expect("playlist");
    assert!(!playlist.is_empty());
    assert!(manager
        .vod
        .acquire_rolling_output(session.rolling_provenance.as_ref().expect("source"))
        .is_none());
    drop(held);
    manager.stop_session(&info.session_id, "test_done").await;
}

// ---- D3 (main-merge defects 2026-10-04): retention containment --------

/// A real 12 s copy session with retention on. `readrate` 1 spaces
/// segment capture and reaches EOF within the 30 s publication budget.
async fn d3_copy_session(
    readrate: &str,
    retention: bool,
) -> (
    Arc<TranscodeManager>,
    Arc<Session>,
    StartInfo,
    i64,
    tempfile::TempDir,
    tempfile::TempDir,
) {
    super::require_ffmpeg();
    use plurx_core::store::SqliteStore;
    let media = crate::test_tempdir().expect("media");
    let source = media.path().join("d3.mp4");
    write_real_video(&source, 12);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(
        &store,
        &source.to_string_lossy(),
        plurx_core::domain::ProbeResult {
            duration_ms: Some(12_000),
            container: Some("mp4".into()),
            video_codec: Some("h264".into()),
            width: Some(160),
            height: Some(120),
            ..Default::default()
        },
    )
    .await;
    store
        .put_setting(keys::CACHE_MAX_GB, "1")
        .await
        .expect("allowance");
    store
        .put_setting(keys::HLS_READRATE, readrate)
        .await
        .expect("pacing");
    // The default 90 s burst consumes this entire 12 s fixture before
    // retention can be abandoned; pacing needs a zero burst as well.
    store
        .put_setting(keys::HLS_BURST_SECS, "0")
        .await
        .expect("no initial burst");
    let work = crate::test_tempdir().expect("work");
    let manager = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    manager.record_retained_headroom(1 << 50);
    let (info, session) = d3_start(&manager, file_id, retention, "d3").await;
    (manager, session, info, file_id, media, work)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn browser_hdr10_split_recoverable_local_start_failures_offer_vod() {
    use crate::transcode::manager_create::preferred_copy_can_try_vod;
    use crate::transcode::manager_start::{
        BrowserHdr10SplitStart, BrowserSplitTestFailure, BROWSER_HDR10_SPLIT_UNAVAILABLE,
        BROWSER_SPLIT_TEST_FAILURE,
    };
    use plurx_core::{
        domain::{AudioStream, ProbeResult},
        store::SqliteStore,
    };

    let root = crate::test_tempdir().expect("startup fixture");
    let source = root.path().join("source.mkv");
    tokio::fs::write(&source, b"source fixture")
        .await
        .expect("source file");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(
        &store,
        source.to_str().expect("source path"),
        ProbeResult {
            duration_ms: Some(30_000),
            container: Some("mkv".to_owned()),
            video_codec: Some("hevc".to_owned()),
            raw_json: Some(
                r#"{"streams":[{"index":0,"codec_type":"video","codec_name":"hevc"}]}"#.to_owned(),
            ),
            width: Some(3840),
            height: Some(2160),
            audio_streams: vec![AudioStream {
                codec: "aac".to_owned(),
                channels: Some(2),
                ..Default::default()
            }],
            ..Default::default()
        },
    )
    .await;
    let mut manager = TranscodeManager::new(
        store,
        root.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let original_work_dir = manager.work_dir.clone();
    // Replace only the logical rolling output path. The original cache and
    // VOD paths still belong to this fixture under the valid work directory.
    let blocked_dir = root.path().join("blocked");
    tokio::fs::write(&blocked_dir, b"not a directory")
        .await
        .expect("blocking file");
    manager.work_dir = blocked_dir;
    let try_start = async |manager: &TranscodeManager, file_id, expired| {
        let now = tokio::time::Instant::now();
        let stage = if expired {
            now
        } else {
            now + Duration::from_secs(5)
        };
        let outer = now + Duration::from_secs(10);
        let outcome = manager
            .start_copy_with_audio_offset(
                file_id,
                0.0,
                None,
                0,
                CopySessionOptions {
                    hdr10plus_generated: false,
                    convert_dolby_vision: false,
                    dual_layer_as_copied: false,
                    transcode_audio: true,
                    preserve_dolby_vision: false,
                },
                "viewer",
                "viewer",
                None,
                Some(stage),
                None,
                "browser-start",
                true,
                None,
                None,
                Some(false),
                false,
                false,
                true,
                false,
                None,
                None,
                None,
                None,
                Some(BrowserHdr10SplitStart {
                    cleanup_deadline: outer,
                }),
            )
            .await;
        let Err(error) = outcome else {
            panic!("fixture unexpectedly started rolling")
        };
        assert!(manager.sessions.lock().await.is_empty());
        (error, outer)
    };
    let assert_declines_to_vod = |(error, deadline): (String, _), detail: &str| {
        assert_eq!(
            vod_refusal(&error).map(|(code, _)| code),
            Some(BROWSER_HDR10_SPLIT_UNAVAILABLE)
        );
        assert!(error.contains(detail), "{error}");
        assert!(preferred_copy_can_try_vod(
            &error,
            BROWSER_HDR10_SPLIT_UNAVAILABLE,
            Some(deadline)
        ));
    };

    assert_declines_to_vod(
        try_start(&manager, file_id, true).await,
        "admission deadline",
    );
    assert_declines_to_vod(
        try_start(&manager, file_id, false).await,
        "creating session dir",
    );
    let (missing, deadline) = try_start(&manager, i64::MAX, false).await;
    assert!(!preferred_copy_can_try_vod(
        &missing,
        BROWSER_HDR10_SPLIT_UNAVAILABLE,
        Some(deadline)
    ));

    manager.work_dir = original_work_dir;
    for (fault, detail) in [
        (
            BrowserSplitTestFailure::ScratchUpload,
            "binding the scratch upload endpoint",
        ),
        (
            BrowserSplitTestFailure::ProducerSpawn,
            "spawning copy pipe producer",
        ),
    ] {
        let result = BROWSER_SPLIT_TEST_FAILURE
            .scope(fault, try_start(&manager, file_id, false))
            .await;
        assert_declines_to_vod(result, detail);
    }
}

/// Start one copy with the viewer's per-playback opt-out when requested.
async fn d3_start(
    manager: &Arc<TranscodeManager>,
    file_id: i64,
    retention: bool,
    playback_id: &str,
) -> (StartInfo, Arc<Session>) {
    let supersession_user = serde_json::json!(["username", "owner"]).to_string();
    let info = manager
        .start_copy_with_audio_offset(
            file_id,
            0.0,
            None,
            0,
            CopySessionOptions {
                hdr10plus_generated: false,
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
                transcode_audio: false,
                preserve_dolby_vision: false,
            },
            "owner",
            &supersession_user,
            None,
            None,
            None,
            playback_id,
            false,
            None,
            None,
            (!retention).then_some(false),
            false,
            false,
            false,
            false,
            None,
            None,
            #[cfg(unix)]
            None,
            #[cfg(target_os = "linux")]
            None,
            #[cfg(target_os = "linux")]
            None,
        )
        .await
        .expect("ordinary start");
    let session = manager
        .sessions
        .lock()
        .await
        .get(&info.session_id)
        .cloned()
        .expect("session");
    (info, session)
}

async fn d3_wait_for_links(directory: &std::path::Path) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if std::fs::read_dir(directory).is_ok_and(|mut entries| entries.next().is_some()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the collection linked a segment");
}

#[tokio::test]
async fn a_playback_that_declines_retention_collects_nothing() {
    let (manager, session, info, _file_id, _media, _work) = d3_copy_session("1", false).await;
    assert!(
        session.rolling_collection.is_none(),
        "retain_output: Some(false) keeps this playback's output out of the retained cache"
    );
    manager.stop_session(&info.session_id, "test_done").await;
}

/// The opt-out stops this playback collecting, never its reuse of a
/// retained copy that already exists.
#[tokio::test]
async fn an_opted_out_start_still_reuses_an_existing_retained_copy() {
    let (manager, session, info, file_id, _media, _work) = d3_copy_session("1", true).await;
    let production = session.rolling_provenance.as_ref().expect("production");
    tokio::time::timeout(Duration::from_secs(30), async {
        while manager.vod.acquire_rolling_output(production).is_none() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the first playback published its retained copy");
    manager.stop_session(&info.session_id, "test_done").await;
    drop(session);
    let (declined, reused) = d3_start(&manager, file_id, false, "d3-declined").await;
    assert!(
        reused.rolling_artifact.is_some(),
        "an opted-out start is served from the existing retained copy"
    );
    assert!(
        reused.rolling_collection.is_none(),
        "and collects nothing of its own"
    );
    manager
        .stop_session(&declined.session_id, "test_done")
        .await;
}

#[tokio::test]
async fn rolling_retention_is_on_by_default_and_the_viewer_can_stop_it_mid_playback() {
    let (manager, session, info, _file_id, _media, _work) = d3_copy_session("1", true).await;
    let collection = session
        .rolling_collection
        .as_ref()
        .expect("with a cache budget, rolling retention needs no switch");
    assert!(!collection.abandoned());
    assert!(!manager.output_retention_refused(&info.session_id));
    manager.stop_output_retention(&info.session_id).await;
    assert!(
        collection.abandoned(),
        "turning it off mid-playback abandons the collection"
    );
    assert!(manager.output_retention_refused(&info.session_id));
    // Idempotent.
    manager.stop_output_retention(&info.session_id).await;
    manager.stop_session(&info.session_id, "test_done").await;
}

#[tokio::test]
async fn abandon_releases_links_while_session_alive() {
    let (manager, session, info, _file_id, _media, _work) = d3_copy_session("1", true).await;
    let collection = session.rolling_collection.as_ref().expect("collection");
    let directory = collection.directory_for_test();
    d3_wait_for_links(&directory).await;
    collection.abandon("test");
    // A published link can still hold the capture gate. Collection is
    // deferred until that owned capture settles, even with a live session.
    tokio::time::timeout(Duration::from_secs(30), async {
        while directory.exists() {
            manager.vod.maintain().await;
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("abandoned links collected after capture settles");
    assert!(
        manager.sessions.lock().await.contains_key(&info.session_id),
        "the session is still playing"
    );
    assert!(
        !directory.exists(),
        "an abandoned collection's links are released while its session lives"
    );
    manager.stop_session(&info.session_id, "test_done").await;
}

#[tokio::test]
async fn abandon_is_a_no_op_once_published() {
    let (manager, session, info, _file_id, _media, _work) = d3_copy_session("1", true).await;
    let production = session.rolling_provenance.as_ref().expect("production");
    let artifact = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(artifact) = manager.vod.acquire_rolling_output(production) {
                break artifact;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("published");
    drop(artifact);
    session
        .rolling_collection
        .as_ref()
        .expect("collection")
        .abandon("test");
    manager.vod.maintain().await;
    assert!(
        manager.vod.acquire_rolling_output(production).is_some(),
        "attached sessions serve from a published artifact: abandon cannot touch it"
    );
    manager.stop_session(&info.session_id, "test_done").await;
}

#[tokio::test]
async fn capture_racing_abandon_leaves_no_link() {
    let (manager, session, info, file_id, _media, work) = d3_copy_session("1", true).await;
    let production = session.rolling_provenance.as_ref().expect("production");
    // A collection of its own on the session's filesystem, so the live
    // session's captures can take neither the pause nor the gate.
    let collection = manager
        .vod
        .begin_rolling_collection(
            Arc::clone(production),
            1 << 30,
            1 << 20,
            Instant::now() + Duration::from_secs(60),
            Arc::clone(manager.scratch_ledger.headroom()),
            work.path(),
            file_id,
            "d3-race",
        )
        .await
        .expect("collection");
    let directory = collection.directory_for_test();
    let source = work.path().join("late.m4s");
    std::fs::write(&source, [7_u8; 64]).expect("late object");
    let (reached, resume) = collection.pause_next_link_for_test();
    collection.capture(
        source,
        "seg09999.m4s",
        crate::rolling_output::CommittedObject {
            bytes: 64,
            digest: [0; 32],
        },
    );
    // The capture holds the gate and has passed every check, including
    // `refused`; the abandonment lands in the window before its link.
    tokio::task::spawn_blocking(move || reached.recv())
        .await
        .expect("join")
        .expect("the capture reached its link");
    collection.abandon("test");
    assert!(collection.abandoned());
    manager.vod.maintain().await;
    assert!(
        directory.exists(),
        "the collector waits while a capture holds the gate"
    );
    resume.send(()).expect("resume the capture");
    // The capture links, sees the abandonment, takes its link back and
    // only then releases the gate.
    drop(collection.hold_optional_capture_for_test().await);
    assert!(
        !directory.join("seg09999.m4s").exists(),
        "a capture that raced an abandonment takes back its own link"
    );
    manager.vod.maintain().await;
    assert!(
        !directory.exists(),
        "and the collector then frees the directory"
    );
    drop(collection);
    manager.stop_session(&info.session_id, "test_done").await;
}

/// Segments committed while an earlier link is still in flight wait for it:
/// retention is kept, publication does not wait, and the completed output
/// holds every one of them.
#[tokio::test]
async fn captures_behind_a_slow_link_are_queued_and_published() {
    let (manager, session, info, file_id, _media, work) = d3_copy_session("1", true).await;
    // The session's own collection must not publish under the same binding.
    session
        .rolling_collection
        .as_ref()
        .expect("session collection")
        .abandon("test");
    let production = session.rolling_provenance.as_ref().expect("production");
    let collection = manager
        .vod
        .begin_rolling_collection(
            Arc::clone(production),
            1 << 30,
            1 << 20,
            Instant::now() + Duration::from_secs(60),
            Arc::clone(manager.scratch_ledger.headroom()),
            work.path(),
            file_id,
            "queued-links",
        )
        .await
        .expect("collection");
    let duration = plurx_core::output_measurement::WireDuration::parse("4.000000");
    let mut members = Vec::new();
    for index in 0..4_u8 {
        std::fs::write(
            work.path().join(format!("queued-{index}.m4s")),
            [index; 64],
        )
        .expect("object");
        members.push((
            format!("seg0000{index}.m4s"),
            crate::rolling_output::CommittedObject {
                bytes: 64,
                digest: [index; 32],
            },
            duration,
        ));
    }
    let capture = |index: usize| {
        let (name, object, _) = &members[index];
        collection.capture(
            work.path().join(format!("queued-{index}.m4s")),
            name,
            object.clone(),
        );
    };
    let (reached, resume) = collection.pause_next_link_for_test();
    capture(0);
    tokio::task::spawn_blocking(move || reached.recv())
        .await
        .expect("join")
        .expect("the first capture reached its link");
    // The first link is parked: these return without waiting for it.
    capture(1);
    capture(2);
    assert!(
        !collection.abandoned(),
        "a busy link must not cost the title its retained output"
    );
    resume.send(()).expect("resume the first link");
    let held = collection.hold_optional_capture_for_test().await;

    let rates = plurx_core::output_measurement::CompleteOutputRates {
        identity: [1; 32],
        wire_bytes: 256,
        duration_micros: 16_000_000,
        average_bps: 128,
        rfc_peak_bps: 128,
        segment_burst_bps: 128,
    };
    let attempt = session.control.current_producer_attempt();
    let inventory = (rates, members.clone(), uuid::Uuid::new_v4(), 4);
    // Completion is first in line for the gate, ahead of the last capture's
    // worker, so it has to link that segment itself.
    let mut finish = std::pin::pin!(collection.finish(inventory, b"#EXTM3U\n", attempt));
    tokio::select! {
        biased;
        _ = &mut finish => panic!("completion waits for the gate"),
        () = std::future::ready(()) => {}
    }
    capture(3);
    drop(held);
    let artifact = finish.await;
    let artifact = artifact.expect("the queued output is published");
    for index in 0..4 {
        assert!(artifact.directory.join(format!("seg0000{index}.m4s")).exists());
    }
    manager.stop_session(&info.session_id, "test_done").await;
}

/// Stop on a published output: refused while a session reads it, and not
/// refused merely because its own producing session is still alive.
#[tokio::test]
async fn release_is_refused_for_a_reader_but_not_for_the_producer() {
    use crate::vodserve::retained::RetainedRelease;
    let (manager, session, info, _file_id, _media, _work) = d3_copy_session("1", true).await;
    let production = session.rolling_provenance.as_ref().expect("production");
    let nonce = session
        .rolling_collection
        .as_ref()
        .expect("collection")
        .nonce_for_test();
    let reader = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(artifact) = manager.vod.acquire_rolling_output(production) {
                break artifact;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("published");
    let row = || {
        manager
            .retained_output_snapshot()
            .into_iter()
            .find(|row| row.nonce == nonce.to_string())
            .expect("the output's row")
    };
    assert!(row().attached, "a reader is attached");
    assert_eq!(
        manager.release_retained_output(nonce),
        RetainedRelease::Attached,
        "Stop is refused (409) while a session reads the output"
    );
    drop(reader);
    // The producing session and its collection are still alive here.
    assert!(session.rolling_collection.is_some());
    let retained = row();
    assert_eq!(retained.state, "retained");
    assert!(
        !retained.attached,
        "the producer's own reference is not a reader"
    );
    assert_eq!(
        manager.release_retained_output(nonce),
        RetainedRelease::Released
    );
    assert!(
        manager.vod.acquire_rolling_output(production).is_none(),
        "a released output is no longer served"
    );
    assert_eq!(row().state, "releasing");
    manager.stop_session(&info.session_id, "test_done").await;
}

#[tokio::test]
async fn an_abandoned_artifact_does_not_block_the_queue_behind_it() {
    // In front: a published artifact a reader still holds, retired by
    // integrity refusal, so the collector cannot delete it yet.
    let (manager, first, first_info, file_id, _media, _work) = d3_copy_session("1", true).await;
    let production = first.rolling_provenance.as_ref().expect("production");
    let held = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(artifact) = manager.vod.acquire_rolling_output(production) {
                break artifact;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("published");
    manager.vod.refuse_rolling_output(&held);
    // Behind it: a live session's collection, abandoned.
    manager
        .stop_session(&first_info.session_id, "test_done")
        .await;
    manager
        .store
        .put_setting(keys::HLS_READRATE, "1")
        .await
        .expect("paced");
    let second_info = manager
        .start_copy(
            file_id,
            0.0,
            None,
            CopySessionOptions {
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
                transcode_audio: false,
                preserve_dolby_vision: false,
                hdr10plus_generated: false,
            },
            "owner",
            "d3-second",
        )
        .await
        .expect("second start");
    let second = manager
        .sessions
        .lock()
        .await
        .get(&second_info.session_id)
        .cloned()
        .expect("second");
    let collection = second
        .rolling_collection
        .as_ref()
        .expect("second collection");
    let directory = collection.directory_for_test();
    d3_wait_for_links(&directory).await;
    collection.abandon("test");
    manager.vod.maintain().await;
    assert!(
        !directory.exists(),
        "the abandoned artifact behind a held one is collected"
    );
    drop(held);
    manager
        .stop_session(&second_info.session_id, "test_done")
        .await;
}

#[tokio::test]
async fn collection_refused_across_filesystems_reserves_nothing() {
    let (manager, session, info, file_id, _media, work) = d3_copy_session("1", true).await;
    let production = session.rolling_provenance.as_ref().expect("production");
    // `/proc` is never the filesystem the retained namespace is on.
    let refused = manager
        .vod
        .begin_rolling_collection(
            Arc::clone(production),
            1 << 30,
            1 << 20,
            Instant::now() + Duration::from_secs(60),
            Arc::clone(manager.scratch_ledger.headroom()),
            std::path::Path::new("/proc"),
            file_id,
            "d3",
        )
        .await;
    assert!(
        refused.is_none(),
        "a hard link across filesystems fails; reserve nothing"
    );
    let rows = manager.retained_output_snapshot();
    assert_eq!(rows.len(), 1, "only the session's own collection: {rows:?}");
    let accepted = manager
        .vod
        .begin_rolling_collection(
            Arc::clone(production),
            1 << 30,
            1 << 20,
            Instant::now() + Duration::from_secs(60),
            Arc::clone(manager.scratch_ledger.headroom()),
            work.path(),
            file_id,
            "d3",
        )
        .await;
    assert!(accepted.is_some(), "the same filesystem admits");
    drop(accepted);
    manager.stop_session(&info.session_id, "test_done").await;
}

#[tokio::test]
async fn capture_refuses_below_free_space_headroom() {
    let (manager, session, info, _file_id, _media, _work) = d3_copy_session("1", true).await;
    let collection = session.rolling_collection.as_ref().expect("collection");
    // The sample says the disk cannot hold what scratch may still write.
    manager
        .scratch_ledger
        .headroom()
        .record(0, &manager.scratch_ledger.snapshot(), 1 << 30);
    let source = std::env::temp_dir().join(format!("d3-{}.m4s", uuid::Uuid::new_v4()));
    std::fs::write(&source, [1_u8; 32]).expect("object");
    collection.capture(
        source.clone(),
        "seg08888.m4s",
        crate::rolling_output::CommittedObject {
            bytes: 32,
            digest: [0; 32],
        },
    );
    assert!(
        collection.abandoned(),
        "a capture below the reserve abandons the collection"
    );
    let _ = std::fs::remove_file(source);
    manager.stop_session(&info.session_id, "test_done").await;
}

#[tokio::test]
async fn headroom_failure_sheds_unpublished_collections() {
    let (manager, session, info, _file_id, _media, _work) = d3_copy_session("1", true).await;
    let collection = session.rolling_collection.as_ref().expect("collection");
    assert!(!collection.abandoned());
    manager.record_retained_headroom(0);
    assert!(
        collection.abandoned(),
        "the sampler sheds every unpublished collection when headroom fails"
    );
    manager.stop_session(&info.session_id, "test_done").await;
}

#[tokio::test]
async fn session_stop_mid_title_abandons_collection() {
    let (manager, session, info, _file_id, _media, _work) = d3_copy_session("1", true).await;
    let collection = Arc::clone(session.rolling_collection.as_ref().expect("collection"));
    d3_wait_for_links(&collection.directory_for_test()).await;
    drop(session);
    manager.stop_session(&info.session_id, "test_done").await;
    assert!(
        collection.abandoned(),
        "a session stopped before its title ends never publishes"
    );
    manager.vod.maintain().await;
    assert!(!collection.directory_for_test().exists());
}

#[tokio::test]
async fn activity_reports_and_stops_retained_output() {
    let (manager, session, info, _file_id, _media, _work) = d3_copy_session("1", true).await;
    let collection = session.rolling_collection.as_ref().expect("collection");
    let rows = manager.retained_output_snapshot();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, "collecting");
    assert_eq!(rows[0].title, "Heat");
    assert_eq!(
        manager.release_retained_output(collection.nonce_for_test()),
        crate::vodserve::retained::RetainedRelease::Released
    );
    assert!(collection.abandoned());
    assert_eq!(
        manager.release_retained_output(uuid::Uuid::new_v4()),
        crate::vodserve::retained::RetainedRelease::Unknown
    );
    manager.stop_session(&info.session_id, "test_done").await;
}

#[cfg(unix)]
#[tokio::test]
async fn rolling_attested_initial_spawn_does_not_reresolve_changed_executable_symlink() {
    super::require_ffmpeg();
    use plurx_core::store::SqliteStore;
    let media = crate::test_tempdir().expect("media");
    let source = media.path().join("executable-input.mp4");
    write_real_video(&source, 12);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(
        &store,
        &source.to_string_lossy(),
        plurx_core::domain::ProbeResult {
            duration_ms: Some(12_000),
            container: Some("mp4".into()),
            video_codec: Some("h264".into()),
            width: Some(160),
            height: Some(120),
            ..Default::default()
        },
    )
    .await;
    let file = store
        .get_file(file_id)
        .await
        .expect("file read")
        .expect("file");
    let executable = crate::ffmpeg::encoder_executable_path().expect("actual ffmpeg");
    let alias = media.path().join("configured-ffmpeg");
    std::os::unix::fs::symlink(&executable, &alias).expect("alias A");
    let proof = crate::rolling_provenance::RollingProduction::capture(
        &file,
        b"exact-test-graph",
        false,
        &alias.to_string_lossy(),
    )
    .await
    .expect("actual executable A captured");
    std::fs::remove_file(&alias).expect("replace alias only");
    std::os::unix::fs::symlink("/usr/bin/false", &alias).expect("alias B");
    assert_eq!(proof.executable_path(), executable.as_path());
    // Exercise the same producer wrapper used by proof-enabled initial
    // launches, not a second command constructor or the mutable alias.
    let work = crate::test_tempdir().expect("runtime cache");
    let spawned = spawn_ffmpeg_at(
        proof.executable_path(),
        &["-version".to_owned()],
        crate::process_control::ChildWork::realtime("executable provenance regression"),
        "copy",
        "executable-provenance-test",
        FfmpegProgressObserver::offline(Arc::new(Progress::new()), 0),
        work.path(),
        FfmpegDescriptors::default(),
        DiagnosticObservation::copy("executable-provenance-test"),
    )
    .expect("captured executable launch");
    let (mut child, job, diagnostics, _) = spawned.into_parts();
    let status = match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(status) => status.expect("wait"),
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            panic!("bounded version producer timed out");
        }
    };
    assert!(status.success(), "mutable alias B was not executed");
    let _ = diagnostics
        .settle(
            Duration::from_secs(2),
            crate::decoder_health::ExitDisposition::CleanEnd,
        )
        .await;
    drop(job);
}

#[tokio::test]
async fn rolling_retained_transcode_resolves_before_full_software_and_scratch_admission() {
    super::require_ffmpeg();
    // How the producer's exit was classified, if its output is not retained.
    let _ = tracing_subscriber::fmt()
        .with_test_writer()
        .with_env_filter("plurxd::transcode=info,plurxd::vodserve=info")
        .try_init();
    use plurx_core::store::SqliteStore;
    let media = crate::test_tempdir().expect("media");
    let source = media.path().join("pre-admission.mp4");
    write_real_video(&source, 12);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(
        &store,
        &source.to_string_lossy(),
        plurx_core::domain::ProbeResult {
            duration_ms: Some(12_000),
            container: Some("mp4".into()),
            video_codec: Some("h264".into()),
            width: Some(160),
            height: Some(120),
            ..Default::default()
        },
    )
    .await;
    store
        .put_setting(keys::CACHE_MAX_GB, "1")
        .await
        .expect("allowance");
    store
        .put_setting(keys::HLS_READRATE, "0")
        .await
        .expect("unpaced");
    let work = crate::test_tempdir().expect("work");
    let manager = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    // No sampler runs in a test: publish the headroom it would have.
    manager.record_retained_headroom(1 << 50);
    let first = manager
        .start(file_id, 120, 0.0, None, None, "owner", "admission-first")
        .await
        .expect("real PUT producer");
    let incumbent = manager
        .sessions
        .lock()
        .await
        .get(&first.session_id)
        .cloned()
        .expect("first");
    let production = incumbent.rolling_provenance.as_ref().expect("held source");
    let collection = incumbent.rolling_collection.as_ref().expect("collecting");
    let _artifact = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(artifact) = manager.vod.acquire_rolling_output(production) {
                break artifact;
            }
            assert!(
                !collection.abandoned(),
                "the first output was abandoned and can no longer be retained"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("complete real PUT body");
    let cpu = manager
        .admissions
        .try_admit_software(1, 100, Priority::Background)
        .expect("real background software ownership");
    store
        .put_setting(keys::HLS_SCRATCH_MAX_BYTES, "1")
        .await
        .expect("full scratch");
    assert!(
        manager.scratch_ledger.reserve(1, 1).is_err(),
        "incumbent keeps its real charge"
    );
    let next = tokio::time::timeout(
        Duration::from_secs(2),
        manager.start(file_id, 120, 0.0, None, None, "owner", "admission-next"),
    )
    .await
    .expect("no encoder wait")
    .expect("exact retained answer");
    let session = manager
        .sessions
        .lock()
        .await
        .get(&next.session_id)
        .cloned()
        .expect("next");
    assert!(session.rolling_artifact.is_some());
    assert!(session.scratch.is_none());
    assert!(session.sw_permit.lock().expect("permit lock").is_none());
    assert!(session.child.lock().await.is_none());
    drop(cpu);
    manager.stop_session(&next.session_id, "test_done").await;
    manager.stop_session(&first.session_id, "test_done").await;
}

/// M8's shipped-shape test for the rolling session: `start_copy`, the
/// production start path, leaves the session's hook slot on
/// [`NoopSessionHooks`], every awaited point is ready at its first poll,
/// and the running session passes through its points to a published
/// playlist, a served segment, an activity read and a stop whose retirement
/// finishes its cleanup. Nothing in it arms a point, so the slot is still
/// the no-op at the end.
#[tokio::test]
async fn session_shipped_shape() {
    super::require_ffmpeg();
    use plurx_core::store::SqliteStore;

    let media = crate::test_tempdir().expect("media dir");
    let src = media.path().join("clip.mp4");
    write_real_video(&src, 60);
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(
        &store,
        &src.to_string_lossy(),
        plurx_core::domain::ProbeResult {
            duration_ms: Some(60_000),
            container: Some("mp4".into()),
            video_codec: Some("h264".into()),
            width: Some(160),
            height: Some(120),
            ..Default::default()
        },
    )
    .await;
    let work = crate::test_tempdir().expect("work");
    let mgr = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    // Unpaced, so the first playlist does not wait on real time.
    store.put_setting(keys::HLS_READRATE, "0").await.expect("s");
    let info = tokio::time::timeout(
        Duration::from_secs(30),
        mgr.start_copy(
            file_id,
            0.0,
            None,
            CopySessionOptions {
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
                transcode_audio: false,
                preserve_dolby_vision: false,
                hdr10plus_generated: false,
            },
            "paul",
            "pb-shipped-shape",
        ),
    )
    .await
    .expect("the production start answers")
    .expect("copy session");
    let session = mgr
        .sessions
        .lock()
        .await
        .get(&info.session_id)
        .cloned()
        .expect("session is tracked");

    let hooks = session.hooks.get();
    let installed: &dyn std::any::Any = hooks;
    assert!(
        installed.is::<NoopSessionHooks>(),
        "the production start leaves the session on the no-op hooks"
    );
    let waker = futures_util::task::noop_waker();
    let mut context = std::task::Context::from_waker(&waker);
    for (point, mut hook) in [
        ("before_path_owner_sample", hooks.before_path_owner_sample()),
        (
            "before_playlist_publication",
            hooks.before_playlist_publication(),
        ),
        (
            "after_producer_install_authorized",
            hooks.after_producer_install_authorized(),
        ),
        (
            "after_refresh_playlist_read",
            hooks.after_refresh_playlist_read(),
        ),
        ("after_activity_snapshot", hooks.after_activity_snapshot()),
        ("after_control_applied", hooks.after_control_applied()),
        ("before_flow_completion", hooks.before_flow_completion()),
        ("after_media_committed", hooks.after_media_committed()),
        (
            "before_first_media_owner_claim",
            hooks.before_first_media_owner_claim(),
        ),
        (
            "after_retirement_cleanup_handoff",
            hooks.after_retirement_cleanup_handoff(),
        ),
        ("before_scratch_cleanup", hooks.before_scratch_cleanup()),
        ("before_retention_unlink", hooks.before_retention_unlink()),
        ("after_retention_batch", hooks.after_retention_batch()),
    ] {
        assert!(
            hook.as_mut().poll(&mut context).is_ready(),
            "the production {point} point is ready at its first poll"
        );
    }

    let playlist = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let Ok((bytes, _)) = mgr.playlist_with_owner(&info.session_id).await {
                break bytes;
            }
            assert!(
                !session.failed.load(Acquire),
                "the copy failed: {:?}",
                session.failure_reason()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the running session publishes its playlist");
    let playlist = String::from_utf8(playlist).expect("UTF-8 playlist");
    let first = playlist
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .expect("the published playlist names a segment")
        .to_owned();
    assert!(
        tokio::time::timeout(
            Duration::from_secs(10),
            mgr.segment(&info.session_id, &first)
        )
        .await
        .expect("the segment request answers")
        .expect("segment open")
        .is_some(),
        "the published segment is served"
    );
    assert_eq!(
        tokio::time::timeout(
            Duration::from_secs(10),
            mgr.delivery_details_bounded(std::slice::from_ref(&info.session_id), 1),
        )
        .await
        .expect("the activity read answers")
        .len(),
        1
    );

    assert!(
        tokio::time::timeout(
            Duration::from_secs(10),
            mgr.stop_session(&info.session_id, "shipped-shape")
        )
        .await
        .expect("the stop answers"),
        "the stop retires the session"
    );
    tokio::time::timeout(Duration::from_secs(10), async {
        while !session.retirement_cleanup_finished.load(Acquire) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("retirement passes its handoff point and finishes its cleanup");
    assert!(!mgr.sessions.lock().await.contains_key(&info.session_id));
    let installed: &dyn std::any::Any = session.hooks.get();
    assert!(
        installed.is::<NoopSessionHooks>(),
        "no production path fills the slot"
    );
}

/// The whole point of the telemetry is that it comes from a running
/// encoder, so this drives one: real input, real `-progress` stream, real
/// signals. It is the only test that can catch the plumbing being wrong —
/// a stdout that was never piped, a progress flag ffmpeg ignored, a
/// SIGSTOP sent to the wrong pid — because every one of those looks
/// perfectly healthy from the outside.
#[tokio::test]
async fn a_client_fetch_advances_publication_frontier_without_legacy_hold() {
    super::require_ffmpeg();
    use plurx_core::store::SqliteStore;

    let media = crate::test_tempdir().expect("media dir");
    let src = media.path().join("clip.mp4");
    write_real_video(&src, 180);

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(
        &store,
        &src.to_string_lossy(),
        plurx_core::domain::ProbeResult {
            duration_ms: Some(180_000),
            container: Some("mp4".into()),
            video_codec: Some("h264".into()),
            width: Some(160),
            height: Some(120),
            ..Default::default()
        },
    )
    .await;
    let seeded = store
        .get_file(file_id)
        .await
        .expect("read real fixture probe")
        .expect("real fixture file");
    assert_eq!(seeded.video_codec.as_deref(), Some("h264"));
    assert_eq!((seeded.width, seeded.height), (Some(160), Some(120)));
    let work = crate::test_tempdir().expect("work");
    let mgr = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    // The publication control needs a sustainable producer. A nominal
    // 1x input pace measures below 1x once real startup/I/O overhead is
    // included and correctly fails admission on a busy host. Use 2x so
    // that overhead cannot decide the behavior under test. The 50 s
    // initial burst supplies the first snapshot's runway; the 180 s
    // source keeps ENDLIST outside the first snapshot/fetch assertions.
    store.put_setting(keys::HLS_READRATE, "2").await.expect("s");
    store
        .put_setting(keys::HLS_BURST_SECS, "50")
        .await
        .expect("s");
    store
        .put_setting(keys::HLS_AHEAD_MAX_SECS, "1")
        .await
        .expect("s");
    store
        .put_setting(keys::HLS_AHEAD_MAX_BYTES, "0")
        .await
        .expect("s");
    store
        .put_setting(keys::HLS_SCRATCH_MAX_BYTES, "0")
        .await
        .expect("s");

    let info = mgr
        .start_copy(
            file_id,
            0.0,
            None,
            CopySessionOptions {
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
                transcode_audio: false,
                preserve_dolby_vision: false,
                hdr10plus_generated: false,
            },
            "paul",
            "pb-paul",
        )
        .await
        .expect("copy session");
    let session = mgr
        .sessions
        .lock()
        .await
        .get(&info.session_id)
        .cloned()
        .expect("session is tracked");

    // Telemetry arrives from the real progress stream, and advances. (The
    // first block can legitimately read zero — a frame at PTS 0 — so this
    // waits for movement, not merely for a number.)
    let produced = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match session.progress.out_time_ms() {
                Some(ms) if ms >= 3_000 => return ms,
                _ if session.failed.load(Acquire) => {
                    panic!(
                        "ffmpeg failed before its output timeline advanced: {:?}",
                        session.failure_reason()
                    );
                }
                _ => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    })
    .await
    .expect("ffmpeg reported an advancing output timeline");
    assert!(produced >= 3_000);
    assert!(
        session.progress.speed().is_some(),
        "the speed field parses too — it is what tells slow from stuck"
    );

    // Nothing has been fetched, so everything published is reserve. This
    // reads the index (what the playlist says exists) rather than the
    // encoder clock, so it also proves the parser sees real ffmpeg output.
    session.refresh_segments().await;

    // When the burst is not honoured (ffmpeg 8 declares it but ignores
    // it), the publish gate fills at the paced rate rather than at I/O
    // speed and the ahead window is empty after only 3 s of progress.
    // Skip the suspend-resume cycle that requires a populated reserve;
    // the progress and speed checks above still validate the encoder.
    let burst_honoured = pacing_caps().await.initial_burst;
    let ffmpeg_build = crate::ffmpeg::ffmpeg_build().await;
    if !burst_honoured {
        eprintln!(
            "INFO: {ffmpeg_build} does not honour -readrate_initial_burst: \
                 skipping ahead and suspend-resume assertions that require \
                 burst-published reserve segments"
        );
    }
    if burst_honoured {
        // Wait on the thing the rest of this branch reads: the first
        // served snapshot. Encoder progress is not publication, and a
        // playlist request issued before the snapshot exists would spend
        // the whole playlist wait budget racing it.
        tokio::time::timeout(Duration::from_secs(30), async {
            while session.publication.lock().await.served.is_none() {
                assert!(
                    !session.failed.load(Acquire),
                    "the session failed before its first snapshot: {:?}",
                    session.failure_reason()
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the burst earns the legacy viewer's first snapshot");
        assert!(
            !session
                .publication
                .lock()
                .await
                .served
                .as_ref()
                .expect("served snapshot")
                .end_list,
            "the first snapshot came from the burst, not from ENDLIST"
        );
        assert!(
            session
                .ahead()
                .await
                .is_some_and(|a| a.seconds > 0 && a.bytes > 0),
            "published media with an unmoved frontier is reserve; measured {ffmpeg_build}"
        );

        // Publish the playlist through the same owner/authorization/EOF
        // transaction as HTTP. The first-media handoff must happen here;
        // neither a scratch-file refresh nor a later segment read may
        // infer that a player has observed this generation.
        let (playlist_bytes, playlist_owner) = match mgr.playlist_with_owner(&info.session_id).await
        {
            Ok(publication) => publication,
            Err(error) => panic!("playlist publication failed: {:?}", error.error),
        };
        let playlist = std::str::from_utf8(&playlist_bytes).expect("UTF-8 playlist");
        let newest = playlist
            .lines()
            .map(str::trim)
            .rfind(|line| is_safe_segment(line) && segment_index(line).is_some())
            .expect("advertised media segment")
            .to_owned();
        let playlist_deadline = Instant::now() + Duration::from_secs(5);
        let playlist_authorization = mgr
            .authorize_response_publication(
                &info.session_id,
                &playlist_owner,
                MediaResponsePublication::attempt_media("playlist", Some("index.m3u8")),
                playlist_deadline,
            )
            .await
            .expect("playlist response admission");
        mgr.commit_authorized_media(playlist_authorization, true, playlist_deadline)
            .await
            .expect("playlist response EOF commit");
        let actor_delivery = session
            .control
            .snapshot()
            .await
            .expect("rolling actor")
            .delivery;
        assert!(actor_delivery.playlist_ready);
        assert!(session.first_media_handoff_applied.load(Acquire));
        assert!(!session.actor_prepublication_producer.load(Acquire));

        // Publication-clock pacing does not turn a freshly served window
        // into the old inferred-ahead hold. The encoder remains runnable
        // until a complete next batch is staged.
        mgr.flow_control(&session, &info.session_id).await;
        assert!(!session.suspended.load(Relaxed));
        let status = mgr.session_status(&info.session_id).await.expect("status");
        assert_eq!(status.readrate, 2.0, "HLS exposes its effective input pace");
        assert_eq!(status.production_policy, "publication_clock_legacy");
        assert_eq!(status.hold_reason, None);
        assert_eq!(status.resume_below_bytes, None);
        assert_eq!(status.suspend_count, 0);
        // Fetch the newest published segment through the real request path.
        // That advances the actor-owned download frontier without creating
        // a legacy inferred-ahead suspend/resume transition.
        let opened = match mgr
            .segment_for_publication(&info.session_id, &newest)
            .await
            .expect("segment resolution")
        {
            SegmentPublication::Ready(opened) => *opened,
            _ => panic!("advertised segment was not ready"),
        };
        let segment_owner = opened.response_owner();
        let segment_authorization_deadline = Instant::now() + Duration::from_secs(5);
        let segment_authorization = mgr
            .authorize_response_publication(
                &info.session_id,
                &segment_owner,
                MediaResponsePublication::attempt_media("media-segment", Some(&newest)),
                segment_authorization_deadline,
            )
            .await
            .expect("segment response admission");
        let SegmentFile {
            mut file,
            len,
            mut delivery,
        } = opened;
        let started = Instant::now();
        let bytes = file
            .read_all_bounded(len, Instant::now() + Duration::from_secs(5))
            .await
            .expect("read advertised segment");
        delivery.note_read(bytes.len() as u64, started.elapsed());
        assert_eq!(bytes.len() as u64, len, "read through advertised EOF");
        assert!(delivery.finish(), "segment delivery reached exact EOF");
        let segment_completion_deadline = Instant::now() + Duration::from_secs(5);
        mgr.commit_authorized_media(segment_authorization, true, segment_completion_deadline)
            .await
            .expect("segment response EOF commit");
        let fetched_index = segment_index(&newest).expect("numbered segment");
        let fetched_end_ms = session
            .segments
            .lock()
            .await
            .end_ms_of(fetched_index)
            .expect("published segment duration");
        let actor_delivery = session
            .control
            .snapshot()
            .await
            .expect("rolling actor")
            .delivery;
        assert_eq!(actor_delivery.fetched_segment, Some(fetched_index));
        assert_eq!(actor_delivery.fetched_end_ms, fetched_end_ms);
        mgr.flow_control(&session, &info.session_id).await;
        let actor_delivery = session
            .control
            .snapshot()
            .await
            .expect("rolling actor")
            .delivery;
        assert!(actor_delivery.playlist_ready);
        assert!(actor_delivery.published_segment >= Some(fetched_index));
        assert!(actor_delivery.published_end_ms >= Some(fetched_end_ms));
        assert!(!session.suspended.load(Relaxed), "session was released");
        assert_eq!(
            mgr.session_status(&info.session_id)
                .await
                .expect("status after fetch")
                .suspend_count,
            0,
        );
    }
    assert!(mgr.stop_session(&info.session_id, "test").await);
    assert_eq!(mgr.active_sessions().await, 0);
}

include!("../../vodencode_manager_tests.rs");

async fn seed_file(store: &Arc<dyn Store>) -> i64 {
    seed_file_at(store, placeholder_source()).await
}

/// The stand-in, not FFmpeg, is what the start spawned. Its marker is
/// written by the process itself, so wait for it; the bound only turns a
/// producer that never ran into a failure instead of a hang.
#[cfg(unix)]
async fn wait_for_stand_in(marker: &std::path::Path) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the start ran the hardware encoder stand-in");
}

/// Stand in for FFmpeg driving a hardware encoder this host may not have.
///
/// The hardware-admission tests start a session with `nvenc: true` to
/// hold a hardware slot, and what they assert is the slot and CPU
/// accounting, not the encode. On a runner without an NVIDIA GPU the real
/// FFmpeg cannot open `*_nvenc` and exits in about 70 ms; that exit then
/// raced the manager's registration of the start (a lost race failed the
/// start with `DecisionMismatch`) and the test's own assertions (a later
/// one handed the live slot back). The stand-in runs, as a working encoder
/// would, until the session stops it, and marks `<dir>/started` when it
/// does, so the test can tell that it — not FFmpeg — was the producer.
#[cfg(unix)]
fn hardware_encoder_stand_in(dir: &std::path::Path) -> std::path::PathBuf {
    let marker = dir.join("started");
    let bin = dir.join("hardware-ffmpeg");
    crate::write_test_executable(
        &bin,
        format!("#!/bin/sh\n: > '{}'\nexec sleep 600\n", marker.display()),
        0o700,
    );
    super::with_producer_ffmpeg_for_test(bin.to_string_lossy());
    marker
}

const PLACEHOLDER_SOURCE: &[u8] = include_bytes!("fixtures/placeholder-source.mkv");

/// Seed a real source that matches the catalog's HEVC, 3840×2160, 6,000 s
/// probe record. Its sparse timeline keeps FFmpeg alive during playback
/// assertions without requiring a 4K encode during fixture setup.
fn placeholder_source() -> &'static str {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};

    static SOURCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SOURCE.get_or_init(|| {
        let dir = std::fs::canonicalize(std::env::temp_dir())
            .expect("canonical system temporary directory");
        let digest = Sha256::digest(PLACEHOLDER_SOURCE);
        let path = dir.join(format!("plurxd-placeholder-source-{digest:x}.mkv"));
        let file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut staging =
                    tempfile::NamedTempFile::new_in(&dir).expect("stage placeholder source");
                staging
                    .write_all(PLACEHOLDER_SOURCE)
                    .expect("write placeholder source");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    // The synthetic fixture can be shared by users of this temp root.
                    staging
                        .as_file()
                        .set_permissions(std::fs::Permissions::from_mode(0o444))
                        .expect("protect placeholder source");
                }
                match staging.persist_noclobber(&path) {
                    Ok(_) => {}
                    Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(error) => panic!("publish placeholder source: {error}"),
                }
                std::fs::File::open(&path).expect("open published placeholder source")
            }
            Err(error) => panic!("open placeholder source: {error}"),
        };
        let mut bytes = Vec::with_capacity(PLACEHOLDER_SOURCE.len());
        file.take((PLACEHOLDER_SOURCE.len() + 1) as u64)
            .read_to_end(&mut bytes)
            .expect("read placeholder source");
        assert!(
            bytes == PLACEHOLDER_SOURCE,
            "placeholder source differs from the tracked fixture at {}",
            path.display()
        );
        path.to_string_lossy().into_owned()
    })
}

#[test]
fn placeholder_source_matches_provenance_and_catalog_shape() {
    use sha2::{Digest, Sha256};

    let provenance: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/placeholder-source.json"))
            .expect("placeholder source provenance");
    assert_eq!(provenance["bytes"], PLACEHOLDER_SOURCE.len());
    assert_eq!(
        provenance["sha256"],
        format!("{:x}", Sha256::digest(PLACEHOLDER_SOURCE))
    );

    let output = std::process::Command::new(crate::ffmpeg::ffprobe_bin())
        .args([
            "-v",
            "error",
            "-show_packets",
            "-show_streams",
            "-show_format",
            "-show_entries",
            "format=format_name,duration:stream=codec_name,profile,width,height,pix_fmt:packet=pts_time,duration_time,flags",
            "-of",
            "json",
            placeholder_source(),
        ])
        .output()
        .expect("probe placeholder source");
    assert!(
        output.status.success(),
        "probe placeholder source: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let probe: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("placeholder source probe");
    let streams = probe["streams"].as_array().expect("one video stream");
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0]["codec_name"], "hevc");
    assert_eq!(streams[0]["profile"], "Rext");
    assert_eq!(streams[0]["width"], 3840);
    assert_eq!(streams[0]["height"], 2160);
    assert_eq!(streams[0]["pix_fmt"], "yuv420p");
    assert_eq!(probe["format"]["format_name"], "matroska,webm");
    assert_eq!(probe["format"]["duration"], "6000.000000");
    let packets = probe["packets"].as_array().expect("video packets");
    assert_eq!(packets.len(), 120);
    for (index, packet) in packets.iter().enumerate() {
        assert_eq!(packet["pts_time"], format!("{}.000000", index * 50));
        assert_eq!(packet["duration_time"], "50.000000");
        let flags = packet["flags"].as_str().expect("video packet flags");
        assert!(flags.starts_with('K'), "packet {index} must be seekable");
    }
}

async fn seed_file_at(store: &Arc<dyn Store>, path: &str) -> i64 {
    seed_file_with_probe_at(
        store,
        path,
        plurx_core::domain::ProbeResult {
            duration_ms: Some(6_000_000),
            container: Some("mkv".into()),
            video_codec: Some("hevc".into()),
            width: Some(3840),
            height: Some(2160),
            ..Default::default()
        },
    )
    .await
}

/// A background process that ignores the yield signal cannot turn a Play
/// request into an unbounded spinner — and it cannot refuse the viewer
/// either. The cooperative window is the worker's chance to checkpoint;
/// when it passes with the permit still held, the viewer is started over
/// it: within the hardware cap (the stuck slot still counts), as a live
/// permit (so the stuck worker is `background_blocked` from then on).
/// The production window is five seconds; this focused test supplies a
/// small one to prove the same deadline without sleeping for the full one.
#[tokio::test]
async fn live_admission_starts_over_a_background_permit_that_does_not_release() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let work_dir = crate::test_tempdir().expect("work");
    let mgr = TranscodeManager::new(
        store,
        work_dir.path().to_path_buf(),
        EncoderCaps {
            nvenc: true,
            ..Default::default()
        },
        Pipeline::Cpu,
    );
    let producer = mgr
        .admissions
        .try_acquire(3, Priority::Background)
        .expect("background permit");
    let overruns_before = background_overruns("hardware");
    let wait = Duration::from_millis(25);
    let began = Instant::now();
    let admission = mgr
        .admit_live(
            Encoder::Nvenc,
            None,
            Workload {
                source_height: 1080,
                codec: "h264",
                hdr: None,
                target_height: 720,
            },
            wait,
            Priority::Live,
        )
        .await
        .expect("the viewer starts over the stuck background permit");
    let elapsed = began.elapsed();
    assert!(
        elapsed >= wait,
        "started before the worker's cooperative window"
    );
    assert!(
        elapsed < Duration::from_millis(150),
        "polling overshot the bounded window: {elapsed:?}"
    );
    assert_eq!(admission.encoder, Encoder::Nvenc);
    assert_eq!(
        mgr.admissions.in_use(),
        2,
        "the stuck background slot still counts toward the cap"
    );
    assert!(
        !mgr.admissions.live_is_waiting(),
        "the admitted request kept its waiter registered"
    );
    // Cap 3, two held: numerically a slot remains, so the refusal below
    // can only be the live permit parking background work.
    assert!(
        mgr.admissions
            .try_acquire(3, Priority::Background)
            .is_none(),
        "a live permit now parks every background start"
    );
    assert!(
        background_overruns("hardware") > overruns_before,
        "the overrun is counted on the hardware pool"
    );
    drop(producer);
    drop(admission);
    assert_eq!(mgr.admissions.in_use(), 0, "both guards returned");
}

/// The `plurx_transcode_background_overrun_total{pool}` sample from the
/// live exposition. The counter is node-wide, so tests compare before and
/// after rather than asserting an absolute value.
fn background_overruns(pool: &str) -> u64 {
    let prefix = format!("plurx_transcode_background_overrun_total{{pool=\"{pool}\"}} ");
    crate::telemetry::prometheus()
        .lines()
        .find_map(|line| line.strip_prefix(prefix.as_str()))
        .and_then(|value| value.trim().parse().ok())
        .expect("the overrun counter is exposed")
}

/// Hardware capped by the stuck background hold itself: the ordinary
/// software decision is taken over the background reservation — the
/// `Admission::Software` arm of `admit_over_background`, not the pure
/// software loop.
#[tokio::test]
async fn live_admission_over_background_falls_to_software_when_the_cap_is_held() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let work_dir = crate::test_tempdir().expect("work");
    let mgr = TranscodeManager::new(
        store,
        work_dir.path().to_path_buf(),
        EncoderCaps {
            nvenc: true,
            ..Default::default()
        },
        Pipeline::Cpu,
    );
    // The manager admits against its configured cap (the default, 2),
    // so the stuck worker has to hold every slot of it.
    let producers = (0..DEFAULT_MAX_HW_SESSIONS)
        .map(|_| {
            mgr.admissions
                .try_acquire(DEFAULT_MAX_HW_SESSIONS, Priority::Background)
                .expect("background permit")
        })
        .collect::<Vec<_>>();
    let overruns_before = background_overruns("software");
    let admission = mgr
        .admit_live(
            Encoder::Nvenc,
            None,
            Workload {
                source_height: 1080,
                codec: "h264",
                hdr: None,
                target_height: 720,
            },
            Duration::from_millis(25),
            Priority::Live,
        )
        .await
        .expect("the cap is held by the stuck worker; software carries the viewer");
    assert_eq!(admission.encoder, Encoder::Software);
    assert_eq!(
        mgr.admissions.in_use(),
        DEFAULT_MAX_HW_SESSIONS,
        "no hardware slot was taken past the cap"
    );
    assert!(mgr.admissions.software_in_use() > 0, "the take is recorded");
    assert!(background_overruns("software") > overruns_before);
    drop(producers);
    drop(admission);
    assert_eq!(mgr.admissions.software_in_use(), 0);
}

/// The take over a background hold discounts that hold and nothing else:
/// a pool other viewers have spent is refused, bounded, exactly as it is
/// with no background worker in the picture. Otherwise one stuck worker
/// would let forced permits pile up until every session ran below
/// realtime.
#[tokio::test]
async fn live_admission_over_background_is_still_bounded_by_live_usage() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let work_dir = crate::test_tempdir().expect("work");
    let mgr = TranscodeManager::new(
        store,
        work_dir.path().to_path_buf(),
        EncoderCaps {
            nvenc: true,
            ..Default::default()
        },
        Pipeline::Cpu,
    );
    let budget = mgr.software_budget().await;
    let producers = (0..DEFAULT_MAX_HW_SESSIONS)
        .map(|_| {
            mgr.admissions
                .try_acquire(DEFAULT_MAX_HW_SESSIONS, Priority::Background)
                .expect("background permit")
        })
        .collect::<Vec<_>>();
    // Live sessions already own the whole CPU budget (forced, because the
    // ordinary take would wait out the background hold in this fixture).
    let viewers = mgr.admissions.software_pool().take_forced(budget.max(1));
    let error = mgr
        .admit_live(
            Encoder::Nvenc,
            None,
            Workload {
                source_height: 1080,
                codec: "h264",
                hdr: None,
                target_height: 720,
            },
            Duration::from_millis(25),
            Priority::Live,
        )
        .await
        .err()
        .expect("a pool spent by live sessions is refused, background hold or not");
    assert!(is_retryable_capacity_error(&error), "{error}");
    assert!(error.contains("spent by live sessions"), "{error}");
    assert!(
        !mgr.admissions.live_is_waiting(),
        "the refused request released its waiter"
    );
    drop(viewers);
    drop(producers);
    assert_eq!(mgr.admissions.in_use(), 0);
    assert_eq!(mgr.admissions.software_in_use(), 0);
}

/// The software route's guard: only a live viewer starts over a
/// background CPU hold; a speculative start keeps the bounded refusal.
#[tokio::test]
async fn speculative_software_admission_is_still_refused_while_background_holds() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let work_dir = crate::test_tempdir().expect("work");
    let mgr = TranscodeManager::new(
        store,
        work_dir.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let budget = mgr.software_budget().await;
    let hog = mgr
        .admissions
        .try_admit_software(budget, budget.max(1), Priority::Background)
        .expect("background CPU permit");
    let error = mgr
        .admit_live(
            Encoder::Software,
            None,
            Workload {
                source_height: 1080,
                codec: "h264",
                hdr: None,
                target_height: 720,
            },
            Duration::from_millis(25),
            Priority::Speculative,
        )
        .await
        .err()
        .expect("a speculative start does not cross a background CPU hold");
    assert!(
        error.contains("background encoding did not yield"),
        "{error}"
    );
    drop(hog);
    assert_eq!(mgr.admissions.software_in_use(), 0);
}

/// The same stuck permit with no hardware headroom left: the live start
/// takes the ordinary software decision, forced, because the background
/// permit still reserves CPU it is not using. The overcommit is visible in
/// the pool rather than hidden.
#[tokio::test]
async fn live_admission_over_background_takes_software_forced_when_hardware_is_capped() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let work_dir = crate::test_tempdir().expect("work");
    let mgr = TranscodeManager::new(
        store,
        work_dir.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let budget = mgr.software_budget().await;
    let hog = mgr
        .admissions
        .try_admit_software(budget, budget.max(1), Priority::Background)
        .expect("background CPU permit");
    let before = mgr.admissions.software_in_use();
    let admission = mgr
        .admit_live(
            Encoder::Software,
            None,
            Workload {
                source_height: 1080,
                codec: "h264",
                hdr: None,
                target_height: 720,
            },
            Duration::from_millis(25),
            Priority::Live,
        )
        .await
        .expect("the viewer starts over the stuck CPU permit");
    assert_eq!(admission.encoder, Encoder::Software);
    assert!(
        mgr.admissions.software_in_use() > before,
        "the forced take is recorded, not hidden"
    );
    drop(hog);
    drop(admission);
    assert_eq!(mgr.admissions.software_in_use(), 0);
}

/// Nobody is waiting on a speculative start, so it keeps the bounded
/// refusal: only a live viewer earns a start over background ownership.
#[tokio::test]
async fn speculative_admission_is_still_refused_while_background_holds() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let work_dir = crate::test_tempdir().expect("work");
    let mgr = TranscodeManager::new(
        store,
        work_dir.path().to_path_buf(),
        EncoderCaps {
            nvenc: true,
            ..Default::default()
        },
        Pipeline::Cpu,
    );
    let producer = mgr
        .admissions
        .try_acquire(2, Priority::Background)
        .expect("background permit");
    let error = mgr
        .admit_live(
            Encoder::Nvenc,
            None,
            Workload {
                source_height: 1080,
                codec: "h264",
                hdr: None,
                target_height: 720,
            },
            Duration::from_millis(25),
            Priority::Speculative,
        )
        .await
        .err()
        .expect("a speculative start does not cross background ownership");
    assert!(is_retryable_capacity_error(&error), "{error}");
    assert!(
        error.contains("background encoding did not yield"),
        "{error}"
    );
    drop(producer);
    assert_eq!(mgr.admissions.in_use(), 0);
}

/// D2 item 4: with hardware full of live viewers, `Software` and
/// `Refused` are already the answer — no background encoder can yield a
/// slot to this start. Admission returns them at the first decision
/// instead of sleeping out the whole queue window and then returning the
/// same thing.
#[tokio::test]
async fn final_admission_decisions_return_without_waiting_out_the_queue() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let work_dir = crate::test_tempdir().expect("work");
    let mgr = TranscodeManager::new(
        store,
        work_dir.path().to_path_buf(),
        EncoderCaps {
            nvenc: true,
            ..Default::default()
        },
        Pipeline::Cpu,
    );
    let viewers = (0..DEFAULT_MAX_HW_SESSIONS)
        .map(|_| {
            mgr.admissions
                .try_acquire(DEFAULT_MAX_HW_SESSIONS, Priority::Live)
                .expect("live hardware permit")
        })
        .collect::<Vec<_>>();
    let window = Duration::from_secs(5);
    let started = std::time::Instant::now();
    let admission = mgr
        .admit_live(
            Encoder::Nvenc,
            None,
            Workload {
                source_height: 1080,
                codec: "h264",
                hdr: None,
                target_height: 720,
            },
            window,
            Priority::Live,
        )
        .await
        .expect("a class software carries starts there");
    assert_eq!(admission.encoder, Encoder::Software);
    assert!(
        started.elapsed() < ADMISSION_POLL,
        "a Software decision is final: {:?}",
        started.elapsed()
    );
    drop(admission);

    let started = std::time::Instant::now();
    let error = mgr
        .admit_live(
            Encoder::Nvenc,
            None,
            Workload {
                source_height: 2160,
                codec: "hevc",
                hdr: Some("pq"),
                target_height: 2160,
            },
            window,
            Priority::Live,
        )
        .await
        .err()
        .expect("software cannot carry 4K HDR");
    assert!(
        started.elapsed() < ADMISSION_POLL,
        "a Refused decision is final: {:?}",
        started.elapsed()
    );
    assert!(
        matches!(
            capacity_refusal(&error),
            Some((CapacityRefusal::Waitable { .. }, _))
        ),
        "a full hardware pool frees when a viewer leaves: {error}"
    );
    assert!(!mgr.admissions.live_is_waiting(), "the waiter was released");
    drop(viewers);
    assert_eq!(mgr.admissions.in_use(), 0);
}

/// Cancelling the HTTP request while it is waiting must withdraw the
/// yield signal. Otherwise one abandoned Play request parks every future
/// producer even though no live encoder owns capacity.
#[tokio::test]
async fn aborting_a_waiting_live_admission_releases_its_yield_signal() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let work_dir = crate::test_tempdir().expect("work");
    let mgr = Arc::new(TranscodeManager::new(
        store,
        work_dir.path().to_path_buf(),
        EncoderCaps {
            nvenc: true,
            ..Default::default()
        },
        Pipeline::Cpu,
    ));
    let producer = mgr
        .admissions
        .try_acquire(2, Priority::Background)
        .expect("background permit");
    let waiting = {
        let mgr = Arc::clone(&mgr);
        tokio::spawn(async move {
            mgr.admit_live(
                Encoder::Nvenc,
                None,
                Workload {
                    source_height: 1080,
                    codec: "h264",
                    hdr: None,
                    target_height: 720,
                },
                Duration::from_secs(10),
                Priority::Live,
            )
            .await
        })
    };

    let deadline = Instant::now() + Duration::from_secs(1);
    while !mgr.admissions.live_is_waiting() && Instant::now() < deadline {
        tokio::task::yield_now().await;
    }
    assert!(
        mgr.admissions.live_is_waiting(),
        "the request never registered its yield signal"
    );
    waiting.abort();
    let cancelled = waiting.await;
    assert!(
        matches!(cancelled, Err(error) if error.is_cancelled()),
        "the admission task was not cancelled"
    );
    assert!(
        !mgr.admissions.live_is_waiting(),
        "the cancelled request leaked its yield signal"
    );
    assert_eq!(mgr.admissions.in_use(), 1, "only the producer remains");
    assert_eq!(mgr.admissions.software_in_use(), 0);
    drop(producer);
    assert_eq!(mgr.admissions.in_use(), 0, "all permits returned");
}

/// A start owns its permit before it creates scratch or spawns ffmpeg, so
/// every error in that interval must return admission automatically. A
/// file where the work directory belongs makes the first post-admission
/// filesystem operation fail deterministically.
#[tokio::test]
async fn a_post_admission_start_failure_returns_every_permit() {
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let root = crate::test_tempdir().expect("root");
    let not_a_directory = root.path().join("not-a-directory");
    tokio::fs::write(&not_a_directory, b"occupied")
        .await
        .expect("sentinel file");
    let mgr = TranscodeManager::new(
        Arc::clone(&store),
        not_a_directory,
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    assert_eq!(
        mgr.codec_qualification_encoder_count(Encoder::Software, OutputGrade::Sdr),
        0
    );

    let error = match mgr
        .start(file_id, 720, 0.0, None, None, "paul", "pb-failed-start")
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("the invalid work root must fail after admission"),
    };
    assert!(error.contains("creating session dir"), "{error}");
    assert_eq!(mgr.active_sessions().await, 0);
    assert!(!mgr.admissions.live_is_waiting());
    assert_eq!(mgr.admissions.in_use(), 0);
    assert_eq!(
        mgr.codec_qualification_encoder_count(Encoder::Software, OutputGrade::Sdr),
        0,
        "a start that failed before manager registration was counted"
    );
    assert_eq!(mgr.codec_qualification_pipeline_count(Pipeline::Cpu), 0);
    assert_eq!(
        mgr.admissions.software_in_use(),
        0,
        "the failed start leaked its software permit"
    );
}

/// The cap has to hold against *concurrent* starts, which is the only case
/// that matters: a third 4K session admitted alongside two others does not
/// run a third as fast, it drags all three under realtime. A count read and
/// then written would let every racer through.
#[tokio::test]
async fn concurrent_starts_cannot_exceed_the_hardware_slot_cap() {
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let work = crate::test_tempdir().expect("work");
    // A box that believes it has NVENC. Keep the returned permits alive
    // instead of spawning an encoder that immediately fails on a runner
    // without a GPU; the cap concerns simultaneous ownership, not how many
    // failed producers can pass through the same slots over five seconds.
    let mgr = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_path_buf(),
        EncoderCaps {
            nvenc: true,
            ..Default::default()
        },
        Pipeline::Cpu,
    ));
    store
        .put_setting(keys::MAX_HW_SESSIONS, "2")
        .await
        .expect("cap");

    let workload = Workload {
        source_height: 2160,
        codec: "hevc",
        hdr: None,
        target_height: 1080,
    };
    let mut starts = Vec::new();
    for _ in 0..5 {
        let mgr = Arc::clone(&mgr);
        starts.push(tokio::spawn(async move {
            mgr.admit_live(
                Encoder::Nvenc,
                None,
                workload,
                Duration::ZERO,
                Priority::Live,
            )
            .await
        }));
    }
    let mut admitted = Vec::new();
    let mut refused = 0;
    for s in starts {
        match s.await.expect("join") {
            Ok(admission) => {
                assert_eq!(admission.encoder, Encoder::Nvenc);
                assert!(admission.hw_slot.is_some());
                assert!(admission.sw_permit.is_none());
                admitted.push(admission);
            }
            Err(why) => {
                assert!(why.contains("hardware transcode slots"), "{why}");
                refused += 1;
            }
        }
    }
    assert_eq!(admitted.len(), 2, "the cap is the cap");
    assert_eq!(refused, 3);
    assert_eq!(mgr.admissions.in_use(), 2, "and it is accounted for");

    drop(admitted);
    assert_eq!(mgr.admissions.in_use(), 0, "slots come back");
}

/// The other transition, and the one that had no accounting at all: a
/// retry that keeps its hardware encoder and moves the rest of the chain
/// onto the CPU.
///
/// It must not go through the demotion path. Releasing the slot here would
/// leave a live hardware encoder running against nothing, and the next
/// hardware start would be admitted onto the same video block — one slot
/// authorizing two encoders, which is the contention the cap exists to
/// prevent. What it must do instead is reserve the CPU the pipeline has
/// started spending, which before this milestone it did not do at all.
// The encoder stand-in is a /bin/sh script.
#[cfg(unix)]
#[tokio::test]
async fn a_retry_that_keeps_its_encoder_keeps_its_slot_and_pays_for_its_decode() {
    super::require_ffmpeg();
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let work = crate::test_tempdir().expect("work");
    let encoder = crate::test_tempdir().expect("encoder stand-in");
    let producer_started = hardware_encoder_stand_in(encoder.path());
    let mgr = TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_path_buf(),
        EncoderCaps {
            nvenc: true,
            ..Default::default()
        },
        Pipeline::Cpu,
    );
    store
        .put_setting(keys::MAX_HW_SESSIONS, "1")
        .await
        .expect("cap");
    assert_eq!(
        mgr.codec_qualification_encoder_count(Encoder::Nvenc, OutputGrade::Sdr),
        0
    );

    let info = mgr
        .start(file_id, 1080, 0.0, None, None, "paul", "pb-mixed")
        .await
        .expect("hardware start");
    wait_for_stand_in(&producer_started).await;
    assert_eq!(
        mgr.codec_qualification_encoder_count(Encoder::Nvenc, OutputGrade::Sdr),
        1,
        "one manager-registered rolling start must count once"
    );
    assert_eq!(mgr.codec_qualification_pipeline_count(Pipeline::Cpu), 1);
    assert_eq!(mgr.admissions.in_use(), 1, "the start holds the only slot");
    let session = mgr
        .sessions
        .lock()
        .await
        .get(&info.session_id)
        .cloned()
        .expect("session");
    let file = store.get_file(file_id).await.expect("get").expect("file");
    let work_class = Workload::of(&file, session.target_height);

    // This start already reserved CPU at admission, because its renderer
    // is the CPU chain — which is the point of the estimate. A recovery
    // that moves more of the pipeline onto the CPU therefore owes the
    // *difference*, and here there is none.
    let admitted = session.software_threads_held();
    assert_eq!(
        admitted,
        work_class.software_threads(),
        "the CPU this pipeline spends was reserved when it was admitted"
    );
    assert_eq!(mgr.admissions.software_in_use(), admitted);

    // A retry whose total equals what is already held asks for nothing.
    assert_eq!(
        work_class.software_threads().checked_sub(admitted),
        Some(0),
        "no delta is owed, so the recovery reserves nothing further"
    );

    // And when it does owe one, the second reservation is additive rather
    // than a replacement — replacing would drop the first and leave the
    // session paying for both to own one.
    let permit = mgr
        .admissions
        .software_pool()
        .try_take_delta(mgr.software_budget().await + admitted, 2)
        .expect("an idle pool grants a two-thread delta");
    session.add_cpu_decode_reservation(permit);
    assert_eq!(
        session.software_threads_held(),
        admitted + 2,
        "the delta adds to the reservation instead of replacing it"
    );
    assert_eq!(mgr.admissions.software_in_use(), admitted + 2);

    assert_eq!(
        mgr.admissions.in_use(),
        1,
        "the encoder is still running, so its slot is still held"
    );
    // With the cap at one and this session still encoding on hardware, no
    // second hardware start may be admitted.
    assert!(
        !matches!(
            mgr.admissions
                .admit(1, Workload::of(&file, session.target_height)),
            Admission::Hardware(_)
        ),
        "one slot authorized a second encoder while the first still runs"
    );
    assert!(mgr.stop_session(&info.session_id, "test").await);
}

fn execution_file_for_retry() -> plurx_core::domain::MediaFile {
    plurx_core::domain::MediaFile { audio_equivalence: Vec::new(),
        downloaded_subtitles: Vec::new(),
        id: 91,
        item_id: 3,
        path: PathBuf::from("/media/retry.mkv"),
        size: 12_345,
        mtime: 67_890,
        duration_ms: Some(7_200_000),
        container: Some("matroska".into()),
        video_codec: Some("hevc".into()),
        video_codec_tag: None,
        field_order: None,
        video_profile: Some("Main 10".into()),
        width: Some(3840),
        height: Some(2160),
        bit_depth: Some(10),
        hdr: None,
        hdr_format: None,
        max_cll: None,
        max_fall: None,
        mastering_max_luminance: None,
        luminance_source: None,
        hdr10plus_authored: None,
        bitrate: Some(20_000_000),
        audio_streams: vec![],
        subtitle_streams: vec![],
        scanned_at: 1,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: Default::default(),
    }
}

/// The HLS master advertises the frame size the session sends, never the
/// source's: a 4K title encoded at 1080 says 1920x1080 on both the rolling
/// and the encoded-VOD paths, and an unprobed source says nothing rather than
/// a guess (playback info §6 item 10).
#[test]
fn hls_master_advertises_the_output_frame_size_or_omits_it() {
    let context = HlsContext {
        codec_facts: None,
        bandwidth: None,
        file_id: 91,
        start_seconds: 0.0,
        media_origin_seconds: 0.0,
        film_zero_seconds: 0,
        codecs: "avc1.640028,mp4a.40.2".into(),
        supplemental_codecs: None,
        frame_rate: None,
    };
    let master = |file: &plurx_core::domain::MediaFile, context: &HlsContext| {
        String::from_utf8(crate::transcode::playlist_text::source_native_master(
            file,
            None,
            context,
            &Default::default(),
        ))
        .expect("UTF-8 master")
    };
    let encode = SessionKind::Transcode { height: 1080 };

    let rolling = FrozenHlsPresentation::new(execution_file_for_retry(), context.clone(), &encode);
    let text = master(&rolling.file, &rolling.context);
    assert!(text.contains(",RESOLUTION=1920x1080,"), "{text}");
    assert!(!text.contains("3840x2160"), "{text}");

    let vod = encoded_vod_presentation_file(
        execution_file_for_retry(),
        1080,
        plurx_core::transcode::OutputGrade::Sdr,
        None,
    );
    let text = master(&vod, &context);
    assert!(text.contains(",RESOLUTION=1920x1080,"), "{text}");
    assert!(!text.contains("3840x2160"), "{text}");

    let mut unprobed = execution_file_for_retry();
    unprobed.width = None;
    let rolling = FrozenHlsPresentation::new(unprobed.clone(), context.clone(), &encode);
    let text = master(&rolling.file, &rolling.context);
    assert!(!text.contains("RESOLUTION="), "{text}");
    let vod = encoded_vod_presentation_file(
        unprobed,
        1080,
        plurx_core::transcode::OutputGrade::Sdr,
        None,
    );
    let text = master(&vod, &context);
    assert!(!text.contains("RESOLUTION="), "{text}");
}

fn execution_options_for_retry() -> TranscodeOptions {
    TranscodeOptions {
        auto_quality_rate_profile: None,
        normalized_geometry: false,
        target_height: 1080,
        video_bitrate_kbps: 8_000,
        effective_rate_control: EffectiveRateControl::Vbr,
        audio_channels: 2,
        audio_bitrate_kbps: 160,
        audio_index: None,
        tone_map: ToneMap::Zscale,
        pipeline: Pipeline::Cpu,
        ..TranscodeOptions::default()
    }
}

/// The identity reaches the session, and an absent budget is not an
/// unspent one.
///
/// This is the whole of M5c3's first slice, and the distinction in the
/// second half is the one everything after it rests on. Three starts reach
/// the daemon without a server-minted epoch — a legacy process-local
/// start, a relayed worker start, and a cached serve — and the ledger
/// refuses an empty epoch. A caller that read "no epoch" as "a fresh
/// budget" would grant one automatic recovery per attempt on exactly the
/// paths that have no durable bound at all, which is the failure the
/// budget exists to prevent.
#[tokio::test]
async fn a_session_without_a_server_minted_epoch_reports_no_budget_rather_than_a_fresh_one() {
    let dir = crate::test_tempdir().expect("dir");
    let mut session = test_session(dir.path().to_path_buf());

    assert!(
        session.recovery_identity().is_none(),
        "a session with no identity at all has no budget"
    );

    session.recovery = Some(SessionRecoveryIdentity {
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        incarnation_id: "incarnation".to_owned(),
        recovery_epoch: String::new(),
    });
    assert!(
        session.recovery_identity().is_none(),
        "an empty epoch is what the legacy and relayed starts carry, and the \
             ledger refuses it — so it is no budget, not an unspent one"
    );

    // Each field the store refuses, refused here too. A `Some` returned on
    // the strength of the epoch alone is a reservation that fails at the
    // moment it is needed, and this method is the one place a caller is
    // entitled to trust.
    session.recovery = Some(SessionRecoveryIdentity {
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 0 },
        incarnation_id: "incarnation".to_owned(),
        recovery_epoch: "epoch-1".to_owned(),
    });
    assert!(
        session.recovery_identity().is_none(),
        "the store refuses a non-positive user id"
    );
    session.recovery = Some(SessionRecoveryIdentity {
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        incarnation_id: String::new(),
        recovery_epoch: "epoch-1".to_owned(),
    });
    assert!(
        session.recovery_identity().is_none(),
        "the store refuses an empty failed incarnation"
    );

    session.recovery = Some(SessionRecoveryIdentity {
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        incarnation_id: "incarnation".to_owned(),
        recovery_epoch: "epoch-1".to_owned(),
    });
    let identity = session
        .recovery_identity()
        .expect("a server-minted epoch is a budget");
    assert_eq!(
        identity
            .principal
            .local_user_id()
            .expect("local test principal"),
        7
    );
    assert_eq!(identity.incarnation_id, "incarnation");
    assert_eq!(identity.recovery_epoch, "epoch-1");
}

/// The alternate M5c installs, frozen at session start like the one beside
/// it, and different from it in exactly one way.
///
/// A decode fault says nothing about the encoder — the picture was fine
/// when it arrived, and what failed was reading the source. So the
/// alternate keeps the encode route and changes only how the source is
/// read, which is why it goes through `prepare_decode_restricted` rather
/// than `prepare`, and why `build`'s guard passes on a plan whose decode
/// backend moved: that guard compares the encode route, and the decode
/// backend is not part of it.
#[tokio::test]
async fn the_software_decode_alternate_is_a_distinct_artifact_that_keeps_its_encoder() {
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::{
        ArtifactQualification, AttemptRestrictions, DecodeBackend, DecodeReason,
    };

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let file = store.get_file(file_id).await.expect("get").expect("file");
    let (mgr, _work, _cache) = cached_manager(&store);
    // This test isolates the mixed-resource and recipe shape. The
    // production-policy pairing rule has its own real-policy regression
    // below; force both plans qualified here so this test reaches the
    // shape it is responsible for.
    mgr.test_publish_artifact_qualification(ArtifactQualification::HealthQualified);
    let work = Workload::of(&file, 1080);

    let mut opts = mgr.options_for_tone_map(
        Encoder::Software,
        &file,
        1080,
        0.0,
        None,
        None,
        None,
        tone_map_pref(),
        OutputGrade::Sdr,
    );
    opts.pipeline = Pipeline::Cpu;

    let delivered = mgr
        .resolve_movie_plan(&file, &opts, Encoder::VideoToolbox)
        .await
        .expect("delivered plan");
    let alternate = mgr
        .resolve_restricted_movie_plan(
            &file,
            &opts,
            Encoder::VideoToolbox,
            &AttemptRestrictions::requiring(DecodeBackend::Software),
        )
        .await
        .expect("software-decode alternate");

    assert_eq!(alternate.decode().backend(), DecodeBackend::Software);
    assert_eq!(
        alternate.decode().reason(),
        DecodeReason::ContinuationRestriction,
        "the plan says why it moved, so a badge cannot report it as a preference"
    );
    assert_eq!(
        alternate.encoder(),
        delivered.encoder(),
        "a decode fault is not a reason to change the encoder"
    );
    assert_ne!(
        alternate.plan_digest(),
        delivered.plan_digest(),
        "the decode backend feeds the plan digest, so the alternate is a different artifact"
    );

    assert_ne!(
        delivered.decode().backend(),
        DecodeBackend::Software,
        "the fixture has to actually be moving the backend, or this test proves nothing"
    );

    // The mixed shape: whatever else changes, the encode keeps its
    // hardware slot. Releasing it would leave a live hardware encoder with
    // nothing reserved for it, and the next hardware start admitted onto
    // the same block.
    let delivered_cost = crate::admission::TranscodeResourceEstimate::of(&delivered, &work);
    let alternate_cost = crate::admission::TranscodeResourceEstimate::of(&alternate, &work);
    assert!(
        alternate_cost.hardware_slot,
        "the encode still holds a slot"
    );
    assert!(
        alternate_cost.cpu_threads >= delivered_cost.cpu_threads,
        "forcing software decode cannot cost less CPU: \
             {delivered_cost:?} then {alternate_cost:?}"
    );
    // And on this fixture it costs exactly the same, which is worth
    // asserting rather than glossing. `TranscodeResourceEstimate::of`
    // reserves the whole pipeline's software estimate whenever *any* stage
    // runs on the CPU, and `Pipeline::Cpu` already puts the filters there
    // — so the session was already paying for these cores before the
    // decode moved. That is why the mixed transition takes a *delta* from
    // `software_threads_held()` and not a fresh whole estimate: on a
    // CPU-filtered route the delta is zero and the retry must reserve
    // nothing rather than pay twice to end up owning once.
    assert_eq!(
        alternate_cost.cpu_threads, delivered_cost.cpu_threads,
        "a CPU-filtered route already reserved the cores the decode now uses"
    );

    // And the recipe built from it is the mixed transition rather than a
    // demotion: no software thread claim, so nothing hands the hardware
    // slot back, and a total for the CPU delta to be taken from.
    let prepared = PrepublicationTranscodeRetry::prepare_decode_restricted(
        &delivered,
        &alternate,
        &opts,
        Encoder::VideoToolbox,
    )
    .expect("a legal alternate")
    .expect("an alternate exists for a hardware-decoded delivery");
    assert_eq!(
        prepared.software_threads, None,
        "a Some here would demote and release the slot the encoder is using"
    );
    assert_eq!(
        prepared.opts.pipeline,
        alternate.options().pipeline,
        "the pipeline comes from the plan, because forcing software decode \
             can rewrite the renderer and the guard compares the two"
    );
    let dir = std::env::temp_dir().join(format!("plurx-m5c2b-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let recipe = PrepublicationTranscodeRetry::build(
        &file,
        prepared,
        &alternate,
        delivered.output_contract().output_codec(),
        Pacing::unpaced(),
        &dir.to_string_lossy(),
        "presentation-m5c2b",
        mgr.admissions.software_pool(),
        mgr.software_budget().await,
        mgr.runtime_cache.clone(),
        &mgr.measured_decoders,
        false,
        "software-decode",
    )
    .expect("the alternate is a legal retry for this encode route");
    assert_eq!(
        recipe.actor_recipe.startup_kind,
        crate::playback_control::ProducerStartupKind::MixedSoftwareDecode,
    );
    assert!(
        recipe.cpu_total.is_some(),
        "the mixed transition needs a total to take its delta from"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Recovery construction follows the direct switch rather than artifact
/// qualification. Coverage can strengthen both plans without deciding
/// whether the software-decode alternate exists.
#[tokio::test]
async fn automatic_decode_recovery_does_not_require_a_qualified_pair() {
    use plurx_core::store::keys::DECODER_HEALTH_QUALIFIED_ARTIFACTS;
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::decoder_inventory::MeasuredDecoders;
    use plurx_core::transcode::{ArtifactQualification, AttemptRestrictions, DecodeBackend};

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let file = store.get_file(file_id).await.expect("get").expect("file");
    store
        .put_setting(DECODER_HEALTH_QUALIFIED_ARTIFACTS, "1")
        .await
        .expect("enable path-scoped policy");
    let measured = MeasuredDecoders::from_measured(&[
        ("hevc", DecodeBackend::Software, "hevc"),
        ("hevc", DecodeBackend::VideoToolbox, "hevc"),
    ]);
    let contract = |id: &str, backend: DecodeBackend| {
        let mut contract = decode_contract_fixture(backend);
        contract.id = id.to_owned();
        contract.input_codec = "hevc".to_owned();
        contract.decoder = "hevc".to_owned();
        contract
    };
    let build = || crate::decoder_health::MeasuredBuild {
        ffmpeg_version: "9.0.1".to_owned(),
        binary_sha256: "b".repeat(64),
        buildconf_sha256: "c".repeat(64),
    };
    let options = |mgr: &TranscodeManager| {
        let mut opts = mgr.options_for_tone_map(
            Encoder::Software,
            &file,
            1080,
            0.0,
            None,
            None,
            None,
            tone_map_pref(),
            OutputGrade::Sdr,
        );
        opts.pipeline = Pipeline::Cpu;
        opts
    };

    let (mut hardware_only, _work, _cache) = cached_manager(&store);
    hardware_only.caps.videotoolbox = true;
    let hardware_only = hardware_only
        .with_decoders(vec!["hevc".to_owned()])
        .with_measured_decoders(measured.clone())
        .with_diagnostic_policy(Arc::new(crate::decoder_health::DiagnosticPolicy::new(
            Some(build()),
            vec![contract("hardware", DecodeBackend::VideoToolbox)],
        )));
    let published = hardware_only.publish_artifact_qualification().await;
    assert!(published.requested, "the operator policy remains enabled");
    assert_eq!(
        published.effective,
        ArtifactQualification::Unqualified,
        "legacy whole-node state stays conservative for a partial pair"
    );
    let opts = options(&hardware_only);
    let delivered = hardware_only
        .resolve_movie_plan(&file, &opts, Encoder::VideoToolbox)
        .await
        .expect("covered hardware delivery");
    let uncovered_software = hardware_only
        .resolve_restricted_movie_plan(
            &file,
            &opts,
            Encoder::VideoToolbox,
            &AttemptRestrictions::requiring(DecodeBackend::Software),
        )
        .await
        .expect("uncovered software plan");
    assert!(delivered.enforces_receipt());
    assert!(!uncovered_software.enforces_receipt());
    assert!(
        PrepublicationTranscodeRetry::prepare_decode_restricted(
            &delivered,
            &uncovered_software,
            &opts,
            Encoder::VideoToolbox,
        )
        .expect("the unqualified successor remains structurally safe")
        .is_some(),
        "missing software-path qualification must not gate the enabled recovery"
    );

    let (mut paired, _paired_work, _paired_cache) = cached_manager(&store);
    paired.caps.videotoolbox = true;
    let paired = paired
        .with_decoders(vec!["hevc".to_owned()])
        .with_measured_decoders(measured)
        .with_diagnostic_policy(Arc::new(crate::decoder_health::DiagnosticPolicy::new(
            Some(build()),
            vec![
                contract("hardware", DecodeBackend::VideoToolbox),
                contract("software", DecodeBackend::Software),
            ],
        )));
    let published = paired.publish_artifact_qualification().await;
    assert_eq!(
        published.effective,
        ArtifactQualification::HealthQualified,
        "both selectable paths are now covered"
    );
    let opts = options(&paired);
    let delivered = paired
        .resolve_movie_plan(&file, &opts, Encoder::VideoToolbox)
        .await
        .expect("qualified hardware delivery");
    let software = paired
        .resolve_restricted_movie_plan(
            &file,
            &opts,
            Encoder::VideoToolbox,
            &AttemptRestrictions::requiring(DecodeBackend::Software),
        )
        .await
        .expect("qualified software plan");
    assert!(delivered.enforces_receipt() && software.enforces_receipt());
    let prepared = PrepublicationTranscodeRetry::prepare_decode_restricted(
        &delivered,
        &software,
        &opts,
        Encoder::VideoToolbox,
    )
    .expect("the covered pair is compatible")
    .expect("the covered pair has an automatic alternate");
    let dir = std::env::temp_dir().join(format!("plurx-m7b-pair-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let alternate = PrepublicationTranscodeRetry::build(
        &file,
        prepared,
        &software,
        delivered.output_contract().output_codec(),
        Pacing::unpaced(),
        &dir.to_string_lossy(),
        "presentation-m7b-pair",
        paired.admissions.software_pool(),
        paired.software_budget().await,
        paired.runtime_cache.clone(),
        &paired.measured_decoders,
        false,
        "software-decode",
    )
    .expect("qualified alternate recipe");
    let colour_safe = build_test_transcode_retry(
        &paired,
        &file,
        &opts,
        Encoder::VideoToolbox,
        EffectiveRateControl::Vbr,
        Pacing::unpaced(),
        &dir,
        "presentation-m7b-pair",
    )
    .await
    .expect("colour-safe retry");
    assert!(
        colour_safe
            .with_decode_alternate(Some(alternate))
            .decode_alternate
            .is_some(),
        "paired coverage attaches the alternate the actor may select"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The executor installs the recipe the actor named, and only that one.
///
/// Two recipes are frozen on the same structure and the actor names one of
/// them in its decision. Assuming the colour-safe one — which is what the
/// code did before it learned to resolve the name — would respawn the exact
/// command the decode fault was about, under a reason that told the client
/// a recovery was under way. Every later use in that function reads the
/// selected recipe, so getting this wrong is not one wrong field but the
/// whole attempt: the arguments, the reservation and the diagnostic
/// grammar.
#[tokio::test]
async fn the_executor_installs_the_recipe_the_actor_named() {
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::{ArtifactQualification, AttemptRestrictions, DecodeBackend};

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let file = store.get_file(file_id).await.expect("get").expect("file");
    let (mgr, _work, _cache) = cached_manager(&store);
    mgr.test_publish_artifact_qualification(ArtifactQualification::HealthQualified);

    let mut opts = mgr.options_for_tone_map(
        Encoder::Software,
        &file,
        1080,
        0.0,
        None,
        None,
        None,
        tone_map_pref(),
        OutputGrade::Sdr,
    );
    opts.pipeline = Pipeline::Cpu;

    let delivered = mgr
        .resolve_movie_plan(&file, &opts, Encoder::VideoToolbox)
        .await
        .expect("delivered plan");
    let alternate_plan = mgr
        .resolve_restricted_movie_plan(
            &file,
            &opts,
            Encoder::VideoToolbox,
            &AttemptRestrictions::requiring(DecodeBackend::Software),
        )
        .await
        .expect("alternate plan");

    let dir = std::env::temp_dir().join(format!("plurx-m5c2d-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let colour_safe = build_test_transcode_retry(
        &mgr,
        &file,
        &opts,
        Encoder::VideoToolbox,
        EffectiveRateControl::Vbr,
        Pacing::unpaced(),
        &dir,
        "presentation-m5c2d-exec",
    )
    .await
    .expect("colour-safe recipe");
    let alternate = PrepublicationTranscodeRetry::build(
        &file,
        PrepublicationTranscodeRetry::prepare_decode_restricted(
            &delivered,
            &alternate_plan,
            &opts,
            Encoder::VideoToolbox,
        )
        .expect("a legal alternate")
        .expect("an alternate exists"),
        &alternate_plan,
        delivered.output_contract().output_codec(),
        Pacing::unpaced(),
        &dir.to_string_lossy(),
        "presentation-m5c2d-exec",
        mgr.admissions.software_pool(),
        mgr.software_budget().await,
        mgr.runtime_cache.clone(),
        &mgr.measured_decoders,
        false,
        "software-decode",
    )
    .expect("alternate recipe");

    // The two really are distinguishable, which is what makes the rest of
    // this test mean anything.
    assert_ne!(colour_safe.actor_recipe, alternate.actor_recipe);
    assert_ne!(colour_safe.args, alternate.args);
    assert!(
        alternate
            .actor_recipe
            .identity
            .starts_with("software-decode:"),
        "the identity names what the recipe is for: {}",
        alternate.actor_recipe.identity
    );

    let paired = colour_safe
        .clone()
        .with_decode_alternate(Some(alternate.clone()));
    assert_eq!(
        paired
            .decode_alternate
            .as_deref()
            .map(|held| held.actor_recipe.clone()),
        Some(alternate.actor_recipe.clone()),
        "the executor holds the material the policy advertises"
    );
    // And the pair does not lose the recipe it was built from.
    assert_eq!(paired.actor_recipe, colour_safe.actor_recipe);
    let _ = std::fs::remove_dir_all(&dir);
}

/// There is no alternate when the delivery already decodes in software,
/// and saying so is the whole job.
///
/// `prepare` structurally cannot produce a retry identical to the attempt
/// that just failed — it always moves the pipeline or the encoder. This one
/// moves neither, so nothing but an explicit refusal stops it from tearing
/// down the failed child and respawning the identical command: same plan
/// digest, same arguments, same recipe fingerprint. A recovery that is a
/// no-op is worse than none, because it spends an attempt and reads in the
/// ledger as though something was tried.
#[tokio::test]
async fn there_is_no_software_decode_alternate_for_a_delivery_already_decoding_in_software() {
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::{AttemptRestrictions, DecodeBackend};

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let file = store.get_file(file_id).await.expect("get").expect("file");
    let (mgr, _work, _cache) = cached_manager(&store);

    let mut opts = mgr.options_for_tone_map(
        Encoder::Software,
        &file,
        1080,
        0.0,
        None,
        None,
        None,
        tone_map_pref(),
        OutputGrade::Sdr,
    );
    opts.pipeline = Pipeline::Cpu;

    // Resolve the delivered plan *under the restriction*, which is the
    // shape of a session whose delivery already decodes in software.
    let already_software = mgr
        .resolve_restricted_movie_plan(
            &file,
            &opts,
            Encoder::VideoToolbox,
            &AttemptRestrictions::requiring(DecodeBackend::Software),
        )
        .await
        .expect("software-decoded delivery");
    assert_eq!(already_software.decode().backend(), DecodeBackend::Software);
    assert!(
        PrepublicationTranscodeRetry::prepare_decode_restricted(
            &already_software,
            &already_software,
            &opts,
            Encoder::VideoToolbox,
        )
        .expect("a legal answer")
        .is_none(),
        "an alternate with the delivered plan's own digest is not an alternate"
    );

    // Entirely software plans likewise have no distinct decoder retry.
    let software_plan = mgr
        .resolve_movie_plan(&file, &opts, Encoder::Software)
        .await
        .expect("software plan");
    assert!(
        PrepublicationTranscodeRetry::prepare_decode_restricted(
            &software_plan,
            &software_plan,
            &opts,
            Encoder::Software,
        )
        .expect("a legal answer")
        .is_none(),
        "an entirely software delivery has no distinct decoder alternate"
    );
}

/// The last producer that had to reserve its whole per-session ceiling
/// was the transcode, because FFmpeg wrote its own HLS objects and no
/// Rust code saw a write before it landed. Now its muxer uploads every
/// object through the session's scratch endpoint, so a real transcode
/// is admitted on its startup allowance -- a fraction of the ceiling --
/// and every object its own playlist names is already in place.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scratch_charge_a_transcode_starts_small_and_writes_through_the_grant() {
    super::require_ffmpeg();
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let source = plurx_core::testfixtures::source("h264");
    let file_id = seed_file_with_probe_at(
        &store,
        source.to_str().expect("utf-8 fixture path"),
        plurx_core::domain::ProbeResult {
            duration_ms: Some(12_000),
            container: Some("mkv".into()),
            video_codec: Some("h264".into()),
            width: Some(640),
            height: Some(360),
            ..Default::default()
        },
    )
    .await;
    let work = crate::test_tempdir().expect("work");
    let mgr = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        work.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let info = mgr
        .start(file_id, 360, 0.0, None, None, "paul", "pb-scratch-upload")
        .await
        .expect("start");
    let ceiling = RollingScratchSizing::SessionCeiling.grant_bytes(mgr.ahead_limits().await);
    let session = mgr
        .sessions
        .lock()
        .await
        .get(&info.session_id)
        .cloned()
        .expect("the session is registered");
    assert!(
        session.upload.is_some(),
        "a transcode's muxer writes through the upload endpoint"
    );
    let key = session.scratch.as_ref().expect("scratch permit").key();
    let admitted = mgr.scratch_ledger.charge_of(key).expect("charged");
    assert!(
        admitted < ceiling / 4,
        "admitted {admitted} bytes against a {ceiling}-byte ceiling"
    );

    // The whole twelve-second title, so the last playlist -- the one
    // FFmpeg writes as it exits -- is part of what is checked.
    let mut named = Vec::new();
    let mut complete = false;
    for _ in 0..240 {
        if let Ok(text) = tokio::fs::read_to_string(session.directory().join("index.m3u8")).await {
            named = text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(str::to_owned)
                .collect::<Vec<_>>();
            complete = text.contains("#EXT-X-ENDLIST");
            if complete {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(complete, "FFmpeg finished the title: {named:?}");
    assert!(
        named.len() >= 5,
        "twelve seconds in two-second segments: {named:?}"
    );
    for name in &named {
        let metadata = tokio::fs::metadata(session.directory().join(name))
            .await
            .unwrap_or_else(|error| panic!("{name} is named but missing: {error}"));
        assert!(metadata.len() > 0, "{name} is empty");
    }
    let mut entries = tokio::fs::read_dir(session.directory()).await.expect("list");
    while let Some(entry) = entries.next_entry().await.expect("entry") {
        let name = entry.file_name().to_string_lossy().into_owned();
        assert!(
            !name.ends_with(".tmp"),
            "a temporary was left behind: {name}"
        );
    }
    drop(session);
    assert!(mgr.stop_session(&info.session_id, "test").await);
}

#[tokio::test]
async fn request_decode_software_encode_has_one_frozen_software_startup_successor() {
    use crate::playback_control::ProducerStartupKind;
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::{
        AttemptRestrictions, CapabilityStatus, DecodeBackend, DecodeCapabilities, DecodeCapability,
        DecodeCapabilitySnapshotIdentity, DecodeFacts, DecodePlanPolicy, DecodePolicySnapshot,
        DecodeSourceIdentity, DecodeSurfaceContract, SoftwareDecoder, SubtitleRendering,
        TranscodeMediaOptions, TranscodeRequest,
    };
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let mut file = store.get_file(file_id).await.expect("get").expect("file");
    file.video_codec = Some("hevc".into());
    file.video_profile = Some("Main".into());
    file.bit_depth = Some(8);
    let (mgr, _work, _cache) = cached_manager(&store);
    let mut opts = mgr.options_for_tone_map(
        Encoder::Software,
        &file,
        1080,
        0.0,
        None,
        None,
        None,
        tone_map_pref(),
        OutputGrade::Sdr,
    );
    opts.pipeline = Pipeline::Cpu;
    let facts = DecodeFacts::from_ffprobe_json(
        &TranscodeManager::catalog_plan_probe(&file),
        DecodeSourceIdentity::from_sha256("a".repeat(64)).expect("identity"),
    )
    .expect("facts");
    let caps = DecodeCapabilities::new(
        DecodeCapabilitySnapshotIdentity::new("f".repeat(64), "fixture".into(), None)
            .expect("snapshot"),
        vec![DecodeCapability {
            backend: DecodeBackend::V4l2Request,
            codec: "hevc".into(),
            profile: Some("main".into()),
            pixel_format: Some("yuv420p".into()),
            bit_depth: Some(8),
            dynamic_range: None,
            max_width: None,
            max_height: None,
            max_pixel_rate: None,
            surface: Some(DecodeSurfaceContract::for_plan(
                DecodeBackend::V4l2Request,
                Pipeline::Cpu,
                &facts,
                Encoder::Software,
                SubtitleRendering::None,
            )),
            status: CapabilityStatus::Operational,
        }],
        vec![SoftwareDecoder {
            codec: "hevc".into(),
            implementation: None,
        }],
    )
    .expect("caps");
    let request = TranscodeRequest::new(
        Encoder::Software,
        TranscodeMediaOptions::from_options_with_facts(&file, &opts, &facts),
    );
    let policy = DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, None);
    let delivered = transcode::resolve_transcode(
        &request,
        &facts,
        &caps,
        &policy,
        &AttemptRestrictions::none(),
    )
    .expect("hardware decode");
    let alternate = transcode::resolve_transcode(
        &request,
        &facts,
        &caps,
        &policy,
        &AttemptRestrictions::requiring(DecodeBackend::Software),
    )
    .expect("software successor");
    assert_eq!(delivered.decode().backend(), DecodeBackend::V4l2Request);
    assert!(needs_startup_transcode_retry(&delivered));
    assert!(!needs_startup_transcode_retry(&alternate));
    assert_eq!(
        transcode_startup_kind(&delivered),
        ProducerStartupKind::HardwareDecodeSoftwareEncode
    );
    assert_eq!(
        transcode_startup_kind(&delivered).startup_budget(),
        ProducerStartupKind::Software.startup_budget()
    );
    let prepared = PrepublicationTranscodeRetry::prepare_decode_restricted(
        &delivered,
        &alternate,
        &opts,
        Encoder::Software,
    )
    .expect("prepared")
    .expect("successor");
    assert_eq!(
        prepared.software_threads, None,
        "retain admitted CPU reservation"
    );
    let retry = PrepublicationTranscodeRetry::build(
        &file,
        prepared,
        &alternate,
        delivered.output_contract().output_codec(),
        Pacing::unpaced(),
        "/fixture/out",
        "presentation",
        mgr.admissions.software_pool(),
        8,
        mgr.runtime_cache.clone(),
        &mgr.measured_decoders,
        false,
        "startup-software-decode",
    )
    .expect("frozen recipe");
    assert_eq!(retry.encoder, Encoder::Software);
    assert_eq!(retry.software_threads, None);
    let work = Workload::of(&file, opts.target_height);
    let initial_cost = crate::admission::TranscodeResourceEstimate::of(&delivered, &work);
    let retry_cost = crate::admission::TranscodeResourceEstimate::of(&alternate, &work);
    assert_eq!(
        initial_cost.cpu_threads, retry_cost.cpu_threads,
        "CPU pipeline already reserved decode capacity"
    );
    assert_eq!(retry.cpu_total, Some(retry_cost.cpu_threads));
    assert!(retry
        .args
        .windows(2)
        .any(|pair| pair == ["-hwaccel", "none"]));
    assert!(!retry.args.iter().any(|arg| arg == "drm"));
    assert!(retry.decode_alternate.is_none());
    assert!(PrepublicationTranscodeRetry::prepare_decode_restricted(
        &alternate,
        &alternate,
        &opts,
        Encoder::Software
    )
    .expect("already software")
    .is_none());
    let initial_policy = crate::playback_control::InitialProducerPolicy::hardware_with_startup(
        "presentation".into(),
        PROGRESS_STALL,
        retry.actor_recipe.clone(),
        transcode_startup_kind(&delivered),
    );
    assert_eq!(initial_policy.retry_recipe, Some(retry.actor_recipe));
    assert!(initial_policy.decode_alternate.is_none());
}

/// A terminal producer failure names the exact durable route generation the
/// worker served, so the lease loop ends that generation and no other: the
/// original owner's first epoch, or the epoch a takeover claimed. A worker no
/// durable route names records nothing.
#[tokio::test]
async fn terminal_producer_failure_names_the_exact_durable_generation() {
    let store: Arc<dyn Store> = Arc::new(
        plurx_core::store::SqliteStore::open_in_memory().expect("store"),
    );
    let work = crate::test_tempdir().expect("work");
    let manager = TranscodeManager::new(
        store,
        work.path().to_owned(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let dir = crate::test_tempdir().expect("dir");

    // No retirement context, as in a cache serve or a fixture: nothing to
    // tell, and nothing recorded.
    let mut session = test_session(dir.path().to_path_buf());
    session.recovery = Some(SessionRecoveryIdentity {
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        incarnation_id: "original".to_owned(),
        recovery_epoch: "epoch-1".to_owned(),
    });
    session.record_terminal_producer_failure();
    assert!(manager.rolling_terminal_failures().is_empty());

    // A legacy start with no durable route records nothing either.
    session.retirement_context = Some(manager.rolling_retirement_context());
    session.recovery = None;
    session.record_terminal_producer_failure();
    assert!(manager.rolling_terminal_failures().is_empty());

    // The original owner serves the first epoch.
    session.recovery = Some(SessionRecoveryIdentity {
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        incarnation_id: "original".to_owned(),
        recovery_epoch: "epoch-1".to_owned(),
    });
    session.record_terminal_producer_failure();
    assert!(manager.rolling_generation_failed_terminally("original", 1));
    assert!(
        !manager.rolling_generation_failed_terminally("original", 2),
        "a later owner epoch of the same route is a different generation"
    );

    // A takeover serves the epoch it claimed, for the incarnation it continues.
    session.takeover = Some(SessionTakeoverStart {
        provisional_session_id: "provisional".to_owned(),
        incarnation_id: "adopted".to_owned(),
        origin_base_ms: 0,
        frontier_offset_ms: 0,
        media_sequence: 0,
        discontinuity_sequence: 1,
        owner_epoch: 3,
        predecessor_node_id: Some("peer".to_owned()),
    });
    session.record_terminal_producer_failure();
    assert!(manager.rolling_generation_failed_terminally("adopted", 3));
    assert!(!manager.rolling_generation_failed_terminally("adopted", 1));

    // Settling a different epoch leaves the verdict; the exact one clears it.
    manager.settle_rolling_terminal_failure("adopted", 2);
    assert!(manager.rolling_generation_failed_terminally("adopted", 3));
    manager.settle_rolling_terminal_failure("adopted", 3);
    assert!(!manager.rolling_generation_failed_terminally("adopted", 3));
    assert_eq!(
        manager.rolling_terminal_failures(),
        HashMap::from([("original".to_owned(), 1)])
    );
}

/// A producer that dies with this node's serving authority, or with the
/// process (the signal that drains it reaches FFmpeg too), is the node loss a
/// takeover exists for. Neither failure is a verdict on its route, and a
/// drain also forgets the verdicts already taken.
#[tokio::test]
async fn terminal_producer_failure_is_not_taken_without_authority_or_during_drain() {
    use plurx_core::cluster::migration::status::ReplicationMonitor;

    let fence =
        crate::serving_fence::ServingFence::new(ReplicationMonitor::sqlite().metrics_handle());
    let store: Arc<dyn Store> = Arc::new(
        plurx_core::store::SqliteStore::open_in_memory().expect("store"),
    );
    let work = crate::test_tempdir().expect("work");
    let manager = TranscodeManager::new(
        store,
        work.path().to_owned(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_serving_authority(fence.authority());
    let dir = crate::test_tempdir().expect("dir");
    let mut session = test_session(dir.path().to_path_buf());
    session.retirement_context = Some(manager.rolling_retirement_context());
    session.recovery = Some(SessionRecoveryIdentity {
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        incarnation_id: "served".to_owned(),
        recovery_epoch: String::new(),
    });

    fence.validation_set_ready(false).await;
    session.record_terminal_producer_failure();
    assert!(
        !manager.rolling_generation_failed_terminally("served", 1),
        "a failure without serving authority is not this node's verdict"
    );

    fence.validation_set_ready(true).await;
    session.record_terminal_producer_failure();
    assert!(manager.rolling_generation_failed_terminally("served", 1));
    // A still-renewable worker restarts the clock of its own verdict only.
    manager.refresh_rolling_terminal_failure("served", 2);
    manager.refresh_rolling_terminal_failure("served", 1);
    assert!(manager.rolling_generation_failed_terminally("served", 1));

    manager.begin_process_drain();
    assert!(
        !manager.rolling_generation_failed_terminally("served", 1),
        "a drain forgets the verdicts already taken"
    );
    assert!(manager.rolling_terminal_failures().is_empty());
    session.record_terminal_producer_failure();
    assert!(
        manager.rolling_terminal_failures().is_empty(),
        "and takes no new one"
    );
}

/// FFmpeg's own HLS muxer writes the retry's playlist and names no lead, so the
/// session reads it from the first segment, once, and only for its own output.
#[tokio::test]
async fn a_retry_playlist_names_the_lead_its_first_segment_shows() {
    use plurx_core::fmp4::{FragmentReader, Unit};
    let mut reader = FragmentReader::new();
    reader.push(&plurx_core::testfixtures::pipe("h264"));
    let Some(Unit::Init(init)) = reader.next_unit().expect("init") else {
        panic!("no init");
    };
    let Some(Unit::Fragment(fragment)) = reader.next_unit().expect("fragment") else {
        panic!("no fragment");
    };
    let earliest = fragment
        .tracks
        .iter()
        .map(|track| {
            let scale = init
                .tracks
                .iter()
                .find(|known| known.id == track.track_id)
                .expect("known track")
                .timescale;
            track.base_decode_time as f64 / f64::from(scale)
        })
        .fold(f64::INFINITY, f64::min);
    let expected = ((10.0 - earliest) * 1_000.0).round() as i64;
    let playlist = b"#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:2.0,\nseg00000.m4s\n";
    let session = |film_zero_seconds| {
        let dir = crate::test_tempdir().expect("session dir");
        let mut session = test_session(dir.path().to_path_buf());
        session.frozen_presentation = Some(FrozenHlsPresentation::new(
            execution_file_for_retry(),
            HlsContext {
                codec_facts: None,
                bandwidth: None,
                file_id: 91,
                start_seconds: 0.0,
                media_origin_seconds: 0.0,
                film_zero_seconds,
                codecs: "avc1.640028,mp4a.40.2".into(),
                supplemental_codecs: None,
                frame_rate: None,
            },
            &SessionKind::Copy {
                aac: false,
                preserve_dolby_vision: false,
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
            },
        ));
        (dir, session)
    };
    let (dir, retry) = session(10);
    // Not written yet: no lead, and the answer is not remembered.
    assert_eq!(retry.served_picture_lead_ms(playlist).await, 0);
    std::fs::write(dir.path().join("init.mp4"), &init.bytes).expect("init");
    std::fs::write(dir.path().join("seg00000.m4s"), &fragment.bytes).expect("segment");
    // A name that leaves the session's folder is never opened.
    let outside = b"#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:2.0,\n../seg00000.m4s\n";
    assert_eq!(retry.served_picture_lead_ms(outside).await, 0);
    // The segmenter's own line is copied from its header instead.
    let named = b"#EXTM3U\n#PLURX-PICTURE-LEAD-MS:83\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:2.0,\nseg00000.m4s\n";
    assert_eq!(retry.served_picture_lead_ms(named).await, 0);
    assert_eq!(retry.served_picture_lead_ms(playlist).await, expected);
    // And a viewer's playlist carries it.
    let ended = [&playlist[..], b"#EXT-X-ENDLIST\n"].concat();
    let ended = String::from_utf8(ended).expect("playlist").replace(
        "#EXTM3U\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:16\n#EXT-X-PLAYLIST-TYPE:EVENT\n",
    );
    std::fs::write(dir.path().join("index.m3u8"), ended).expect("writer playlist");
    retry
        .publication_cycle("retry-lead")
        .await
        .expect("publication");
    let clock = retry.publication.lock().await;
    let served = clock.served.as_ref().expect("a finished film is served");
    let tag = plurx_core::fmp4::picture_lead_line(u32::try_from(expected).expect("lead"));
    assert_eq!(String::from_utf8_lossy(&served.raw).matches(&tag).count(), 1);
    drop(clock);
    // Remembered after the window has moved past the first segment.
    std::fs::remove_file(dir.path().join("seg00000.m4s")).expect("prune");
    assert_eq!(retry.served_picture_lead_ms(playlist).await, expected);
    // Any other output's clock starts at its own zero.
    let (_dir, other) = session(0);
    assert_eq!(other.served_picture_lead_ms(playlist).await, 0);
}

/// A rolling copy or encode of a film scanned at 8 Mb/s, from a client that has
/// not declared film telemetry, as the Apple and Android apps start one.
async fn undeclared_rolling_start(
    encode: bool,
    burst_secs: Option<&str>,
    source: &std::path::Path,
) -> (Arc<TranscodeManager>, String, Arc<Session>, tempfile::TempDir) {
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let probe = plurx_core::domain::ProbeResult {
        duration_ms: Some(60_000),
        bitrate: Some(8_000_000),
        container: Some("mp4".into()),
        video_codec: Some("h264".into()),
        width: Some(160),
        height: Some(120),
        ..Default::default()
    };
    let path = source.to_string_lossy();
    let file_id = seed_file_with_probe_at(&store, &path, probe.clone()).await;
    // The producer's source input holds the file the scanner recorded.
    let recorded = store.get_file(file_id).await.expect("file").expect("file");
    let metadata = std::fs::metadata(source).expect("film facts");
    let mtime = crate::fragment_index_cluster::source_stamp(&metadata).mtime;
    let file_id = store
        .upsert_file(recorded.item_id, &path, metadata.len() as i64, mtime, &probe)
        .await
        .expect("film identity");
    if let Some(burst_secs) = burst_secs {
        store
            .put_setting(keys::HLS_BURST_SECS, burst_secs)
            .await
            .expect("burst setting");
    }
    let work = crate::test_tempdir().expect("work");
    let manager = Arc::new(
        TranscodeManager::new(
            store,
            work.path().to_path_buf(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        )
        .with_source_identity("node".into(), uuid::Uuid::new_v4()),
    );
    let info = if encode {
        manager
            .start(file_id, 120, 0.0, None, None, "viewer", "undeclared")
            .await
    } else {
        manager
        .start_copy(
            file_id,
            0.0,
            None,
            CopySessionOptions {
                transcode_audio: false,
                preserve_dolby_vision: false,
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
                hdr10plus_generated: false,
            },
            "viewer",
            "undeclared",
        )
        .await
    }
    .expect("rolling session starts");
    let session = Arc::clone(
        manager
            .sessions
            .lock()
            .await
            .get(&info.session_id)
            .expect("live session"),
    );
    (manager, info.session_id, session, work)
}

/// A native player waits for 48 s of film before its first playlist. An app
/// that sends no film telemetry reads as a transfer client until then, so
/// without the startup burst its source was held to three times the film's
/// bitrate per epoch and that wait took over ten seconds from any disk.
#[tokio::test]
async fn an_undeclared_rolling_start_reads_its_opening_at_source_speed() {
    super::require_ffmpeg();
    let media = crate::test_tempdir().expect("media");
    let source = media.path().join("film.mp4");
    write_real_video(&source, 4);
    // Seconds of film each configuration may read before epoch pacing.
    for (encode, setting, seconds) in [
        (false, None, 90),
        (false, Some("30"), 30),
        (false, Some("0"), 0),
        (true, None, 90),
        (true, Some("30"), 30),
    ] {
        let (manager, session_id, session, _work) = undeclared_rolling_start(encode, setting, &source).await;
        let observer = session
            .source_request
            .clone()
            .expect("rolling source owner")
            .register("startup-burst".to_owned())
            .await
            .expect("registered source")
            .observer();
        assert!(!observer.rolling_policy(), "no telemetry was declared");
        assert_eq!(
            observer.startup_burst_bytes(),
            seconds * 1_000_000 + 16 * 1024 * 1024,
            "encode={encode} HLS_BURST_SECS={setting:?}"
        );
        manager.stop_session(&session_id, "test_done").await;
    }
}
