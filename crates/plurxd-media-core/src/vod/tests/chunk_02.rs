/// Liveness is the engine's half, and it answers before the slot is
/// touched: a session that has ended takes no successor, and one that is
/// gone from the registry has no gate at all.
#[tokio::test]
async fn an_ended_vod_session_takes_no_successor() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let session_id = uuid::Uuid::new_v4().to_string();
    let rendition = synthetic_rendition(base.path()).await;
    insert_control_session(&serve, &session_id, Arc::clone(&rendition), Instant::now()).await;
    let gate = serve.preparation_gate(&session_id).await.expect("gate");

    serve
        .shared
        .sessions
        .lock()
        .await
        .get_mut(&session_id)
        .expect("session")
        .tombstone = Some(Terminal::Deleted);
    assert!(
        !gate
            .stage_preparation(
                uuid::Uuid::new_v4().to_string(),
                uuid::Uuid::new_v4().to_string(),
                i64::MAX,
                None,
            )
            .await,
        "a tombstoned session takes no successor",
    );
    assert!(
        serve.preparation_gate(&session_id).await.is_none(),
        "and hands out no further gate",
    );

    serve.shared.sessions.lock().await.remove(&session_id);
    assert!(
        !gate
            .stage_preparation(
                uuid::Uuid::new_v4().to_string(),
                uuid::Uuid::new_v4().to_string(),
                i64::MAX,
                None,
            )
            .await,
        "nor does a gate outliving its session",
    );
    assert!(serve.preparation_gate(&session_id).await.is_none());
}

#[tokio::test]
async fn terminal_cleanup_compacts_the_registry_before_publishing_completion() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let session_id = uuid::Uuid::new_v4().to_string();
    let rendition = synthetic_rendition(base.path()).await;
    let weak = Arc::downgrade(&rendition);
    insert_control_session(&serve, &session_id, Arc::clone(&rendition), Instant::now()).await;
    drop(rendition);

    assert!(serve.end(&session_id, Terminal::Deleted).await);
    let sessions = serve.shared.sessions.lock().await;
    let terminal = sessions.get(&session_id).expect("compact terminal owner");
    assert!(terminal
        .terminal_cleanup
        .as_ref()
        .is_some_and(|cleanup| cleanup.is_finished()));
    assert!(
        terminal.rendition.is_none(),
        "cleanup completion is not visible before the strong graph is released"
    );
    drop(sessions);
    assert!(
        weak.upgrade().is_none(),
        "the compact 410 owner retains no rendition/media/process graph"
    );
    assert!(matches!(
        serve
            .playlist(&session_id)
            .await
            .expect("compact terminal remains addressable")
            .result,
        Err(VodError::Gone(Terminal::Deleted))
    ));
}

#[tokio::test]
async fn one_rendition_build_gate_does_not_block_other_keys_or_purge_maintenance() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let rendition = synthetic_rendition(base.path()).await;
    let key = rendition.key.clone();
    *rendition.dormant_since.lock().expect("dormant lock") = Some(Instant::now());
    serve
        .shared
        .renditions
        .lock()
        .await
        .insert(key.clone(), Arc::clone(&rendition));

    let gate = serve
        .shared
        .rendition_build_gate(&key)
        .expect("running rendition gate directory");
    let (held_tx, held_rx) = tokio::sync::oneshot::channel();
    let paused_build = tokio::spawn(async move {
        let _guard = gate.lock_owned().await;
        let _ = held_tx.send(());
        std::future::pending::<()>().await;
    });
    held_rx.await.expect("key A gate held");

    let other = serve
        .shared
        .rendition_build_gate("unrelated-key")
        .expect("running rendition gate directory");
    let other_guard = tokio::time::timeout(Duration::from_millis(250), other.lock_owned())
        .await
        .expect("key B must not queue behind key A");
    drop(other_guard);
    let registry = tokio::time::timeout(Duration::from_millis(250), serve.shared.renditions.lock())
        .await
        .expect("a paused key build must not own the node-wide registry");
    drop(registry);
    tokio::time::timeout(
        Duration::from_millis(250),
        serve.shared.purge_if_dormant(&key, Duration::ZERO),
    )
    .await
    .expect("maintenance must skip an in-flight key rather than wait");
    assert!(serve.shared.renditions.lock().await.contains_key(&key));

    paused_build.abort();
    assert!(paused_build
        .await
        .expect_err("paused build is cancelled")
        .is_cancelled());
    let released = serve
        .shared
        .rendition_build_gate(&key)
        .expect("running rendition gate directory");
    let released_guard = tokio::time::timeout(Duration::from_millis(250), released.lock_owned())
        .await
        .expect("cancellation releases exactly key A");
    drop(released_guard);
}

/// The installed-rendition point sits before the attach's admission
/// check: a fully adopted rendition held there is installed and accounted
/// but not yet admitted, and is admitted once the attach goes on.
#[tokio::test]
async fn rendition_install_point_precedes_admission() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let source_path = base.path().join("source.mkv");
    tokio::fs::write(&source_path, b"x")
        .await
        .expect("write source fence fixture");
    let index = synthetic_index(240);
    let duration_ms = index_video_ms(&index);
    let identity = SourceIdentity::new(1, 1, "fingerprint");
    let recipe = Recipe {
        audio_excluded: false,
        dv_refit_gain: None,
        source_telemetry: false,
        retained_logical: None,
        measured_candidate: None,
        file: media_file_at(source_path, duration_ms),
        audio_index: None,
        aac: true,
        audio_delivery: None,
        video: CopyVideoOptions::new(false, false),
        source_object_version: None,
        cluster_cache_key: None,
        copy_index_init_contract: None,
        split_video_index_artifact: None,
        encoding: None,
    };
    let key = rendition_key(&recipe, &identity);
    let plan = plurx_core::segplan::plan_copy(
        &index,
        &shipped_policy(index.timescale),
        &track_durations(&index, &recipe, duration_ms),
    );
    // Plant every member, so the real adoption path finds no gap and the
    // attach asks for admission.
    let dir = RenditionDir::new(base.path().join(&key));
    dir.create().await.expect("create adopted rendition");
    let members = u32::try_from(plan.len()).expect("plan length");
    let mut planted = Manifest::new(plan);
    for member in 0..members {
        dir.materialize(&mut planted, member, b"adopted-segment", now_ms())
            .await
            .expect("plant adopted segment");
    }
    dir.write_init(b"fixture-init")
        .await
        .expect("plant adopted init");
    store_identity(
        &dir.path().join(IDENTITY_NAME),
        &InitIdentity {
            muxer_init: "fixture-muxer".to_owned(),
            served_init: "fixture-served".to_owned(),
            promotion: plurx_core::fmp4::PromotionInputs::default(),
        },
    )
    .await
    .expect("plant adopted identity");

    let install_pause = serve
        .shared
        .test_hooks()
        .rendition_installed
        .arm("vod rendition installed");
    let attach = {
        let shared = Arc::clone(&serve.shared);
        let key = key.clone();
        let settings = settings();
        tokio::spawn(async move {
            shared
                .attach_rendition(&key, &identity, Some(index), recipe, duration_ms, &settings)
                .await
        })
    };
    let held = install_pause.reached().await;
    let installed = serve
        .shared
        .renditions
        .lock()
        .await
        .get(&key)
        .map(Arc::clone)
        .expect("the attach installed the rendition");
    assert_eq!(installed.manifest.lock().await.next_gap(0), None);
    assert!(
        !installed.manifest.lock().await.is_admitted(),
        "the installed-rendition point comes before the admission check"
    );
    held.release();
    let attached = tokio::time::timeout(Duration::from_secs(5), attach)
        .await
        .expect("the attach completes")
        .expect("attach task")
        .expect("attach")
        .expect("non-empty rendition");
    assert!(
        attached.rendition.manifest.lock().await.is_admitted(),
        "the attach admits a fully adopted rendition after the point"
    );
}

#[tokio::test]
async fn cancelled_real_attach_is_accounted_reusable_and_purgeable() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let source_path = base.path().join("source.mkv");
    tokio::fs::write(&source_path, b"x")
        .await
        .expect("write source fence fixture");

    let index = synthetic_index(240);
    let duration_ms = index_video_ms(&index);
    let identity = SourceIdentity::new(1, 1, "fingerprint");
    let recipe = Recipe {
        audio_excluded: false,
        dv_refit_gain: None,
        source_telemetry: false,
        retained_logical: None,
        measured_candidate: None,
        file: media_file_at(source_path, duration_ms),
        audio_index: None,
        aac: true,
        audio_delivery: None,
        video: CopyVideoOptions::new(false, false),
        source_object_version: None,
        cluster_cache_key: None,
        copy_index_init_contract: None,
        split_video_index_artifact: None,
        encoding: None,
    };
    let key = rendition_key(&recipe, &identity);
    let plan = plurx_core::segplan::plan_copy(
        &index,
        &shipped_policy(index.timescale),
        &track_durations(&index, &recipe, duration_ms),
    );

    // Plant one verifiable member so the real adoption path publishes a
    // non-zero working-set claim before the cancellation point.
    let dir = RenditionDir::new(base.path().join(&key));
    dir.create().await.expect("create adopted rendition");
    let mut planted = Manifest::new(plan);
    dir.materialize(&mut planted, 0, b"adopted-segment", now_ms())
        .await
        .expect("plant adopted segment");
    let adopted_bytes = planted.materialized_bytes();
    dir.write_init(b"fixture-init")
        .await
        .expect("plant adopted init");
    store_identity(
        &dir.path().join(IDENTITY_NAME),
        &InitIdentity {
            muxer_init: "fixture-muxer".to_owned(),
            served_init: "fixture-served".to_owned(),
            promotion: plurx_core::fmp4::PromotionInputs::default(),
        },
    )
    .await
    .expect("plant adopted identity");

    let install_pause = serve
        .shared
        .test_hooks()
        .rendition_installed
        .arm("vod rendition installed");
    let pending = {
        let shared = Arc::clone(&serve.shared);
        let key = key.clone();
        let identity = identity.clone();
        let index = index.clone();
        let recipe = recipe.clone();
        let settings = settings();
        tokio::spawn(async move {
            shared
                .attach_rendition(&key, &identity, Some(index), recipe, duration_ms, &settings)
                .await
        })
    };
    let install_held = install_pause.reached().await;

    let installed = serve
        .shared
        .renditions
        .lock()
        .await
        .get(&key)
        .map(Arc::clone)
        .expect("real attach installed the rendition");
    assert_eq!(serve.shared.working_set.load(Relaxed), adopted_bytes);
    serve.shared.purge_if_dormant(&key, Duration::ZERO).await;
    assert!(
        serve.shared.renditions.lock().await.contains_key(&key),
        "purge must skip the exact key while attach still owns its gate"
    );

    pending.abort();
    assert!(
        matches!(
            pending.await,
            Err(error) if error.is_cancelled()
        ),
        "attach is cancelled after publication"
    );
    install_held.release();

    let reused = serve
        .shared
        .attach_rendition(
            &key,
            &identity,
            Some(index),
            recipe,
            duration_ms,
            &settings(),
        )
        .await
        .expect("same-key retry")
        .expect("non-empty rendition");
    assert!(Arc::ptr_eq(&installed, &reused.rendition));
    assert_eq!(
        serve.shared.working_set.load(Relaxed),
        adopted_bytes,
        "same-key reuse must not double-count adopted bytes"
    );
    drop(reused);

    tokio::time::sleep(Duration::from_millis(1)).await;
    serve.shared.purge_if_dormant(&key, Duration::ZERO).await;
    assert!(!serve.shared.renditions.lock().await.contains_key(&key));
    assert_eq!(
        serve.shared.working_set.load(Relaxed),
        0,
        "purge releases the exact installed rendition's byte claim"
    );
}

/// The dormant-purge point sits in the settlement owner before it
/// terminates the producer: a purged rendition held there still has its
/// running child, and the child is reaped once the owner goes on.
#[cfg(unix)]
#[tokio::test]
async fn dormant_purge_point_precedes_producer_termination() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let rendition = synthetic_rendition(base.path()).await;
    let child = tokio::process::Command::new("sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .expect("fake dormant producer");
    rendition.slot.attach_owned(child, 0, None).await;
    *rendition.dormant_since.lock().expect("dormant lock") =
        Some(Instant::now() - Duration::from_secs(1));
    let key = rendition.key.clone();
    serve
        .shared
        .renditions
        .lock()
        .await
        .insert(key.clone(), Arc::clone(&rendition));

    let pause = serve
        .shared
        .test_hooks()
        .dormant_purge
        .arm("vod dormant purge removed");
    let purge = tokio::spawn({
        let shared = Arc::clone(&serve.shared);
        let key = key.clone();
        async move { shared.purge_if_dormant(&key, Duration::ZERO).await }
    });
    let held = pause.reached().await;
    assert!(!serve.shared.renditions.lock().await.contains_key(&key));
    assert!(
        matches!(rendition.slot.belief().await, Producer::Running { .. }),
        "the settlement owner has not terminated the producer at the point"
    );
    held.release();
    tokio::time::timeout(Duration::from_secs(5), purge)
        .await
        .expect("the purge settles")
        .expect("purge task");
    assert!(
        matches!(rendition.slot.belief().await, Producer::Absent { .. }),
        "the settlement owner terminates the producer after the point"
    );
}

/// A producer that cannot retire must not hold shutdown past its deadline,
/// and its settlement keeps running after shutdown has given up on it.
#[cfg(unix)]
#[tokio::test]
async fn the_shutdown_purge_keeps_its_deadline_while_a_producer_cannot_retire() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let rendition = synthetic_rendition(base.path()).await;
    let child = tokio::process::Command::new("sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .expect("fake dormant producer");
    rendition.slot.attach_owned(child, 0, None).await;
    *rendition.dormant_since.lock().expect("dormant lock") =
        Some(Instant::now() - Duration::from_secs(1));
    serve
        .shared
        .renditions
        .lock()
        .await
        .insert(rendition.key.clone(), Arc::clone(&rendition));

    let pause = serve
        .shared
        .test_hooks()
        .dormant_purge
        .arm("vod shutdown purge removed");
    let purge = tokio::spawn({
        let shared = Arc::clone(&serve.shared);
        async move {
            shared
                .purge_ordinary_renditions(Instant::now() + Duration::from_secs(1))
                .await
        }
    });
    let held = pause.reached().await;
    let stopped = tokio::time::timeout(Duration::from_secs(10), purge)
        .await
        .expect("the purge ends at its own deadline")
        .expect("purge task");
    assert_eq!(
        stopped,
        Err("ordinary rendition shutdown deadline elapsed".to_owned())
    );
    assert!(
        matches!(rendition.slot.belief().await, Producer::Running { .. }),
        "the producer was still waiting to retire at the deadline"
    );
    held.release();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !matches!(rendition.slot.belief().await, Producer::Absent { .. }) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the settlement the deadline left behind still ends the producer");
}

#[tokio::test]
async fn cancelled_dormant_purge_keeps_key_and_accounting_owned_until_settlement() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let rendition = synthetic_rendition(base.path()).await;
    {
        let mut manifest = rendition.manifest.lock().await;
        rendition
            .dir
            .materialize(&mut manifest, 0, b"owned-dormant-bytes", now_ms())
            .await
            .expect("materialize dormant member");
    }
    let claimed = rendition.manifest.lock().await.materialized_bytes();
    serve.shared.working_set.fetch_add(claimed, Relaxed);
    tokio::fs::write(rendition.identity_path(), b"identity")
        .await
        .expect("write dormant identity");
    *rendition.dormant_since.lock().expect("dormant lock") =
        Some(Instant::now() - Duration::from_secs(1));
    let key = rendition.key.clone();
    serve
        .shared
        .renditions
        .lock()
        .await
        .insert(key.clone(), Arc::clone(&rendition));

    let pause = serve
        .shared
        .test_hooks()
        .dormant_purge
        .arm("vod dormant purge removed");
    let caller = tokio::spawn({
        let shared = Arc::clone(&serve.shared);
        let key = key.clone();
        async move { shared.purge_if_dormant(&key, Duration::ZERO).await }
    });
    let held = pause.reached().await;
    assert!(!serve.shared.renditions.lock().await.contains_key(&key));
    assert_eq!(
        serve.shared.working_set.load(Relaxed),
        claimed,
        "accounting remains owned while detached cleanup is paused"
    );
    caller.abort();
    assert!(caller
        .await
        .expect_err("maintenance caller cancelled")
        .is_cancelled());

    let retry_gate = serve
        .shared
        .rendition_build_gate(&key)
        .expect("running rendition gate directory");
    assert!(
        tokio::time::timeout(Duration::from_millis(25), retry_gate.lock_owned())
            .await
            .is_err(),
        "same-key rebuild cannot overlap removed rendition settlement"
    );
    held.release();
    wait_until(
        "detached dormant settlement",
        Duration::from_secs(2),
        || {
            let serve = Arc::clone(&serve);
            let identity = rendition.identity_path();
            async move {
                serve.shared.working_set.load(Relaxed) == 0
                    && tokio::fs::metadata(identity).await.is_err()
            }
        },
    )
    .await;
    let retry_gate = serve
        .shared
        .rendition_build_gate(&key)
        .expect("running rendition gate directory");
    let retry = tokio::time::timeout(Duration::from_secs(2), retry_gate.lock_owned())
        .await
        .expect("same-key rebuild authority releases after exact settlement");
    drop(retry);
}

#[cfg(unix)]
#[tokio::test]
async fn cancelled_head_regeneration_owner_kills_and_confirms_child_reap() {
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let regeneration = tokio::spawn(async move {
        let child = tokio::process::Command::new("sleep")
            .arg("60")
            .kill_on_drop(true)
            .spawn()
            .expect("deterministic head-regeneration child");
        let pid = child.id().expect("child pid");
        let owner = HeadChildOwner::new(child);
        let _ = started_tx.send(pid);
        std::future::pending::<()>().await;
        drop(owner);
    });
    let pid = started_rx.await.expect("child started");
    regeneration.abort();
    assert!(regeneration
        .await
        .expect_err("head regeneration is cancelled")
        .is_cancelled());

    wait_until(
        "cancelled head child confirmed reaped",
        Duration::from_secs(2),
        || async {
            let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
            result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        },
    )
    .await;
}

#[tokio::test]
async fn head_regeneration_admission_and_pre_init_buffer_are_hard_bounded() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let slots = Arc::clone(&serve.shared.head_regeneration_slots);
    let all = Arc::clone(&slots)
        .acquire_many_owned(HEAD_REGENERATION_CAPACITY as u32)
        .await
        .expect("reserve every head slot");
    assert!(
        Arc::clone(&slots).try_acquire_owned().is_err(),
        "head-regeneration exhaustion is an immediate typed refusal point"
    );
    drop(all);
    let key_a = Arc::clone(&slots)
        .try_acquire_owned()
        .expect("key A head slot");
    let key_b = Arc::clone(&slots)
        .try_acquire_owned()
        .expect("key B is not serialized behind key A");
    drop((key_a, key_b));

    use tokio::io::AsyncWriteExt as _;
    let (mut writer, mut reader) = tokio::io::duplex(1024);
    let write = tokio::spawn(async move {
        let mut oversized = vec![0_u8; 4096];
        oversized[..4].copy_from_slice(&8192_u32.to_be_bytes());
        oversized[4..8].copy_from_slice(b"free");
        writer
            .write_all(&oversized)
            .await
            .expect("write malformed oversized head");
    });
    let error = read_muxer_init_bounded(&mut reader, 4096)
        .await
        .expect_err("an init absent at the exact byte ceiling is refused");
    assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
    write.await.expect("bounded head writer");
}

#[tokio::test]
async fn generation_init_replay_stops_at_the_muxer_head_limit() {
    // Valid complete free boxes can keep arriving without an init. Bounding
    // only the fMP4 parser's input buffer does not limit the replay prefix.
    const BOX_BYTES: usize = 256 * 1024;
    let mut box_bytes = vec![0; BOX_BYTES];
    box_bytes[..4].copy_from_slice(&(BOX_BYTES as u32).to_be_bytes());
    box_bytes[4..8].copy_from_slice(b"free");
    let input = box_bytes.repeat(HEAD_REGENERATION_MAX_BYTES / BOX_BYTES + 1);
    let mut input = std::io::Cursor::new(input);

    let error = read_muxer_init(&mut input)
        .await
        .expect_err("a generation without init must stop at the replay ceiling");

    assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
    assert_eq!(input.position(), HEAD_REGENERATION_MAX_BYTES as u64);
}

/// The race test's hooks: the reaper holds the pause before its wait.
struct HeadReapPause(Arc<crate::seam_hooks::AsyncPause>);

impl crate::vodserve::session::HeadChildOwnerHooks for HeadReapPause {
    fn before_reap(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(async move {
            self.0.hold().await;
        })
    }
}

/// The race test's owner through the production constructor: the no-op
/// hook is ready at once, so terminating reaps the child promptly.
#[cfg(unix)]
#[tokio::test]
async fn head_child_owner_shipped_shape() {
    let child = tokio::process::Command::new("sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .expect("deterministic head child");
    let pid = child.id().expect("head child pid");
    let mut owner = HeadChildOwner::new(child);
    tokio::time::timeout(Duration::from_secs(5), owner.terminate_and_reap())
        .await
        .expect("the production reaper waits for the exit without pausing");
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn cancelled_build_waiter_cannot_release_same_key_before_confirmed_head_reap() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let key = "cancelled-head-key";
    let gate = serve
        .shared
        .rendition_build_gate(key)
        .expect("running rendition gate directory");
    let reap_pause = crate::seam_hooks::AsyncPause::new("head child before reap");
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let result = spawn_cancellation_independent({
        let reap_pause = Arc::clone(&reap_pause);
        async move {
            let _build_guard = gate.lock_owned().await;
            let child = tokio::process::Command::new("sleep")
                .arg("60")
                .kill_on_drop(true)
                .spawn()
                .expect("deterministic head child");
            let pid = child.id().expect("head child pid");
            let mut owner =
                HeadChildOwner::with_hooks(child, None, Arc::new(HeadReapPause(reap_pause)));
            let _ = started_tx.send(pid);
            owner.terminate_and_reap().await;
        }
    });
    let pid = started_rx.await.expect("head child started");
    drop(result); // the request waiting for the build result is cancelled
    let held = reap_pause.reached().await;

    let retry_gate = serve
        .shared
        .rendition_build_gate(key)
        .expect("running rendition gate directory");
    assert!(
        tokio::time::timeout(Duration::from_millis(25), retry_gate.lock_owned())
            .await
            .is_err(),
        "same-key retry cannot acquire spawn authority while reap is paused"
    );
    held.release();
    let retry_gate = serve
        .shared
        .rendition_build_gate(key)
        .expect("running rendition gate directory");
    let retry = tokio::time::timeout(Duration::from_secs(2), retry_gate.lock_owned())
        .await
        .expect("same-key authority releases after confirmed reap");
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
    drop(retry);
}

#[cfg(unix)]
#[tokio::test]
async fn production_head_deadline_reaps_child_and_releases_build_gate() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let key = "head-timeout";
    let gate = serve
        .shared
        .rendition_build_gate(key)
        .expect("running rendition gate directory");
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let timed = tokio::spawn(async move {
        let _build_guard = gate.lock_owned().await;
        let mut child = tokio::process::Command::new("sleep")
            .arg("60")
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("deterministic head-regeneration child");
        let stdout = child.stdout.take().expect("child stdout");
        let pid = child.id().expect("child pid");
        let _ = started_tx.send(pid);
        read_regenerated_head_before(child, stdout, Duration::from_millis(25), 1024).await
    });
    let pid = started_rx
        .await
        .expect("head child started under build gate");
    let error = tokio::time::timeout(Duration::from_secs(2), timed)
        .await
        .expect("production head deadline must settle")
        .expect("head deadline task")
        .expect_err("a silent child cannot produce an init");
    assert!(
        error.to_string().contains("exceeded its 0.0s deadline"),
        "{error}"
    );
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH),
        "deadline return requires confirmed child reap"
    );

    let released = serve
        .shared
        .rendition_build_gate(key)
        .expect("running rendition gate directory");
    let released_guard = tokio::time::timeout(Duration::from_millis(250), released.lock_owned())
        .await
        .expect("head timeout releases the exact build gate");
    drop(released_guard);
}

#[tokio::test(start_paused = true)]
async fn terminal_tombstone_replays_410_for_the_retention_window_then_releases() {
    let base = crate::test_tempdir().expect("base");
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let serve = local_serve(base.path().to_path_buf(), store.clone());
    let rendition = synthetic_rendition(base.path()).await;
    let session_id = uuid::Uuid::new_v4().to_string();
    let generation = uuid::Uuid::new_v4().to_string();
    activate_ended_route(store.as_ref(), &session_id, &generation).await;
    insert_finished_terminal_session(&serve, &session_id, rendition).await;

    let publication = serve
        .playlist(&session_id)
        .await
        .expect("terminal owner retained");
    assert!(matches!(
        publication.result,
        Err(VodError::Gone(Terminal::Deleted))
    ));
    assert!(
        serve
            .response_status_owner_is_current(&session_id, &publication.owner)
            .await
    );

    tokio::time::advance(TERMINAL_TOMBSTONE_RETENTION - Duration::from_millis(1)).await;
    serve.maintain().await;
    assert!(matches!(
        serve
            .playlist(&session_id)
            .await
            .expect("410 owner retained through the documented window")
            .result,
        Err(VodError::Gone(Terminal::Deleted))
    ));

    tokio::time::advance(Duration::from_millis(1)).await;
    serve.maintain().await;
    assert!(serve.playlist(&session_id).await.is_none());
    assert!(
        !serve
            .response_status_owner_is_current(&session_id, &publication.owner)
            .await
    );
}

/// A closing finite role cannot drain its client-slot partition while its own
/// terminal records live, so it releases them before the replay window ends.
/// Only that rendition's finished, durably non-live records leave.
#[tokio::test(start_paused = true)]
async fn closing_rendition_releases_its_own_non_live_terminal_records_before_retention() {
    let base = crate::test_tempdir().expect("base");
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let serve = local_serve(base.path().to_path_buf(), store.clone());
    let rendition = synthetic_rendition(base.path()).await;
    let key = rendition.key.clone();

    let ended_id = uuid::Uuid::new_v4().to_string();
    activate_ended_route(store.as_ref(), &ended_id, &uuid::Uuid::new_v4().to_string()).await;
    insert_finished_terminal_session(&serve, &ended_id, Arc::clone(&rendition)).await;

    let active_id = uuid::Uuid::new_v4().to_string();
    activate_control_route(
        store.as_ref(),
        &active_id,
        &uuid::Uuid::new_v4().to_string(),
    )
    .await;
    insert_finished_terminal_session(&serve, &active_id, Arc::clone(&rendition)).await;

    let running_id = uuid::Uuid::new_v4().to_string();
    activate_ended_route(
        store.as_ref(),
        &running_id,
        &uuid::Uuid::new_v4().to_string(),
    )
    .await;
    insert_terminal_session(
        &serve,
        &running_id,
        Arc::clone(&rendition),
        Arc::new(TerminalCleanup::new()),
    )
    .await;

    let other_id = uuid::Uuid::new_v4().to_string();
    activate_ended_route(store.as_ref(), &other_id, &uuid::Uuid::new_v4().to_string()).await;
    insert_finished_terminal_session(&serve, &other_id, Arc::clone(&rendition)).await;
    serve
        .shared
        .sessions
        .lock()
        .await
        .get_mut(&other_id)
        .expect("other terminal session")
        .rendition_key = format!("{key}-other");

    // Ordinary maintenance keeps every record inside the replay window.
    serve.maintain().await;
    assert_eq!(serve.shared.sessions.lock().await.len(), 4);

    serve.shared.release_terminal_records(Some(&key)).await;
    let sessions = serve.shared.sessions.lock().await;
    assert!(
        !sessions.contains_key(&ended_id),
        "the closing rendition's finished non-live record is released"
    );
    assert!(
        sessions.contains_key(&active_id),
        "an active durable route is retained"
    );
    assert!(
        sessions.contains_key(&running_id),
        "an unfinished cleanup keeps its record"
    );
    assert!(
        sessions.contains_key(&other_id),
        "another rendition's record keeps its replay window"
    );
}

#[tokio::test(start_paused = true)]
async fn terminal_graphs_compact_immediately_and_route_eviction_is_fair_and_fail_closed() {
    const ENDED_COUNT: usize = TERMINAL_ROUTE_CONFIRM_BATCH * 2 + 3;
    let base = crate::test_tempdir().expect("base");
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let serve = local_serve(base.path().to_path_buf(), store.clone());
    let rendition = synthetic_rendition(base.path()).await;
    let mut ended_ids = Vec::new();
    for _ in 0..ENDED_COUNT {
        let session_id = uuid::Uuid::new_v4().to_string();
        let generation = uuid::Uuid::new_v4().to_string();
        activate_ended_route(store.as_ref(), &session_id, &generation).await;
        insert_finished_terminal_session(&serve, &session_id, Arc::clone(&rendition)).await;
        ended_ids.push(session_id);
    }

    let active_id = uuid::Uuid::new_v4().to_string();
    activate_control_route(
        store.as_ref(),
        &active_id,
        &uuid::Uuid::new_v4().to_string(),
    )
    .await;
    insert_finished_terminal_session(&serve, &active_id, Arc::clone(&rendition)).await;

    let timeout_id = uuid::Uuid::new_v4().to_string();
    activate_ended_route(
        store.as_ref(),
        &timeout_id,
        &uuid::Uuid::new_v4().to_string(),
    )
    .await;
    let error_id = uuid::Uuid::new_v4().to_string();
    activate_ended_route(store.as_ref(), &error_id, &uuid::Uuid::new_v4().to_string()).await;
    insert_finished_terminal_session(&serve, &timeout_id, Arc::clone(&rendition)).await;
    insert_finished_terminal_session(&serve, &error_id, Arc::clone(&rendition)).await;
    {
        let mut outcomes = serve
            .shared
            .test_hooks()
            .terminal_route_outcomes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for session_id in &ended_ids {
            outcomes.insert(session_id.clone(), TerminalRouteTestOutcome::Success);
        }
        outcomes.insert(timeout_id.clone(), TerminalRouteTestOutcome::Timeout);
        outcomes.insert(error_id.clone(), TerminalRouteTestOutcome::Error);
    }

    let total = ENDED_COUNT + 3;
    let sessions = serve.shared.sessions.lock().await;
    assert_eq!(sessions.len(), total);
    assert_eq!(
        sessions
            .values()
            .filter(|session| session.rendition.is_some())
            .count(),
        0,
        "completed terminal cleanup retains no heavyweight graph even before maintenance"
    );
    drop(sessions);

    tokio::time::advance(TERMINAL_TOMBSTONE_RETENTION).await;
    for _ in 0..8 {
        serve.maintain().await;
    }
    let sessions = serve.shared.sessions.lock().await;
    assert!(ended_ids.iter().all(|id| !sessions.contains_key(id)));
    assert!(
        sessions.contains_key(&active_id),
        "an active durable route is retained"
    );
    assert!(
        sessions.contains_key(&timeout_id),
        "Store timeout fails closed"
    );
    assert!(sessions.contains_key(&error_id), "Store error fails closed");
    assert_eq!(
        sessions.len(),
        3,
        "bounded rotating batches eventually reach every successful candidate"
    );
}

#[tokio::test]
async fn shared_video_preserves_each_viewers_saved_subtitle_catalog() {
    use plurx_core::domain::{DownloadedSubtitle, SubtitleStream};

    let base = crate::test_tempdir().expect("base");
    let (serve, mut file) = serve_on(base.path()).await;
    create(&serve, &file, "first", "play-a", &settings()).await;
    let index = file.subtitle_streams.len() as i64;
    let saved = DownloadedSubtitle {
        source_size: file.size,
        source_mtime: file.mtime,
        provider_file_id: 42,
        transcription: None,
        text_translation: None,
        language: "en".into(),
        title: "English".into(),
        hearing_impaired: false,
        forced: false,
        vtt: "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nHello\n".into(),
    };
    let id = saved.stable_id();
    file.subtitle_streams.push(SubtitleStream {
        index,
        codec: "webvtt".into(),
        language: Some(saved.language.clone()),
        title: Some(saved.title.clone()),
        default: false,
        forced: false,
        hearing_impaired: false,
    });
    file.downloaded_subtitles.push(saved);
    create(&serve, &file, "second", "play-b", &settings()).await;
    {
        let sessions = serve.shared.sessions.lock().await;
        assert!(Arc::ptr_eq(
            sessions["first"].rendition.as_ref().expect("first video"),
            sessions["second"].rendition.as_ref().expect("second video")
        ));
    }
    let first = serve.hls_facts("first").await.expect("first viewer");
    let second = serve.hls_facts("second").await.expect("second viewer");
    assert!(first.file.downloaded_subtitle(index).is_none());
    for catalog in [second.file, serve.response_owner_file(&second.response_owner)] {
        assert_eq!(catalog.subtitle_streams.len(), file.subtitle_streams.len());
        let track = catalog.downloaded_subtitle(index).expect("saved track");
        assert_eq!(track.stable_id(), id);
    }
    serve.end("first", Terminal::Deleted).await;
    serve.end("second", Terminal::Deleted).await;
}

#[tokio::test]
async fn the_playlist_bytes_are_identical_across_the_sessions_whole_life() {
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;

    let first = serve
        .playlist("sess-a")
        .await
        .expect("a vod session")
        .expect("playlist bytes")
        .0;
    let text = String::from_utf8(first.clone()).expect("utf8 playlist");
    assert!(text.contains("#EXT-X-PLAYLIST-TYPE:VOD\n"), "{text}");
    assert!(text.ends_with("#EXT-X-ENDLIST\n"), "{text}");
    assert!(text.contains("#EXT-X-MEDIA-SEQUENCE:0\n"), "{text}");

    // A blocking fetch in the middle of its life...
    fetch(&serve, "sess-a", "seg00000.m4s").await;

    // ...and the playlist has not moved a byte.
    let second = serve
        .playlist("sess-a")
        .await
        .expect("a vod session")
        .expect("playlist bytes")
        .0;
    assert_eq!(first, second, "the playlist is immutable (plan §2.1)");
}

/// Lab F2 (2026-10-11): the spawn line logged `rendition=generation@<n>`,
/// so ENCODED-VOD-HOLD-AND-RELEASE §5.0's per-rendition grep for the
/// rendition key matched nothing. It names the key, with the start entry
/// as its own field.
#[tokio::test]
async fn the_spawn_line_names_the_rendition_key_and_its_start_entry() {
    use tracing_subscriber::prelude::*;
    let logs = Arc::new(crate::logbuf::LogBuffer::new(512));
    // `#[tokio::test]` runs every task on this thread, so a thread-local
    // default subscriber sees the writer's spawn site.
    let _capture = tracing::subscriber::set_default(
        tracing_subscriber::registry().with(crate::logbuf::BufferLayer(Arc::clone(&logs))),
    );
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;
    fetch(&serve, "sess-a", "seg00000.m4s").await;
    let key = rendition_of(&serve, "sess-a").await.key.clone();

    let spawned: Vec<String> = logs
        .tail("info", 512)
        .into_iter()
        .map(|entry| entry.message)
        .filter(|message| message.contains("spawned a producer generation"))
        .collect();
    assert!(
        !spawned.is_empty(),
        "the fetch must have spawned a generation"
    );
    for line in &spawned {
        assert!(
            line.contains(&format!("rendition={key}")) && line.contains("start_entry=0"),
            "the spawn line must carry the rendition key and start entry: {line}"
        );
    }
}

/// A capacity stall says why, after the producer it terminated is gone.
///
/// A hold with no scheduled end terminates its producer — a stopped one
/// goes on holding everything a running one held — which leaves the belief
/// `Absent` and takes the reason with it. The status then said `waiting`
/// with no hold at all, so a viewer's control plane saw a producer stop
/// and never saw that the working set was full. `hold_reason` is the only
/// fact that distinguishes "nothing is arriving because there is no room"
/// from "nothing is arriving".
#[tokio::test]
async fn a_capacity_stall_still_says_no_room_after_its_producer_is_gone() {
    // Hand-built, because `driver_pass` rewrites `capacity_hold` on every
    // pass and `create` starts a producer in the background — between them
    // they decide both halves of what this test is asserting, and which one
    // wins is a race.
    //
    // So what is proved here is the reporting half: a hold recorded against
    // a rendition with no producer still reaches the wire, which is the arm
    // the regression lived in. That a hold with no scheduled end terminates
    // its producer is a different claim, and no test makes it.
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let rendition = synthetic_rendition(base.path()).await;
    insert_control_session(&serve, "sess-a", Arc::clone(&rendition), Instant::now()).await;

    assert_eq!(
        serve.status("sess-a").await.expect("status").producer_hold,
        None,
        "a healthy rendition is not holding"
    );

    *rendition.capacity_hold.lock().expect("capacity hold") =
        Some(crate::prodsched::Hold::NoRoom { wanted: 4_096 });
    let held = serve.status("sess-a").await.expect("status");
    assert_eq!(
        held.producer_hold,
        Some("no_room"),
        "the reason outlives the producer it terminated"
    );

    // And it is cleared by the first pass that decides anything else,
    // rather than being latched for the life of the rendition.
    *rendition.capacity_hold.lock().expect("capacity hold") = None;
    assert_eq!(
        serve.status("sess-a").await.expect("status").producer_hold,
        None
    );
}

/// Reattachment removes a reader without going through `detach_reader`,
/// so it needs the same wait retirement.
///
/// A viewer who creates again lands on a different rendition; anything
/// still parked on the one they left has no reader to be ranked against,
/// and `playback_demands` marks a session's oldest wait foreground on
/// exactly that absence — keeping the abandoned rendition producing for
/// somebody who is no longer watching it.
#[tokio::test]
async fn reattaching_elsewhere_retires_the_waits_left_behind() {
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;
    assert_eq!(
        serve.shared.sessions.lock().await["sess-a"]
            .delivery
            .method(),
        "remux",
        "an unencoded VOD session's bytes are remux bytes"
    );
    let first = serve
        .shared
        .sessions
        .lock()
        .await
        .get("sess-a")
        .and_then(|session| session.live_rendition().map(Arc::clone))
        .expect("the first rendition");

    let _parked = serve
        .shared
        .pool
        .register(
            WaitKey {
                rendition: first.key.clone(),
                index: 40,
            },
            "sess-a",
        )
        .expect("a parked request on the rendition being left");
    let private_id = uuid::Uuid::new_v4().to_string();
    first.attach_reader(&private_id, 0).await;
    serve
        .shared
        .sessions
        .lock()
        .await
        .get_mut("sess-a")
        .expect("parent")
        .children
        .push(ParentMediaReader {
            versioned_family: false,
            companion_bootstrap: false,
            controlled: false,
            candidate_id: None,
            reader_id: private_id.clone(),
            rendition: Arc::clone(&first),
            _reservation: None,
        });
    let _private_wait = serve
        .shared
        .pool
        .register(
            WaitKey {
                rendition: first.key.clone(),
                index: 42,
            },
            &private_id,
        )
        .expect("private demand on the outgoing attachment");
    assert_eq!(serve.shared.pool.demands(&first.key).len(), 2);

    // Same session, a different recipe: a different rendition key, and the
    // reader moves to it.
    let mut moved = request("play-a", 0.0);
    moved.kind = SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    serve
        .try_create(
            &moved,
            &file,
            &settings(),
            VodAttribution {
                user_name: "paul",
                item_title: "Fixture",
                supersession_user: "[\"user_id\",1]",
            },
            "sess-a".to_string(),
        )
        .await
        .expect("the replacement is VOD-presentable");
    let second = serve
        .shared
        .sessions
        .lock()
        .await
        .get("sess-a")
        .and_then(|session| session.live_rendition().map(Arc::clone))
        .expect("the replacement rendition");
    assert!(
        !Arc::ptr_eq(&first, &second),
        "the fixture must actually move the viewer to another rendition"
    );

    assert!(!first.readers.lock().await.contains_key(&private_id));
    assert!(
        serve.shared.pool.demands(&first.key).is_empty(),
        "the request left behind goes with the reader that made it"
    );
}

#[tokio::test]
async fn private_media_response_fences_rebinding_and_preserves_parent_frontier() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let root = synthetic_rendition(&base.path().join("root")).await;
    let mut child = synthetic_rendition(&base.path().join("child")).await;
    Arc::get_mut(&mut child)
        .expect("exclusive child fixture")
        .key = "private-rendition".into();
    let parent = uuid::Uuid::new_v4().to_string();
    let other = uuid::Uuid::new_v4().to_string();
    let private_id = uuid::Uuid::new_v4().to_string();
    insert_control_session(&serve, &parent, Arc::clone(&root), Instant::now()).await;
    insert_control_session(&serve, &other, Arc::clone(&root), Instant::now()).await;
    child.attach_reader(&private_id, 0).await;
    serve
        .shared
        .sessions
        .lock()
        .await
        .get_mut(&parent)
        .expect("parent")
        .children
        .push(ParentMediaReader {
            versioned_family: false,
            companion_bootstrap: false,
            controlled: false,
            candidate_id: None,
            reader_id: private_id.clone(),
            rendition: Arc::clone(&child),
            _reservation: None,
        });
    let publication = serve
        .session_media_rendition(&parent, Some(&child.key))
        .await
        .expect("parent lookup");
    assert!(publication.result.expect("live lookup").is_some());
    let owner = publication.owner;
    assert!(serve.response_owner_is_live(&parent, &owner).await);
    assert!(serve.commit_resolved_media(&parent, &owner, Some(2)).await);
    assert_eq!(child.readers.lock().await[&private_id].last_served, Some(2));
    assert_eq!(root.readers.lock().await[&parent].last_served, None);
    assert!(
        serve
            .session_media_rendition(&other, Some(&child.key))
            .await
            .expect("other parent")
            .result
            .expect("lookup")
            .is_none(),
        "a shared cache key grants no read access"
    );
    let old_children = std::mem::take(
        &mut serve
            .shared
            .sessions
            .lock()
            .await
            .get_mut(&parent)
            .expect("parent")
            .children,
    );
    for old in old_children {
        old.detach(&serve.shared.pool).await;
    }
    let next_id = uuid::Uuid::new_v4().to_string();
    child.attach_reader(&next_id, 0).await;
    let touched = {
        let mut sessions = serve.shared.sessions.lock().await;
        let session = sessions.get_mut(&parent).expect("parent");
        session.children.push(ParentMediaReader {
            versioned_family: false,
            companion_bootstrap: false,
            controlled: false,
            candidate_id: None,
            reader_id: next_id.clone(),
            rendition: Arc::clone(&child),
            _reservation: None,
        });
        let touched = *session.last_touch.lock().expect("touch");
        touched
    };
    assert!(!serve.response_owner_is_live(&parent, &owner).await);
    assert!(
        !serve
            .response_status_owner_is_current(&parent, &owner)
            .await
    );
    assert!(!serve.commit_resolved_media(&parent, &owner, Some(3)).await);
    assert_eq!(
        *serve.shared.sessions.lock().await[&parent]
            .last_touch
            .lock()
            .expect("touch"),
        touched
    );
    assert_eq!(child.readers.lock().await[&next_id].last_served, None);
    let current = serve
        .session_media_rendition(&parent, Some(&child.key))
        .await
        .expect("rebound reader");
    assert!(serve.response_owner_is_live(&parent, &current.owner).await);
    assert!(
        serve
            .commit_resolved_media(&parent, &current.owner, Some(4))
            .await
    );
    assert_eq!(child.readers.lock().await[&next_id].last_served, Some(4));
    assert_eq!(root.readers.lock().await[&parent].last_served, None);
    assert!(serve.end(&parent, Terminal::Deleted).await);
    assert!(serve.end(&other, Terminal::Deleted).await);
}

#[tokio::test]
async fn ending_a_parent_retires_its_private_media_readers_only() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let rendition = synthetic_rendition(base.path()).await;
    let parent = uuid::Uuid::new_v4().to_string();
    let other = uuid::Uuid::new_v4().to_string();
    let child_id = uuid::Uuid::new_v4().to_string();
    insert_control_session(&serve, &parent, Arc::clone(&rendition), Instant::now()).await;
    insert_control_session(&serve, &other, Arc::clone(&rendition), Instant::now()).await;
    rendition.attach_reader(&child_id, 0).await;
    serve
        .shared
        .sessions
        .lock()
        .await
        .get_mut(&parent)
        .expect("parent")
        .children
        .push(ParentMediaReader {
            versioned_family: false,
            companion_bootstrap: false,
            controlled: false,
            candidate_id: None,
            reader_id: child_id.clone(),
            rendition: Arc::clone(&rendition),
            _reservation: None,
        });
    let _child_wait = serve
        .shared
        .pool
        .register(
            WaitKey {
                rendition: rendition.key.clone(),
                index: 30,
            },
            &child_id,
        )
        .expect("private child demand");
    let _other_wait = serve
        .shared
        .pool
        .register(
            WaitKey {
                rendition: rendition.key.clone(),
                index: 2,
            },
            &other,
        )
        .expect("another viewer's demand");
    assert!(serve.end(&parent, Terminal::Deleted).await);
    let readers = rendition.readers.lock().await;
    assert!(!readers.contains_key(&parent));
    assert!(!readers.contains_key(&child_id));
    assert!(readers.contains_key(&other));
    drop(readers);
    let remaining = serve.shared.pool.demands(&rendition.key);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].session, other);
    let sessions = serve.shared.sessions.lock().await;
    assert!(sessions[&parent].children.is_empty());
    assert!(sessions[&parent].rendition.is_none());
    drop(sessions);
    // Replaying End cannot retire a different parent's later private reader.
    let next_child = uuid::Uuid::new_v4().to_string();
    rendition.attach_reader(&next_child, 0).await;
    serve
        .shared
        .sessions
        .lock()
        .await
        .get_mut(&other)
        .expect("other parent")
        .children
        .push(ParentMediaReader {
            versioned_family: false,
            companion_bootstrap: false,
            controlled: false,
            candidate_id: None,
            reader_id: next_child.clone(),
            rendition: Arc::clone(&rendition),
            _reservation: None,
        });
    assert!(serve.end(&parent, Terminal::Deleted).await);
    assert!(rendition.readers.lock().await.contains_key(&next_child));
    assert!(serve.end(&other, Terminal::Deleted).await);
}

#[tokio::test]
async fn cancelled_idle_reap_keeps_parent_gate_until_children_are_detached() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let root = synthetic_rendition(&base.path().join("root")).await;
    let mut child = synthetic_rendition(&base.path().join("child")).await;
    Arc::get_mut(&mut child).expect("exclusive fixture").key = "private-child-rendition".into();
    let parent = uuid::Uuid::new_v4().to_string();
    let child_id = uuid::Uuid::new_v4().to_string();
    insert_control_session(
        &serve,
        &parent,
        Arc::clone(&root),
        Instant::now() - SESSION_IDLE_TTL - Duration::from_secs(1),
    )
    .await;
    child.attach_reader(&child_id, 0).await;
    let lifecycle = {
        let mut sessions = serve.shared.sessions.lock().await;
        let session = sessions.get_mut(&parent).expect("parent");
        session.children.push(ParentMediaReader {
            versioned_family: false,
            companion_bootstrap: false,
            controlled: false,
            candidate_id: None,
            reader_id: child_id.clone(),
            rendition: Arc::clone(&child),
            _reservation: None,
        });
        Arc::clone(&session.lifecycle)
    };
    // Block actual child detach after the registry removal, then cancel
    // maintain at precisely the old leak/resurrection race boundary.
    let child_lock = child.readers.lock().await;
    let maintenance = tokio::spawn({
        let serve = Arc::clone(&serve);
        async move { serve.maintain().await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while serve.shared.sessions.lock().await.contains_key(&parent) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("registry removal");
    maintenance.abort();
    assert!(maintenance
        .await
        .expect_err("cancelled waiter")
        .is_cancelled());
    assert!(Arc::clone(&lifecycle).try_lock_owned().is_err());
    let resurrection = tokio::spawn({
        let serve = Arc::clone(&serve);
        let root = Arc::clone(&root);
        let parent = parent.clone();
        async move {
            let _lifecycle = lifecycle.lock_owned().await;
            insert_control_session(&serve, &parent, root, Instant::now()).await;
        }
    });
    tokio::task::yield_now().await;
    assert!(!resurrection.is_finished());
    drop(child_lock);
    tokio::time::timeout(Duration::from_secs(5), resurrection)
        .await
        .expect("detached cleanup completes")
        .expect("resurrection");
    assert!(!child.readers.lock().await.contains_key(&child_id));
    assert!(root.readers.lock().await.contains_key(&parent));
    assert!(serve.shared.sessions.lock().await.contains_key(&parent));
    assert!(serve.end(&parent, Terminal::Deleted).await);
}

/// Reattachment also stops the subtitle window the viewer left behind, and
/// does it without fencing the id they are still watching under.
///
/// A window is keyed by session id alone, so a viewer moving to another
/// rendition leaves a live ffmpeg extracting a span for the recipe they
/// moved off. `detach_reader` releases one on every real ending and its
/// comment claimed reattachment converged there too; it did not, and it
/// must not — releasing fences the id for half a minute, and this id
/// belongs to somebody who is still watching, so the fence would refuse
/// the first window of the attachment that just replaced it. The flight is
/// stopped by name instead, which is what this pins from the serving side:
/// gone, and the session still able to start the next one.
#[tokio::test]
async fn reattaching_elsewhere_stops_the_window_flight_it_left_behind() {
    // The window registry is process-global and keyed by session id
    // alone, so this fixture cannot use the shared `sess-a` literal: a
    // concurrent test releasing that id would fence or clear this one's
    // flight and the failure would read as a defect in the code.
    let session_id = &uuid::Uuid::new_v4().to_string();
    let base = crate::test_tempdir().expect("base");
    let (serve, mut file) = serve_on(base.path()).await;
    let subs = crate::test_tempdir().expect("subs");
    // Long enough that a window is a fraction of the runtime, which is the
    // only condition windowing asks about. The extraction itself is
    // injected, so nothing here reads the media.
    file.duration_ms = Some(4 * 60 * 60 * 1_000);
    create(&serve, &file, session_id, "play-a", &settings()).await;
    let first = rendition_of(&serve, session_id).await;

    let started = Arc::new(tokio::sync::Semaphore::new(0));
    let hold = Arc::new(tokio::sync::Semaphore::new(0));
    let warm = |anchor: i64| {
        let started = Arc::clone(&started);
        let hold = Arc::clone(&hold);
        let subs_dir = subs.path().to_owned();
        let file = file.clone();
        async move {
            crate::subtitles::warm_vtt_window_with(
                session_id,
                Some(1),
                &subs_dir,
                &file,
                0,
                anchor,
                30,
                None,
                move |_tmp, _, _, _, _| async move {
                    started.add_permits(1);
                    hold.acquire().await.expect("hold").forget();
                    Ok(())
                },
            )
            .await
        }
    };
    let running = || {
        let started = Arc::clone(&started);
        async move {
            tokio::time::timeout(Duration::from_secs(5), started.acquire())
                .await
                .expect("the injected extractor starts")
                .expect("started semaphore remains open")
                .forget();
        }
    };

    assert!(warm(600).await, "the viewer owns a window on the way in");
    running().await;
    assert!(crate::subtitles::owned_window_for_test(session_id).is_some());

    // Same session, a different recipe: a different rendition key, and the
    // reader moves to it.
    let mut moved = request("play-a", 0.0);
    moved.kind = SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    serve
        .try_create(
            &moved,
            &file,
            &settings(),
            VodAttribution {
                user_name: "paul",
                item_title: "Fixture",
                supersession_user: "[\"user_id\",1]",
            },
            session_id.to_string(),
        )
        .await
        .expect("the replacement is VOD-presentable");
    assert!(
        !Arc::ptr_eq(&first, &rendition_of(&serve, session_id).await),
        "the fixture must actually move the viewer to another rendition"
    );

    assert!(
        crate::subtitles::owned_window_for_test(session_id).is_none(),
        "the flight for the recipe they left does not outlive the move"
    );
    assert!(
        warm(900).await,
        "and the viewer who is still watching is not fenced out of the next one"
    );
    running().await;
    assert_eq!(
        crate::subtitles::peak_window_flights_for_test(session_id),
        1,
        "one live flight per playback, across the move"
    );

    hold.add_permits(8);
    crate::subtitles::release_session_window(session_id).await;
}

/// The configured node cap reaches the pool, on create.
///
/// Settings are re-read per create, so that is where the ceiling is
/// applied — which is what lets an operator change it without a restart.
/// A cap that lived only at construction would be frozen at whatever the
/// node booted with, and the plan promised a setting.
#[tokio::test]
async fn the_configured_blocked_get_cap_reaches_the_pool() {
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    assert_eq!(
        serve.shared.pool.global_cap(),
        DEFAULT_GLOBAL_WAIT_CAP,
        "an unconfigured node still bounds its parked work"
    );

    let mut tuned = settings();
    tuned.blocked_get_cap = 3;
    create(&serve, &file, "sess-a", "play-a", &tuned).await;
    assert_eq!(
        serve.shared.pool.global_cap(),
        3,
        "the operator's number, applied where settings are read"
    );

    let mut raised = settings();
    raised.blocked_get_cap = 128;
    create(&serve, &file, "sess-b", "play-b", &raised).await;
    assert_eq!(
        serve.shared.pool.global_cap(),
        128,
        "and it tracks a later change rather than latching the first"
    );
}

/// A detached viewer stops being demand at the moment their reader goes,
/// not when their abandoned request finally times out.
///
/// `playback_demands` ranks a blocked request against the reader that
/// asked for it. With the reader gone it falls back to marking that
/// session's oldest wait foreground — so until the request's HTTP deadline
/// expired, a viewer who had already left outranked one who was still
/// watching and pointed the producer at media nobody wanted.
#[tokio::test]
async fn a_detached_viewer_stops_being_demand_with_its_reader() {
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;
    create(&serve, &file, "sess-b", "play-b", &settings()).await;
    let rendition = serve
        .shared
        .sessions
        .lock()
        .await
        .get("sess-a")
        .and_then(|session| session.live_rendition().map(Arc::clone))
        .expect("a live rendition");

    let _leaving = serve
        .shared
        .pool
        .register(
            WaitKey {
                rendition: rendition.key.clone(),
                index: 40,
            },
            "sess-a",
        )
        .expect("a parked request for the leaving viewer");
    let _staying = serve
        .shared
        .pool
        .register(
            WaitKey {
                rendition: rendition.key.clone(),
                index: 2,
            },
            "sess-b",
        )
        .expect("a parked request for the viewer who stays");
    assert_eq!(serve.shared.pool.demands(&rendition.key).len(), 2);

    rendition.detach_reader(&serve.shared.pool, "sess-a").await;

    let remaining = serve.shared.pool.demands(&rendition.key);
    assert_eq!(
        remaining.len(),
        1,
        "the departing viewer's parked request left with its reader"
    );
    assert_eq!(
        remaining[0].session, "sess-b",
        "and the viewer still watching keeps theirs"
    );
}

/// P1-2. A recorded failure carries its class to the session status.
///
/// The prose was always there; the class is what a client can act on.
/// Without it `DeliveryView::from_status` had nothing to publish, so a
/// rendition that had genuinely failed still produced `action: none`.
#[tokio::test]
async fn a_recorded_failure_publishes_its_class_not_only_its_sentence() {
    use crate::playback_control::ProducerDecisionReason as Reason;

    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;

    let healthy = serve.status("sess-a").await.expect("status");
    assert_eq!(healthy.producer_decision, None, "nothing has failed");
    assert_eq!(healthy.producer_failed, None);

    let rendition = serve
        .shared
        .sessions
        .lock()
        .await
        .get("sess-a")
        .and_then(|session| session.live_rendition().map(Arc::clone))
        .expect("a live rendition");
    record_failure(
        &serve.shared,
        &rendition,
        Reason::SourceChanged,
        "source changed after the fragment index was selected".to_owned(),
    );

    let failed = serve.status("sess-a").await.expect("status");
    assert_eq!(failed.producer_state, "failed");
    assert_eq!(
        failed.producer_decision,
        Some(Reason::SourceChanged.status()),
        "the class travels with the failure"
    );
    assert_eq!(
        failed.producer_failed.as_deref(),
        Some("source changed after the fragment index was selected"),
        "the operator's sentence is not replaced by the class"
    );
}

/// The first failure is the cause; a later one is its consequence.
///
/// A publication fence records `source_changed` and then stops the
/// generation, which ends by reporting that its sink refused the bytes.
/// Overwriting would file the consequence as the diagnosis and publish a
/// class naming the wrong subsystem — `producer_write_failed` for a source
/// that moved. The sentence must not drift from the class either.
#[tokio::test]
async fn a_recorded_cause_is_not_overwritten_by_its_own_consequence() {
    use crate::playback_control::ProducerDecisionReason as Reason;

    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;
    let rendition = serve
        .shared
        .sessions
        .lock()
        .await
        .get("sess-a")
        .and_then(|session| session.live_rendition().map(Arc::clone))
        .expect("a live rendition");

    record_failure(
        &serve.shared,
        &rendition,
        Reason::SourceChanged,
        "source changed before fragment publication".to_owned(),
    );
    record_failure(
        &serve.shared,
        &rendition,
        Reason::ProducerWriteFailed,
        "sink refused: source changed before fragment publication".to_owned(),
    );

    let failure = rendition.failure().expect("a recorded failure");
    assert_eq!(
        failure.decision,
        Reason::SourceChanged,
        "the fence that stopped the generation is the diagnosis"
    );
    assert_eq!(
        failure.cause, "source changed before fragment publication",
        "the sentence stays with the class it was recorded beside"
    );
}

/// A source that moves under a rendition is published as a source change,
/// end to end, not as whatever the generation happened to say on its way
/// down.
///
/// This is one of the classification choices that had no coverage: the
/// class chosen at a `record_failure` site is invisible to a test that
/// supplies its own.
#[tokio::test]
async fn a_source_that_moves_is_published_as_a_source_change() {
    use crate::playback_control::ProducerDecisionReason as Reason;

    let base = crate::test_tempdir().expect("base");
    let mut file = fixture_file();
    let shared_fixture = file.path.clone();
    let shared_before = tokio::fs::metadata(&shared_fixture)
        .await
        .expect("shared fixture metadata");
    file.path = base.path().join("source.mkv");
    tokio::fs::copy(&shared_fixture, &file.path)
        .await
        .expect("copy source fence fixture");
    // Copying creates a new object with its own mtime. Index that object
    // before deliberately changing it under the admitted rendition.
    file = media_file_at(file.path, 12_000);
    let (serve, file) = serve_on_file(base.path(), file).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;

    // Move the source under the fence the rendition took at create.
    let mut bytes = tokio::fs::read(&file.path).await.expect("source bytes");
    bytes.extend_from_slice(b"moved");
    tokio::fs::write(&file.path, &bytes)
        .await
        .expect("rewrite the source");
    let shared_after = tokio::fs::metadata(&shared_fixture)
        .await
        .expect("shared fixture metadata after private rewrite");
    assert_eq!(
        (shared_before.len(), shared_before.modified().ok()),
        (shared_after.len(), shared_after.modified().ok()),
        "a source-change test must not rewrite the shared media fixture"
    );

    let answer = serve.segment("sess-a", "seg00000.m4s").await;
    assert!(
        matches!(
            answer,
            Some(VodPublication {
                result: Err(VodError::ProducerFailed(_)),
                ..
            })
        ),
        "a moved source must refuse the GET, not serve stale media"
    );

    let status = serve.status("sess-a").await.expect("status");
    assert_eq!(status.producer_state, "failed");
    assert_eq!(
        status.producer_decision,
        Some(Reason::SourceChanged.status()),
        "the class names what actually changed"
    );
    assert!(
        !Reason::SourceChanged.is_permanent(),
        "a moved source is a statement about this plan: a fresh create \
             re-plans against the file that is there now"
    );
}

/// Every generation outcome has a class, and each names what happened.
///
/// A `match` that fell through to one bucket would compile and would make
/// the whole vocabulary decorative, so this pins each arm. `Stream` maps
/// onto rolling's existing `ReaderFailed` because it is the same fact —
/// reading the producer's output failed — while landing and sink faults
/// have no rolling equivalent and get their own names rather than borrow
/// one that would misdescribe them.
#[test]
fn every_generation_failure_names_what_actually_happened() {
    use crate::playback_control::ProducerDecisionReason as Reason;

    let cases = [
        (
            Failure::InitDrift("init".to_owned()),
            Reason::RenditionInitChanged,
        ),
        (
            Failure::EngineChanged("engine".to_owned()),
            Reason::EngineChanged,
        ),
        (
            Failure::SealedInit("sealed".to_owned()),
            Reason::RenditionInitChanged,
        ),
        (
            Failure::Landing("landing".to_owned()),
            Reason::MediaLandingFailed,
        ),
        (
            Failure::Unplaced {
                why: "unplaced".to_owned(),
                transient: false,
            },
            Reason::MediaLandingFailed,
        ),
        (Failure::Stream("stream".to_owned()), Reason::ReaderFailed),
        (
            Failure::Sink(io::Error::other("sink")),
            Reason::ProducerWriteFailed,
        ),
    ];
    for (failure, expected) in cases {
        assert_eq!(
            classify_failure(&failure),
            expected,
            "{} must not be filed as something else",
            describe_failure(&failure)
        );
        // Permanence follows what a retry can change, not which subsystem
        // failed. A landing, stream or sink fault is a statement about
        // this attempt, and a fresh create can succeed. An engine change
        // is not: the engine baseline is established once per process, so
        // every reopen re-plans straight back into the same verdict.
        assert_eq!(
            classify_failure(&failure).is_permanent(),
            matches!(
                expected,
                Reason::RenditionInitChanged | Reason::EngineChanged
            ),
            "{} is classified with the wrong permanence",
            describe_failure(&failure)
        );
    }
}

/// A recipe planned from a v3 copy index serves only when this
/// generation's own promoted muxer init has the contract the index was
/// sealed with; any other recipe is not asked.
#[test]
fn a_v3_recipe_serves_only_the_init_contract_its_index_was_sealed_with() {
    let mut reader = plurx_core::fmp4::FragmentReader::new();
    reader.push(&testfixtures::pipe("closed-gop"));
    let Some(plurx_core::fmp4::Unit::Init(mut muxer)) = reader.next_unit().expect("fixture pipe")
    else {
        panic!("fixture init");
    };
    crate::copyseg::sanitize_stale_dolby_brand(&mut muxer);
    let mut index = synthetic_index(4);
    index.promotion.indexed_hdr10_metadata = true;
    let sealed = crate::copy_normalization::served_init_contract_sha256(&muxer, &index.promotion)
        .expect("the seal's init contract");
    let mut recipe = Recipe {
        audio_excluded: false,
        dv_refit_gain: None,
        source_telemetry: false,
        retained_logical: None,
        measured_candidate: None,
        file: media_file_at(PathBuf::from("unused.mkv"), 12_000),
        audio_index: None,
        aac: true,
        audio_delivery: None,
        video: CopyVideoOptions::new(false, false),
        source_object_version: None,
        cluster_cache_key: Some("copy-index-v3:fixture".to_owned()),
        copy_index_init_contract: Some(sealed.clone()),
        split_video_index_artifact: None,
        encoding: None,
    };
    assert_eq!(sealed_init_refusal(&recipe, Some(&index), &muxer), None);

    // FFmpeg adds dby1 when the playback mux carries Dolby audio. The seal
    // describes video alone, and normalization rewrites the added brand to
    // an iso6 repeat. All other parts of the video contract still match.
    assert!(
        muxer
            .tracks
            .iter()
            .any(|track| track.kind == plurx_core::fmp4::TrackKind::Audio)
    );
    let mut av_muxer = muxer.clone();
    assert_eq!(&av_muxer.bytes[4..8], b"ftyp");
    let ftyp_size = u32::from_be_bytes(av_muxer.bytes[..4].try_into().expect("ftyp size"));
    let brand_at = ftyp_size as usize;
    av_muxer.bytes.splice(brand_at..brand_at, *b"dby1");
    av_muxer.bytes[..4].copy_from_slice(&(ftyp_size + 4).to_be_bytes());
    let av_digest = crate::copy_normalization::served_init_contract_sha256(
        &av_muxer,
        &index.promotion,
    )
    .expect("muxed init contract");
    assert_ne!(av_digest, sealed);
    assert_eq!(sealed_init_refusal(&recipe, Some(&index), &av_muxer), None);
    recipe.audio_excluded = true;
    assert!(matches!(
        sealed_init_refusal(&recipe, Some(&index), &av_muxer),
        Some(SealedInitRefusal::Mismatch(_))
    ));
    recipe.audio_excluded = false;

    // The publisher's engine sealed another init than this one emits.
    let other = "0".repeat(64);
    recipe.copy_index_init_contract = Some(other.clone());
    let refusal = sealed_init_refusal(&recipe, Some(&index), &muxer)
        .expect("an init nobody sealed is refused");
    assert!(
        matches!(&refusal, SealedInitRefusal::Mismatch(reason)
                if reason.contains(&sealed) && reason.contains(&other)),
        "a computed contract that differs is the reportable mismatch: {refusal:?}"
    );
    assert!(
        matches!(
            sealed_init_refusal(&recipe, None, &muxer),
            Some(SealedInitRefusal::Unverifiable(_))
        ),
        "a sealed contract without its index is refused, and says nothing about the variant"
    );

    // Legacy and v2 recipes carry no sealed contract.
    recipe.copy_index_init_contract = None;
    assert_eq!(sealed_init_refusal(&recipe, Some(&index), &muxer), None);
}

#[tokio::test]
async fn specialized_init_drift_records_only_the_rendition_scope() {
    use crate::playback_control::ProducerDecisionReason as Reason;

    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let rendition = synthetic_rendition(base.path()).await;

    on_init_drift(
        &serve.shared,
        &rendition,
        "generation init bytes differ from the published identity".to_owned(),
    )
    .await;

    let failure = rendition.failure().expect("drift is recorded");
    assert_eq!(failure.decision, Reason::RenditionInitChanged);
    assert_ne!(failure.decision, Reason::EngineChanged);
    assert!(failure.decision.is_permanent());
    assert!(failure.cause.contains("published identity"));
}

/// The seam the P1-3 correction consists of: the meter a segment answer
/// carries is the meter its own session publishes.
///
/// Every other proof of this change supplies its own meter, which exercises
/// the pump and the control view in isolation and would keep passing if
/// `session_rendition` handed out a fresh meter per request — every VOD
/// session would silently return to `delivered_bps: None`, erasing the
/// advisory evidence while the whole suite stayed green. This drives the
/// production entry point, so nothing
/// here chooses the meter, and reads the count back off the session's own
/// status rather than off the answer.
#[tokio::test]
async fn a_segment_answer_carries_the_meter_its_own_session_publishes() {
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;
    create(&serve, &file, "sess-b", "play-b", &settings()).await;

    assert_eq!(
        serve
            .status("sess-a")
            .await
            .expect("status")
            .delivered_bytes,
        0,
        "nothing has been delivered yet"
    );

    let ready = fetch(&serve, "sess-a", "seg00000.m4s").await;
    // Exactly what the response pump does, against the meter production
    // chose rather than one this test made.
    ready.delivery.note(4_096);

    assert_eq!(
        serve
            .status("sess-a")
            .await
            .expect("status")
            .delivered_bytes,
        4_096,
        "the session publishes what its own answer counted"
    );
    assert_eq!(
        serve
            .status("sess-b")
            .await
            .expect("status")
            .delivered_bytes,
        0,
        "two viewers of the same immutable rendition are metered apart"
    );
}

#[tokio::test]
async fn a_blocking_get_materializes_the_segment_and_a_re_get_serves_the_same_bytes() {
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;

    let first = fetch(&serve, "sess-a", "seg00000.m4s").await;
    let etag = first.etag.clone();
    let bytes = read_ready(first).await;
    assert!(!bytes.is_empty());

    let again = fetch(&serve, "sess-a", "seg00000.m4s").await;
    assert_eq!(again.etag, etag, "a strong etag is stable across GETs");
    assert_eq!(read_ready(again).await, bytes, "same bytes on the re-GET");

    // The init the map names is served with its own strong etag.
    let init = match serve.segment("sess-a", "init.mp4").await {
        Some(VodPublication {
            result: Ok(Some(ready)),
            ..
        }) => ready,
        other => panic!("init.mp4: {}", describe(other)),
    };
    assert!(init.etag.contains("-init-"), "{}", init.etag);
    assert!(init.len > 0);
}

#[tokio::test]
async fn deadline_expiry_answers_a_typed_pending() {
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    let tight = VodSettings {
        block_budget: Duration::from_millis(1),
        ..settings()
    };
    create(&serve, &file, "sess-a", "play-a", &tight).await;
    let last = plan_len(&serve, "sess-a").await - 1;
    let touched = *serve.shared.sessions.lock().await["sess-a"]
        .last_touch
        .lock()
        .expect("touch lock");

    // The producer cannot possibly reach the last entry inside a
    // millisecond, so the hard deadline fires and the answer is the typed
    // retryable pending — never an open-ended wait, never a bare 404.
    match serve
        .segment("sess-a", &segment_name(last as u64))
        .await
        .expect("a vod session")
        .result
    {
        Err(VodError::Pending { retry_after }) => {
            assert_eq!(retry_after, PENDING_RETRY_AFTER);
        }
        other => panic!("expected Pending, got {other:?}"),
    }
    assert_eq!(
        *serve.shared.sessions.lock().await["sess-a"]
            .last_touch
            .lock()
            .expect("touch lock"),
        touched,
        "a timed-out VOD materialization must not renew the session",
    );
}

/// A rendition that has recorded a failure gives its producer back.
///
/// The failure is permanent — first-wins, never cleared — and it answers
/// every waiter at the moment it lands, so the child that is still running
/// is producing for nobody. The driver used to return the instant it saw a
/// failure, and `Action::Idle` is the only thing that reclaims a producer,
/// so nothing was left to reap it: the dormant purge refuses an admitted
/// rendition outright and the last `Arc` drop waits on whichever generation
/// task or watchdog outlives it. This drives the case that costs the most —
/// a SIGSTOP'd child, which goes on holding the codec session a running one
/// held — and asserts the physical outcome, that the pid is gone and
/// reaped, not merely that a belief was rewritten.
///
/// The latched capacity hold is checked here too, and deliberately not
/// dressed up as a wire defect. The first version of this test asserted
/// that a failed rendition published `producer_hold: no_room`, and it does
/// not: `status` answers `failed` ahead of every belief arm, so the stale
/// hold was already shielded. What is asserted is what is true — the field
/// is cleared rather than latched for the life of the rendition, so the
/// next reader of it is not the one who discovers it was never true.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_rendition_reclaims_its_producer_and_drops_its_hold() {
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;
    let rendition = rendition_of(&serve, "sess-a").await;

    wait_until("the producer spawned", Duration::from_secs(10), || {
        let rendition = Arc::clone(&rendition);
        async move { rendition.last_child_pid.load(Relaxed) != 0 }
    })
    .await;
    let pid = rendition.last_child_pid.load(Relaxed) as libc::pid_t;

    // The expensive shape: stopped, so it makes no progress, and alive, so
    // it still owns everything a running producer owned.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
    *rendition.capacity_hold.lock().expect("capacity hold") =
        Some(crate::prodsched::Hold::NoRoom { wanted: 4_096 });
    assert_eq!(
        unsafe { libc::kill(pid, 0) },
        0,
        "the fixture needs a live child to reclaim"
    );

    record_failure(
        &serve.shared,
        &rendition,
        crate::playback_control::ProducerDecisionReason::EngineChanged,
        "the fixture recorded a permanent rendition failure".to_owned(),
    );

    wait_until(
        "the producer was reclaimed",
        Duration::from_secs(10),
        || {
            let rendition = Arc::clone(&rendition);
            async move { matches!(rendition.slot.belief().await, Producer::Absent { .. }) }
        },
    )
    .await;
    // Reaped, not merely signalled: `perform(Terminate)` is `start_kill`
    // then `wait`, so a pid that still answers here is a zombie this
    // process owns and never collected.
    assert_ne!(
        unsafe { libc::kill(pid, 0) },
        0,
        "the failed rendition's child is gone, not left holding its codec session"
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH),
        "gone because it was reaped, not because signalling was refused"
    );
    assert!(
        rendition
            .capacity_hold
            .lock()
            .expect("capacity hold")
            .is_none(),
        "and the hold is cleared rather than latched for the rendition's life"
    );
    let status = serve.status("sess-a").await.expect("status");
    assert_eq!(status.producer_state, "failed");
    assert_eq!(
        status.producer_hold, None,
        "which the status already answered ahead of the belief, and still does"
    );
}

/// One unfinished terminal cleanup cannot stop the node's maintenance.
///
/// `maintain` waits on every unfinished cleanup belonging to a tombstoned
/// session before it does anything else, and that wait had no bound. A
/// single cleanup that never completes therefore stopped the idle reap,
/// the dormant-rendition purge, the tombstone eviction and every driver
/// kick — for the life of the process, with nothing said.
///
/// Two arms could install one: `begin_end` and the supersession sweep both
/// wrote the tombstone and the cleanup before reading a rendition that may
/// be `None`, and both then returned without an owner for it. Both now
/// complete it, so this fixture has to install one by hand — which is the
/// point. The bound is what holds when the next change to that ordering
/// gets it wrong.
#[tokio::test(start_paused = true)]
async fn one_unfinished_terminal_cleanup_cannot_wedge_node_maintenance() {
    let base = crate::test_tempdir().expect("base");
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let serve = local_serve(base.path().to_path_buf(), store.clone());

    let wedged = Arc::new(TerminalCleanup::new());
    insert_terminal_session(
        &serve,
        "sess-wedged",
        synthetic_rendition(base.path()).await,
        Arc::clone(&wedged),
    )
    .await;
    let reapable = uuid::Uuid::new_v4().to_string();
    let generation = uuid::Uuid::new_v4().to_string();
    activate_ended_route(store.as_ref(), &reapable, &generation).await;
    insert_finished_terminal_session(&serve, &reapable, synthetic_rendition(base.path()).await)
        .await;

    tokio::time::advance(TERMINAL_TOMBSTONE_RETENTION + Duration::from_secs(1)).await;
    // Paused time auto-advances to the next timer whenever the runtime is
    // idle, so the elapsed span is exactly the bound the wait armed — which
    // is what makes this an assertion about the documented number rather
    // than about finiteness. Without the timeout there is no timer to
    // advance to and the pass never returns at all.
    let before = tokio::time::Instant::now();
    serve.maintain().await;
    assert_eq!(
        tokio::time::Instant::now() - before,
        TERMINAL_CLEANUP_MAINTENANCE_WAIT,
        "the pass gave up on the wedged cleanup after exactly the documented bound"
    );

    assert!(
        !wedged.is_finished(),
        "the fixture's whole point is a cleanup that never completes"
    );
    // And the pass ran to its end anyway, which is the thing that matters:
    // the work behind the wait still happened.
    assert!(
        serve.playlist(&reapable).await.is_none(),
        "maintenance past its retention window still evicted the other tombstone"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_killed_producer_child_answers_every_waiter_producer_failed() {
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;
    let rendition = rendition_of(&serve, "sess-a").await;

    // The driver spawns the generation for the session's own demand;
    // freeze it the moment its pid appears so nothing materializes.
    wait_until("the producer spawned", Duration::from_secs(10), || {
        let rendition = Arc::clone(&rendition);
        async move { rendition.last_child_pid.load(Relaxed) != 0 }
    })
    .await;
    let pid = rendition.last_child_pid.load(Relaxed);
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGSTOP) }, 0);

    let last = plan_len(&serve, "sess-a").await - 1;
    let waiter = {
        let serve = Arc::clone(&serve);
        let name = segment_name(last as u64);
        tokio::spawn(async move { serve.segment("sess-a", &name).await })
    };
    wait_until("the waiter registered", Duration::from_secs(10), || {
        let serve = Arc::clone(&serve);
        let key = rendition.key.clone();
        async move { serve.shared.pool.blocked_on(&key).is_some() }
    })
    .await;

    // Kill the child out from under the wait.
    assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) }, 0);

    match waiter
        .await
        .expect("waiter task")
        .expect("a vod session")
        .result
    {
        Err(VodError::ProducerFailed(cause)) => {
            assert!(!cause.is_empty());
        }
        other => panic!("a dead producer must answer typed, got {:?}", other),
    }
    // And the failure sticks: a later GET for a planned segment answers
    // the same typed refusal without waiting.
    match serve
        .segment("sess-a", &segment_name(last as u64))
        .await
        .expect("a vod session")
        .result
    {
        Err(VodError::ProducerFailed(_)) => {}
        other => panic!("expected ProducerFailed, got {other:?}"),
    }
}

#[tokio::test]
async fn every_terminal_cause_answers_gone_and_supersession_spares_the_keeper() {
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;
    let live_owner = serve.playlist("sess-a").await.expect("live owner").owner;

    assert!(serve.end("sess-a", Terminal::Deleted).await);
    assert!(
        !serve
            .response_status_owner_is_current("sess-a", &live_owner)
            .await,
        "a live status snapshot cannot authorize after tombstoning"
    );
    let tombstone = serve.playlist("sess-a").await.expect("still ours");
    assert!(
        serve
            .response_status_owner_is_current("sess-a", &tombstone.owner)
            .await,
        "the exact tombstone snapshot authorizes its typed 410"
    );
    match tombstone.result {
        Err(VodError::Gone(Terminal::Deleted)) => {}
        other => panic!("expected Gone(Deleted), got {other:?}"),
    }
    match serve
        .segment("sess-a", "seg00000.m4s")
        .await
        .expect("still ours")
        .result
    {
        Err(VodError::Gone(Terminal::Deleted)) => {}
        other => panic!("expected Gone, got {other:?}"),
    }
    assert!(
        serve.end("sess-a", Terminal::AdminStop).await,
        "a second end is idempotent and keeps the first cause"
    );
    match serve.playlist("sess-a").await.expect("still ours").result {
        Err(VodError::Gone(Terminal::Deleted)) => {}
        other => panic!("the first cause survives: {other:?}"),
    }
    assert!(serve.owns("sess-a").await, "tombstoned is still ours");
    assert!(!serve.end("sess-x", Terminal::Deleted).await, "not ours");

    // Supersession: two sessions of one playback, the newer one kept.
    create(&serve, &file, "sess-b", "play-b", &settings()).await;
    create(&serve, &file, "sess-c", "play-b", &settings()).await;
    assert_eq!(
        serve.supersede("[\"user_id\",1]", "play-b", "sess-c").await,
        1
    );
    match serve.playlist("sess-b").await.expect("still ours").result {
        Err(VodError::Gone(Terminal::Superseded)) => {}
        other => panic!("expected Gone(Superseded), got {other:?}"),
    }
    assert!(
        serve.playlist("sess-c").await.expect("ours").is_ok(),
        "`keep` must survive the sweep"
    );

    // Lifecycle telemetry is written off the request path, so wait for
    // the five rows to land. The bound only turns a lost write into a
    // failure instead of a hang; a loaded runner took longer than the two
    // seconds this used to allow to get the writer scheduled.
    let events = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let events = serve
                .shared
                .store
                .playback_events(&plurx_core::domain::PlaybackEventQuery {
                    since_ms: None,
                    event: None,
                    limit: 20,
                    ..Default::default()
                })
                .await
                .expect("VOD lifecycle telemetry query");
            if events
                .iter()
                .filter(|event| matches!(event.event.as_str(), "session_start" | "session_end"))
                .count()
                >= 5
            {
                break events;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("VOD lifecycle telemetry persisted");
    let starts: Vec<_> = events
        .iter()
        .filter(|event| event.event == "session_start")
        .collect();
    let ends: Vec<_> = events
        .iter()
        .filter(|event| event.event == "session_end")
        .collect();
    assert_eq!(starts.len(), 3, "one start per attached VOD handle");
    assert_eq!(ends.len(), 2, "an idempotent second end emits nothing");
    assert!(starts.iter().all(|event| {
        event.method.as_deref() == Some("remux")
            && event.encoder.as_deref() == Some("vod")
            && event
                .extra
                .as_deref()
                .is_some_and(|extra| extra.contains("\"presentation\":\"vod\""))
    }));
    assert!(ends
        .iter()
        .any(|event| event.reason.as_deref() == Some("client_released")));
    assert!(ends
        .iter()
        .any(|event| event.reason.as_deref() == Some("superseded")));
}

#[tokio::test]
async fn durable_terminal_cause_refines_only_a_provisional_replaced_tombstone() {
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;

    assert!(serve.end("sess-a", Terminal::Replaced).await);
    assert!(serve.end("sess-a", Terminal::AdminStop).await);
    assert!(matches!(
        serve.playlist("sess-a").await.expect("still ours").result,
        Err(VodError::Gone(Terminal::AdminStop))
    ));

    create(&serve, &file, "sess-b", "play-b", &settings()).await;
    assert!(serve.end("sess-b", Terminal::Deleted).await);
    assert!(serve.end("sess-b", Terminal::AdminStop).await);
    assert!(matches!(
        serve.playlist("sess-b").await.expect("still ours").result,
        Err(VodError::Gone(Terminal::Deleted))
    ));
}

/// Drive a whole small fixture to completion through real blocking GETs,
/// then prove admission and that a second session on the same recipe
/// rides the admitted rendition with no producer at all.
#[tokio::test]
async fn a_completed_rendition_admits_and_serves_a_second_session_without_a_producer() {
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;
    let len = plan_len(&serve, "sess-a").await;
    for segment in 0..len {
        fetch(&serve, "sess-a", &segment_name(segment as u64)).await;
    }
    let rendition = rendition_of(&serve, "sess-a").await;
    wait_until("the rendition admitted", Duration::from_secs(30), || {
        let rendition = Arc::clone(&rendition);
        async move { rendition.manifest.lock().await.is_admitted() }
    })
    .await;
    // The finished producer is reclaimed once the driver sees it idle
    // past every gap.
    wait_until("the producer reclaimed", Duration::from_secs(30), || {
        let rendition = Arc::clone(&rendition);
        async move { matches!(rendition.slot.belief().await, Producer::Absent { .. }) }
    })
    .await;

    // A second session on the same recipe attaches to the SAME rendition
    // and every segment is served instantly, no producer spawned.
    create(&serve, &file, "sess-b", "play-b", &settings()).await;
    let second = rendition_of(&serve, "sess-b").await;
    assert!(
        Arc::ptr_eq(&rendition, &second),
        "one rendition per recipe, shared by its sessions"
    );
    for segment in 0..len {
        match serve
            .segment("sess-b", &segment_name(segment as u64))
            .await
            .expect("a vod session")
            .result
        {
            Ok(Some(ready)) => assert!(ready.len > 0),
            other => panic!("segment {segment} must serve instantly: {other:?}"),
        }
    }
    assert!(
        matches!(rendition.slot.belief().await, Producer::Absent { .. }),
        "an admitted rendition serves without spawning a producer"
    );
}

/// Resurrection: a new `VodServe` over the same base directory and store
/// adopts the rendition — identical playlist bytes, materialized segments
/// served without re-production.
#[tokio::test]
async fn a_new_vodserve_on_the_same_base_resurrects_the_rendition() {
    let base = crate::test_tempdir().expect("base");
    let file = fixture_file();
    let (store, _) = store_with_index(&file).await;
    let first = local_serve(base.path().to_path_buf(), Arc::clone(&store));
    create(&first, &file, "sess-a", "play-a", &settings()).await;
    let len = plan_len(&first, "sess-a").await;
    for segment in 0..len {
        fetch(&first, "sess-a", &segment_name(segment as u64)).await;
    }
    let playlist_before = first
        .playlist("sess-a")
        .await
        .expect("ours")
        .expect("bytes")
        .0;
    // Wait for the generation to finish so nothing writes under the
    // successor.
    let rendition = rendition_of(&first, "sess-a").await;
    wait_until("the first producer ended", Duration::from_secs(30), || {
        let rendition = Arc::clone(&rendition);
        async move { matches!(rendition.slot.belief().await, Producer::Absent { .. }) }
    })
    .await;
    drop(first);

    let second = local_serve(base.path().to_path_buf(), store);
    create(&second, &file, "sess-b", "play-b", &settings()).await;
    let playlist_after = second
        .playlist("sess-b")
        .await
        .expect("ours")
        .expect("bytes")
        .0;
    assert_eq!(
        playlist_before, playlist_after,
        "a resurrected rendition serves the identical playlist"
    );
    // Every materialized segment is adopted and served with no producer.
    for segment in 0..len {
        match second
            .segment("sess-b", &segment_name(segment as u64))
            .await
            .expect("a vod session")
            .result
        {
            Ok(Some(ready)) => assert!(ready.len > 0),
            other => panic!("adopted segment {segment} must serve instantly: {other:?}"),
        }
    }
    let adopted = rendition_of(&second, "sess-b").await;
    assert!(
        matches!(adopted.slot.belief().await, Producer::Absent { .. }),
        "adoption serves without re-production"
    );
}

#[tokio::test]
async fn varying_parameter_sets_are_refused_instead_of_changing_presentation() {
    testfixtures::require_ffmpeg();
    let file = fixture_file();
    let (store, mut index) = store_with_index(&file).await;
    index.parameter_sets_constant = false;
    store
        .put_fragment_index(file.id, &index)
        .await
        .expect("replace the index");
    let base = crate::test_tempdir().expect("base");
    let serve = local_serve(base.path().to_path_buf(), store);

    let error = serve
        .try_create(
            &request("play-a", 0.0),
            &file,
            &settings(),
            VodAttribution {
                user_name: "paul",
                item_title: "Fixture",
                supersession_user: "[\"user_id\",1]",
            },
            "sess-a".into(),
        )
        .await
        .expect_err("varying parameter sets cannot make one immutable init");
    assert!(
        error.contains("vod_source_unsupported"),
        "the refusal must be typed: {error}"
    );
    assert!(!serve.owns("sess-a").await);
}

/// The race test's hooks: the final attachment holds the pause before
/// its commit check.
struct CommitPause(Arc<crate::seam_hooks::AsyncPause>);

impl crate::vodserve::VodServingAdmissionHooks for CommitPause {
    fn before_commit(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(async move {
            self.0.hold().await;
        })
    }
}

/// The race test's admission through the production constructor: the
/// no-op hook is ready at once, so the commit check answers for the
/// current serving generation and refuses once serving is lost.
#[tokio::test]
async fn vod_serving_admission_shipped_shape() {
    use plurx_core::cluster::migration::status::ReplicationMonitor;

    let fence =
        crate::serving_fence::ServingFence::new(ReplicationMonitor::sqlite().metrics_handle());
    let authority = fence.authority();
    let generation = authority.admit().expect("initial serving authority");
    let admission = VodServingAdmission::new(
        authority,
        generation,
        Instant::now() + Duration::from_secs(30),
    );
    let guard = tokio::time::timeout(Duration::from_secs(5), admission.commit_guard_before())
        .await
        .expect("the production hook does not hold the commit")
        .expect("the current generation commits");
    drop(guard);
    fence.validation_set_ready(false).await;
    assert!(
        tokio::time::timeout(Duration::from_secs(5), admission.commit_guard_before())
            .await
            .expect("the production hook does not hold the commit")
            .is_none(),
        "a lost serving generation is refused at the commit"
    );
}

#[tokio::test]
async fn serving_loss_racing_final_cluster_attachment_leaves_no_session() {
    use plurx_core::cluster::migration::status::ReplicationMonitor;

    let base = crate::test_tempdir().expect("cluster serving fence base");
    let (serve, file) = serve_on(base.path()).await;
    let fence =
        crate::serving_fence::ServingFence::new(ReplicationMonitor::sqlite().metrics_handle());
    let authority = fence.authority();
    let generation = authority.admit().expect("initial serving authority");
    let pause = crate::seam_hooks::AsyncPause::new("vod serving admission before commit");
    let create = tokio::spawn({
        let serve = Arc::clone(&serve);
        let file = file.clone();
        let pause = Arc::clone(&pause);
        async move {
            serve
                .try_create_cluster(
                    &request("cluster-fenced", 0.0),
                    &file,
                    &settings(),
                    VodAttribution {
                        user_name: "paul",
                        item_title: "Fixture",
                        supersession_user: "[\"user_id\",1]",
                    },
                    "cluster-fenced-session".to_owned(),
                    VodServingAdmission::with_hooks(
                        authority,
                        generation,
                        Instant::now() + Duration::from_secs(30),
                        Box::new(CommitPause(pause)),
                    ),
                )
                .await
        }
    });

    let held = pause.reached().await;
    fence.validation_set_ready(false).await;
    held.release();
    let error = create
        .await
        .expect("cluster create task")
        .expect_err("stale serving authority must refuse final attachment");
    assert!(crate::transcode::is_serving_fence_error(&error), "{error}");
    assert!(!serve.owns("cluster-fenced-session").await);

    fence.validation_set_ready(true).await;
    let recovered_authority = fence.authority();
    let recovered_generation = recovered_authority
        .admit()
        .expect("recovered serving authority");
    serve
        .try_create_cluster(
            &request("cluster-recovered", 0.0),
            &file,
            &settings(),
            VodAttribution {
                user_name: "paul",
                item_title: "Fixture",
                supersession_user: "[\"user_id\",1]",
            },
            "cluster-recovered-session".to_owned(),
            VodServingAdmission::new(
                recovered_authority,
                recovered_generation,
                Instant::now() + Duration::from_secs(30),
            ),
        )
        .await
        .expect("recovered authority may attach a new VOD session");
    assert!(serve.owns("cluster-recovered-session").await);
}

#[tokio::test]
async fn compatibility_recipe_preview_preserves_reader_and_producer_registries() {
    let base = crate::test_tempdir().expect("preview fixture");
    let (serve, file) = serve_on(base.path()).await;
    let mut req = request("compatibility-preview", 0.0);
    req.vod_only = true;
    req.passive_vod = true;
    req.request_id = Some("compatibility-preview-attempt".into());
    serve
        .preview_recipe((&req).into(), &file, &settings(), None)
        .await
        .expect("the indexed copy is predictable without allocation");
    assert!(serve.shared.sessions.lock().await.is_empty());
    assert!(serve.shared.renditions.lock().await.is_empty());
    assert!(serve
        .shared
        .preparing_sessions
        .lock()
        .expect("preparation registry")
        .is_empty());
    assert!(serve
        .shared
        .session_lifecycles
        .lock()
        .expect("lifecycle registry")
        .is_empty());
    assert_eq!(serve.shared.rendition_build_count_for_test(), 0);
    assert_eq!(
        serve
            .shared
            .working_set
            .load(std::sync::atomic::Ordering::Acquire),
        0
    );
    assert_eq!(
        serve
            .shared
            .completed_cache
            .load(std::sync::atomic::Ordering::Acquire),
        0
    );

    req.kind = SessionKind::Transcode { height: 720 };
    let error = serve
        .preview_recipe((&req).into(), &file, &settings(), None)
        .await
        .expect_err("an unresolved encoded recipe must fail during negotiation");
    assert_eq!(
        crate::transcode::vod_refusal(&error)
            .expect("typed refusal")
            .0,
        "vod_recipe_unresolved"
    );
    assert!(serve.shared.sessions.lock().await.is_empty());
    assert!(serve.shared.renditions.lock().await.is_empty());
}

#[tokio::test]
async fn requests_the_vod_presentation_cannot_serve_fail_typed() {
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;

    // A caller cannot bypass the manager's frozen encoder resolution.
    let mut transcode = request("play-a", 0.0);
    transcode.kind = SessionKind::Transcode { height: 720 };
    let transcode_error = serve
        .try_create(
            &transcode,
            &file,
            &settings(),
            VodAttribution {
                user_name: "paul",
                item_title: "Fixture",
                supersession_user: "[\"user_id\",1]",
            },
            "sess-t".into(),
        )
        .await
        .expect_err("transcode VOD requires a resolved recipe");
    assert!(transcode_error.contains("vod_recipe_unresolved"));

    // A subtitle burn changes the video pipeline.
    let mut burn = request("play-a", 0.0);
    burn.subtitle_burn = Some(0);
    let burn_error = serve
        .try_create(
            &burn,
            &file,
            &settings(),
            VodAttribution {
                user_name: "paul",
                item_title: "Fixture",
                supersession_user: "[\"user_id\",1]",
            },
            "sess-s".into(),
        )
        .await
        .expect_err("burn VOD requires a resolved pixel recipe");
    assert!(burn_error.contains("vod_recipe_unresolved"));

    // No index stored for the current identity.
    let empty_store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let bare = local_serve(base.path().join("bare"), empty_store);
    let index_error = bare
        .try_create(
            &request("play-a", 0.0),
            &file,
            &settings(),
            VodAttribution {
                user_name: "paul",
                item_title: "Fixture",
                supersession_user: "[\"user_id\",1]",
            },
            "sess-n".into(),
        )
        .await
        .expect_err("an unindexed file must not change presentation");
    assert!(index_error.contains("hevc_configuration_unverified"));
}

#[tokio::test]
async fn first_play_queues_missing_source_preparation_with_discovery_off() {
    use plurx_core::store::SettingsStore as _;
    testfixtures::require_ffmpeg();
    let base = crate::test_tempdir().expect("base");
    let source = fixture_file();
    let metadata = std::fs::metadata(&source.path).expect("source metadata");
    let mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("epoch")
        .as_secs() as i64;
    let sqlite = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = sqlite
        .create_library(&plurx_core::domain::NewLibrary {
            name: "First play".to_owned(),
            kind: plurx_core::domain::LibraryKind::Movies,
            paths: Vec::new(),
            anime: false,
        })
        .await
        .expect("library");
    let item = sqlite
        .insert_item(&plurx_core::domain::NewItem {
            library_id: library.id,
            kind: plurx_core::domain::ItemKind::Movie,
            parent_id: None,
            title: "Cold source".to_owned(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let file_id = sqlite
        .upsert_file(
            item,
            &source.path.to_string_lossy(),
            metadata.len() as i64,
            mtime,
            &plurx_core::domain::ProbeResult {
                duration_ms: source.duration_ms,
                container: source.container,
                video_codec: source.video_codec,
                width: source.width,
                height: source.height,
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let file = sqlite.get_file(file_id).await.expect("read").expect("file");
    sqlite
        .put_setting(
            &plurx_core::store::background_jobs::job_pause_key(Some("analysis")),
            "true",
        )
        .await
        .expect("pause analysis discovery");
    let store: Arc<dyn Store> = sqlite.clone();
    let serve = VodServe::new_cluster(
        base.path().join("vod"),
        store,
        "node-a".to_owned(),
        base.path().join("indexes"),
        None,
        None,
    );
    let mut req = request("first-play", 0.0);
    req.file_id = file.id;
    let mut enabled = settings();
    enabled.output_preparation = crate::vodserve::OutputPreparation::Copy;
    for session in ["first", "retry"] {
        let refused = serve
            .try_create(
                &req,
                &file,
                &enabled,
                VodAttribution {
                    user_name: "viewer",
                    item_title: "Cold source",
                    supersession_user: "viewer",
                },
                session.to_owned(),
            )
            .await
            .expect_err("HEVC copy waits for verified preparation");
        assert!(
            refused.contains("hevc_configuration_unverified"),
            "{refused}"
        );
        assert!(
            refused.contains("exact copy preparation is queued"),
            "{refused}"
        );
    }
    let queued = sqlite.analysis_requests(10).await.expect("requests");
    assert_eq!(
        queued.len(),
        1,
        "repeated first play joins the same preparation"
    );
    assert_eq!(queued[0].file_id, file.id);
    assert_eq!(queued[0].target_node_id, "node-a");
    assert_eq!(queued[0].state, "queued");
    assert!(!queued[0].video_identity.is_empty());
    assert!(
        serve.shared.sessions.lock().await.is_empty(),
        "no incomplete VOD session attaches"
    );
}

#[tokio::test]
async fn unknown_and_unsafe_segment_names_answer_a_404_shape() {
    let base = crate::test_tempdir().expect("base");
    let (serve, file) = serve_on(base.path()).await;
    create(&serve, &file, "sess-a", "play-a", &settings()).await;
    let touched = *serve.shared.sessions.lock().await["sess-a"]
        .last_touch
        .lock()
        .expect("touch lock");

    for name in [
        "seg99999.m4s",  // past the plan's end
        "notes.txt",     // not a segment name at all
        "../etc/passwd", // traversal
        "seg../x.m4s",   // traversal dressed as a segment
        "seg00000.ts",   // the transcode extension is not this path's
        "seg.m4s",       // no digits
    ] {
        let publication = serve.segment("sess-a", name).await.expect("a vod session");
        match publication.result {
            Ok(None) => assert!(
                serve
                    .response_owner_is_live("sess-a", &publication.owner)
                    .await,
                "{name} must retain the exact attachment that classified its 404"
            ),
            other => panic!("{name} must be the caller's 404: {:?}", other),
        }
    }
    // A session this runtime never made is nobody's business here.
    assert!(serve.segment("sess-x", "seg00000.m4s").await.is_none());
    assert!(serve.playlist("sess-x").await.is_none());
    assert!(!serve.owns("sess-x").await);
    assert_eq!(
        *serve.shared.sessions.lock().await["sess-a"]
            .last_touch
            .lock()
            .expect("touch lock"),
        touched,
        "invalid names and indexes never renew the VOD attachment",
    );
}

#[tokio::test]
async fn status_describes_vod_without_touching_its_idle_lease() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let rendition = synthetic_rendition(base.path()).await;
    rendition.attach_reader("sess-a", 0).await;
    let touched = Instant::now();
    serve.shared.sessions.lock().await.insert(
        "sess-a".into(),
        Session {
            original_subtitle_catalog: true,
            requested_audio_index: None,
            speaker_atmos_source: None,
            vod_copy_layout: None,
            encoded_projection: None,
            adopted_reader: None,
            children: Vec::new(),
            parked_children: Vec::new(),
            #[cfg(target_os = "linux")]
            succession: None,
            root_admission: None,
            processed_reuse_scope: None,
            processed_reuse_seed: None,
            preferred_start_ms: None,
            passive_grant: None,
            rendition: Some(Arc::clone(&rendition)),
            retained_output: None,
            rendition_key: rendition.key.clone(),
            client: None,
            file: Arc::new(rendition.recipe.file.clone()),
            playback_id: "play-a".into(),
            user_name: "paul".into(),
            item_title: "Fixture".into(),
            started_unix: 1,
            target_height: 360,
            kind: request("play-a", 0.0).kind,
            supersession_user: "[\"user_id\",1]".into(),
            block_budget: Duration::from_secs(8),
            lifecycle: serve.shared.session_lifecycle("sess-a"),
            incarnation: Arc::new(()),
            last_touch: StdMutex::new(touched),
            delivery: Arc::new(crate::meter::Meter::new()),
            control: StdMutex::new(crate::playback_control::ControlState::default()),
            marker_destinations: Vec::new(),
            control_observed_at: None,
            placed_by: std::sync::OnceLock::new(),
            last_control_snapshot: None,
            control_end: None,
            control_end_snapshot: None,
            prepared_incarnation: None,
            #[cfg(target_os = "linux")]
            finite_session_slot: None,
            #[cfg(target_os = "linux")]
            finite_control_slot: None,
            terminal_cleanup: None,
            tombstone: None,
        },
    );

    // Activity inventory must not queue behind manifest-backed diagnostics,
    // enumerate planned objects, or renew this attachment's idle clock.
    let manifest_guard = rendition.manifest.lock().await;
    let inventory =
        tokio::time::timeout(Duration::from_millis(100), serve.delivery_infos_bounded(1))
            .await
            .expect("inventory does not acquire the manifest");
    assert_eq!(inventory.len(), 1);
    let observation = inventory[0].observation.as_ref().expect("VOD observations");
    assert_eq!(observation.control_demand, None);
    assert_eq!(observation.control_age_ms, None);
    assert_eq!(observation.producer_state.as_deref(), Some("absent"));
    assert!(serve.delivery_infos_bounded(0).await.is_empty());
    assert_eq!(
        *serve.shared.sessions.lock().await["sess-a"]
            .last_touch
            .lock()
            .expect("touch lock"),
        touched
    );
    drop(manifest_guard);

    let status = serve.status("sess-a").await.expect("live VOD status");
    assert_eq!(status.id, "sess-a");
    assert_eq!(status.file_id, 1);
    assert_eq!(status.encoder, "vod");
    assert_eq!(status.playlist_shape, "vod");
    assert_eq!(status.producer_state, "waiting");
    assert_eq!(status.fetched_end_ms, 0);
    assert_eq!(status.materialized_segments, 0);
    assert!(status.planned_segments > 1);
    assert_eq!(status.working_set_budget_bytes, 8 << 30);
    assert!(matches!(
        serve.segment("sess-a", "notes.txt").await,
        Some(VodPublication {
            result: Ok(None),
            ..
        })
    ));
    let (_, owner) = serve
        .playlist("sess-a")
        .await
        .expect("ours")
        .expect("playlist");
    assert_eq!(
        *serve.shared.sessions.lock().await["sess-a"]
            .last_touch
            .lock()
            .expect("touch lock"),
        touched,
        "diagnostics, lookups, and invalid objects must not keep an abandoned session alive",
    );
    assert!(serve.commit_resolved_media("sess-a", &owner, None).await);
    assert!(
        *serve.shared.sessions.lock().await["sess-a"]
            .last_touch
            .lock()
            .expect("touch lock")
            > touched,
        "only the resolved response commit renews the VOD session",
    );

    assert!(serve.end("sess-a", Terminal::Deleted).await);
    assert!(
        serve.status("sess-a").await.is_none(),
        "a tombstone is not live"
    );
    assert!(serve.status("unknown").await.is_none());
}

#[tokio::test]
async fn prepared_interval_requires_readable_contiguous_media_from_the_exact_attachment() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let rendition = synthetic_rendition(base.path()).await;
    let session_id = "prepared-interval";
    let incarnation = "prepared-owner";
    insert_control_session(&serve, session_id, Arc::clone(&rendition), Instant::now()).await;
    let owner = serve
        .hls_facts(session_id)
        .await
        .expect("attachment facts")
        .response_owner;
    assert!(
        serve
            .mark_prepared_incarnation_for_owner(session_id, &owner, incarnation, false)
            .await
    );
    let first = rendition.plan.entry(20).expect("first entry");
    let last = rendition.plan.entry(23).expect("fourth entry");
    let start_ms = (first.start_ticks * 1_000).div_ceil(u64::from(rendition.plan.timescale)) as i64;
    let end_ms = ticks_to_ms(last.end_ticks(), rendition.plan.timescale);
    let runway = PreparedVodRunway {
        serve: &serve,
        session_id,
        incarnation,
        owner,
    };
    let ready = || runway.prepare(start_ms..end_ms);
    let frontier = || async { rendition.readers.lock().await[session_id].preparation_frontier };

    {
        let mut manifest = rendition.manifest.lock().await;
        for index in [20, 23] {
            rendition
                .dir
                .materialize(&mut manifest, index, b"fixture-segment", now_ms())
                .await
                .expect("write fixture segment");
        }
    }
    rendition
        .dir
        .write_init(b"fixture-init")
        .await
        .expect("init");
    assert!(!ready().await, "an island beyond a gap supplies no runway");
    assert_eq!(frontier().await, Some(21), "prime the earliest hole without a GET");
    let position = Position {
        produced_through: Some(23),
        positioned_at: Some(24),
        seconds_per_segment: rendition.seconds_per_segment,
        ahead_held: false,
        permit_wanted: false,
        working_set: WorkingSet::default(),
    };
    {
        let readers = rendition.readers.lock().await;
        let manifest = rendition.manifest.lock().await;
        let demands = playback_demands(&serve.shared.pool, &rendition, &readers, &manifest);
        assert_eq!(decide(&manifest, &demands, position, &[]), Action::Reposition { to: 21 });
    }
    rendition.attach_reader("other-viewer", 3).await;
    let foreground = serve.shared.pool.register(
        WaitKey {
            rendition: rendition.key.clone(),
            index: 3,
        },
        "other-viewer",
    ).expect("another viewer's GET is admitted");
    {
        let readers = rendition.readers.lock().await;
        let manifest = rendition.manifest.lock().await;
        let demands = playback_demands(&serve.shared.pool, &rendition, &readers, &manifest);
        assert_eq!(
            decide(&manifest, &demands, position, &[]),
            Action::Reposition { to: 3 },
            "private preparation defers to another viewer's ordered GET",
        );
    }
    drop(foreground);

    {
        let mut manifest = rendition.manifest.lock().await;
        assert!(manifest.materialize(21, 15, now_ms()));
    }
    assert!(!ready().await, "a missing payload cannot prove readiness");
    tokio::fs::write(
        rendition.dir.path().join(segment_name(21)),
        b"fixture-segment",
    )
    .await
    .expect("write missing payload");
    assert!(!ready().await);
    assert_eq!(frontier().await, Some(22), "advance to the next unfilled entry");
    {
        let mut manifest = rendition.manifest.lock().await;
        rendition
            .dir
            .materialize(&mut manifest, 22, b"fixture-segment", now_ms())
            .await
            .expect("complete runway");
    }
    assert!(ready().await, "no client demand or reads are necessary");
    assert_eq!(frontier().await, None, "readiness retires private demand");
    tokio::fs::remove_file(rendition.dir.path().join(INIT_NAME))
        .await
        .expect("remove init");
    assert!(!ready().await, "segments require their initialization object");
    assert_eq!(frontier().await, None, "materialized media needs no producer demand");
    rendition
        .dir
        .write_init(b"fixture-init")
        .await
        .expect("restore init");

    // Simulate reattachment of the same public ID and cached rendition, even
    // if a later attachment were marked with the same durable incarnation.
    insert_control_session(&serve, session_id, Arc::clone(&rendition), Instant::now()).await;
    let replacement = serve
        .hls_facts(session_id)
        .await
        .expect("replacement facts")
        .response_owner;
    assert!(
        serve
            .mark_prepared_incarnation_for_owner(session_id, &replacement, incarnation, false)
            .await
    );
    rendition
        .readers
        .lock()
        .await
        .get_mut(session_id)
        .expect("replacement preparation reader")
        .preparation_frontier = Some(24);
    assert!(!ready().await, "readiness cannot follow a replaced owner");
    assert_eq!(frontier().await, Some(24), "old cleanup cannot clear replacement demand");
    let replacement_runway = PreparedVodRunway {
        serve: &serve,
        session_id,
        incarnation,
        owner: replacement,
    };
    assert!(replacement_runway.prepare(start_ms..end_ms).await);
    assert_eq!(frontier().await, None, "settling the current reservation clears demand");
}

async fn fill_prepared_entries(rendition: &Rendition, entries: &[u32]) {
    let mut manifest = rendition.manifest.lock().await;
    for index in entries {
        rendition
            .dir
            .materialize(&mut manifest, *index, b"fixture-segment", now_ms())
            .await
            .expect("write fixture segment");
    }
}

/// A split layout names children that are served from its projection. Until
/// that is published they answer "pending", whatever the producer has on disk.
#[tokio::test]
async fn prepared_interval_refuses_a_split_whose_children_are_not_published() {
    use crate::transcode::VodCopyLayout;
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let rendition = synthetic_rendition(base.path()).await;
    let session_id = "prepared-split";
    let incarnation = "prepared-split-owner";
    insert_control_session(&serve, session_id, Arc::clone(&rendition), Instant::now()).await;
    let owner = serve
        .hls_facts(session_id)
        .await
        .expect("attachment facts")
        .response_owner;
    assert!(
        serve
            .mark_prepared_incarnation_for_owner(session_id, &owner, incarnation, false)
            .await
    );
    rendition
        .dir
        .write_init(b"fixture-init")
        .await
        .expect("init");
    fill_prepared_entries(&rendition, &[0]).await;
    let runway = PreparedVodRunway {
        serve: &serve,
        session_id,
        incarnation,
        owner,
    };
    assert!(runway.prepare(0..500).await, "a combined playlist is ready");
    let soundtrack = plurx_core::transcode::VodSoundtrackIdentity {
        source_index: 1,
        rendition_id: "e".repeat(64),
        init_id: "c".repeat(64),
        source_copy: true,
        prepared_truehd: None,
    };
    for (layout, name) in [
        (VodCopyLayout::PendingEncodedV1, "pending_encoded"),
        (
            VodCopyLayout::EncodedSplitV1 {
                producer_id: "a".repeat(64),
                video_rendition_id: "b".repeat(64),
                video_init_id: "d".repeat(64),
                soundtrack: soundtrack.clone(),
            },
            "encoded_split",
        ),
        (
            VodCopyLayout::EncodedCompanionV1 {
                producer_id: "a".repeat(64),
                video_rendition_id: "b".repeat(64),
                video_init_id: "d".repeat(64),
                soundtrack,
            },
            "encoded_companion",
        ),
    ] {
        serve
            .shared
            .sessions
            .lock()
            .await
            .get_mut(session_id)
            .expect("prepared session")
            .vod_copy_layout = Some(layout);
        assert!(!runway.prepare(0..500).await, "{name}");
        assert_eq!(runway.layout_name().await, name);
    }
}

/// A processed projection needs a GPU encode, so this guards the wiring only:
/// the claim comes from the recipe, never from a constant.
#[test]
fn a_projected_master_takes_its_independent_segments_claim_from_the_recipe() {
    let source = include_str!("../serve/encoded_split.rs");
    assert_eq!(source.matches("independent_segments:").count(), 1);
    assert!(source.contains("encoding.segments_start_closed()"));
}

/// An independently produced soundtrack is not in the video producer's
/// segments, so the interval is ready only once both cover it.
#[tokio::test]
async fn prepared_interval_requires_every_producer_of_a_companion() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let video = synthetic_rendition(&base.path().join("video")).await;
    let audio = synthetic_rendition(&base.path().join("audio")).await;
    video.attach_reader("video-reader", 0).await;
    audio.attach_reader("audio-reader", 0).await;
    let start_ms = (video.plan.entry(20).expect("first entry").start_ticks * 1_000)
        .div_ceil(u64::from(video.plan.timescale)) as i64;
    let end_ms = ticks_to_ms(
        video.plan.entry(22).expect("last entry").end_ticks(),
        video.plan.timescale,
    );
    let interval = start_ms..end_ms;
    let delivery = Arc::new(crate::meter::Meter::new());
    let soundtrack = (Arc::clone(&audio), "audio-reader".to_owned());
    let ready = || {
        serve.prepared_producers_cover(
            &video,
            "video-reader",
            Some(&soundtrack),
            &delivery,
            &interval,
        )
    };
    let audio_frontier =
        || async { audio.readers.lock().await["audio-reader"].preparation_frontier };
    for rendition in [&video, &audio] {
        rendition
            .dir
            .write_init(b"fixture-init")
            .await
            .expect("init");
    }
    fill_prepared_entries(&audio, &[20, 22]).await;
    assert!(!ready().await);
    assert_eq!(
        video.readers.lock().await["video-reader"].preparation_frontier,
        Some(20)
    );
    assert_eq!(
        audio_frontier().await,
        Some(21),
        "both producers are driven in the same poll"
    );
    fill_prepared_entries(&video, &[20, 21, 22]).await;
    assert!(
        !ready().await,
        "complete video does not prove a soundtrack with a hole"
    );
    fill_prepared_entries(&audio, &[21]).await;
    assert!(ready().await);
    assert_eq!(audio_frontier().await, None, "readiness retires private demand");

    // A runway asked for past the film's end is whole once the film is.
    let last = video.plan.entries.len() as u32 - 1;
    let film_end = ticks_to_ms(
        video.plan.entry(last).expect("the last entry").end_ticks(),
        video.plan.timescale,
    );
    let tail_start = (video.plan.entry(last - 1).expect("tail entry").start_ticks * 1_000)
        .div_ceil(u64::from(video.plan.timescale)) as i64;
    let covers = |interval: std::ops::Range<i64>| {
        let (serve, video, delivery) = (&serve, &video, &delivery);
        async move {
            serve
                .prepared_producers_cover(video, "video-reader", None, delivery, &interval)
                .await
        }
    };
    let tail = tail_start..film_end + 7_000;
    fill_prepared_entries(&video, &[last - 1]).await;
    assert!(!covers(tail.clone()).await, "the last entry is missing");
    fill_prepared_entries(&video, &[last]).await;
    assert!(covers(tail).await);
    assert!(
        !covers(film_end + 1_000..film_end + 7_000).await,
        "nothing plays past the end"
    );
}

#[tokio::test]
async fn a_far_seek_reports_the_frontier_the_client_can_actually_fetch() {
    // The two frontiers answer different questions and a far seek pulls
    // them apart. `published_end_ms` is how much of the title exists,
    // counted from the start, and the activity page asks that. A client
    // parked past a hole asks a different one: is there anything ahead of
    // *me*. Reporting the first as the second leaves a wedged player being
    // told, correctly and uselessly, that the film begins.
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let rendition = synthetic_rendition(base.path()).await;
    rendition
        .dir
        .write_init(b"fixture-init")
        .await
        .expect("init");
    rendition.attach_reader("sess-a", 20).await;
    {
        let mut manifest = rendition.manifest.lock().await;
        assert!(manifest.len() > 23, "the fixture needs a hole to seek past");
        for index in [0, 1, 2, 3, 4, 20, 21, 22] {
            assert!(manifest.materialize(index, 1_024, 0));
        }
    }
    rendition
        .readers
        .lock()
        .await
        .get_mut("sess-a")
        .expect("reader")
        .last_served = Some(20);
    let anchor_ms = rendition
        .plan
        .entry(20)
        .map(|entry| ticks_to_ms(entry.start_ticks, rendition.timescale) + 1)
        .expect("seek entry");
    let mut control_snapshot = crate::playback_control::PlaybackDemandSnapshot::test_default(
        crate::playback_control::ClientPlatform::Apple,
    );
    control_snapshot.position_ms = anchor_ms;
    control_snapshot.buffered_from_ms = Some(anchor_ms);
    control_snapshot.buffered_through_ms = anchor_ms;
    serve.shared.sessions.lock().await.insert(
        "sess-a".into(),
        Session {
            original_subtitle_catalog: true,
            requested_audio_index: None,
            speaker_atmos_source: None,
            vod_copy_layout: None,
            encoded_projection: None,
            adopted_reader: None,
            children: Vec::new(),
            parked_children: Vec::new(),
            #[cfg(target_os = "linux")]
            succession: None,
            root_admission: None,
            processed_reuse_scope: None,
            processed_reuse_seed: None,
            preferred_start_ms: None,
            passive_grant: None,
            rendition: Some(Arc::clone(&rendition)),
            retained_output: None,
            rendition_key: rendition.key.clone(),
            client: None,
            file: Arc::new(rendition.recipe.file.clone()),
            playback_id: "play-a".into(),
            user_name: "paul".into(),
            item_title: "Fixture".into(),
            started_unix: 1,
            target_height: 360,
            kind: request("play-a", 0.0).kind,
            supersession_user: "[\"user_id\",1]".into(),
            block_budget: Duration::from_secs(8),
            lifecycle: serve.shared.session_lifecycle("sess-a"),
            incarnation: Arc::new(()),
            last_touch: StdMutex::new(Instant::now()),
            delivery: Arc::new(crate::meter::Meter::new()),
            control: StdMutex::new(crate::playback_control::ControlState::default()),
            marker_destinations: Vec::new(),
            control_observed_at: None,
            placed_by: std::sync::OnceLock::new(),
            last_control_snapshot: Some(control_snapshot),
            control_end: None,
            control_end_snapshot: None,
            prepared_incarnation: None,
            #[cfg(target_os = "linux")]
            finite_session_slot: None,
            #[cfg(target_os = "linux")]
            finite_control_slot: None,
            terminal_cleanup: None,
            tombstone: None,
        },
    );
    let end_of = |index: u32| {
        rendition
            .plan
            .entry(index)
            .map(|entry| ticks_to_ms(entry.end_ticks(), rendition.timescale))
            .expect("planned segment")
    };

    let status = serve.status("sess-a").await.expect("live VOD status");
    assert_eq!(
        status.published_end_ms,
        Some(end_of(4)),
        "the run from the start stops at the hole",
    );
    assert_eq!(
        status.ready_ahead_end_ms,
        Some(end_of(22)),
        "the run from this client's own segment does not",
    );
    assert_eq!(status.fetched_end_ms, end_of(20));
    assert_eq!(status.server_ready_state, "ready");
    assert_eq!(status.server_ready_anchor_ms, Some(anchor_ms));
    assert_eq!(status.server_ready_end_ms, Some(end_of(22)));
    assert_eq!(status.server_next_ready_start_ms, None);
    assert_eq!(status.server_next_ready_end_ms, None);
    assert_eq!(
        status.server_ready_seconds,
        Some((end_of(22) - anchor_ms) as f64 / 1_000.0)
    );
    assert!(
        status.published_end_ms < Some(status.fetched_end_ms),
        "and the title's frontier is behind this client, which is the trap",
    );

    // Fill the hole: with nothing to seek past the two answers are the
    // same, which is why this is a correction and not a second policy.
    {
        let mut manifest = rendition.manifest.lock().await;
        for index in 5..20 {
            assert!(manifest.materialize(index, 1_024, 0));
        }
    }
    let filled = serve.status("sess-a").await.expect("live VOD status");
    assert_eq!(filled.published_end_ms, filled.ready_ahead_end_ms);

    let beyond_end = end_of((rendition.plan.entries.len() - 1) as u32) + 1_000;
    {
        let mut sessions = serve.shared.sessions.lock().await;
        let snapshot = sessions
            .get_mut("sess-a")
            .and_then(|session| session.last_control_snapshot.as_mut())
            .expect("control snapshot");
        snapshot.position_ms = beyond_end;
        snapshot.buffered_from_ms = Some(beyond_end);
        snapshot.buffered_through_ms = beyond_end;
    }
    let beyond = serve.status("sess-a").await.expect("live VOD status");
    assert_eq!(beyond.server_ready_state, "missing");
    assert_eq!(beyond.server_ready_seconds, Some(0.0));
    assert_eq!(beyond.server_next_ready_start_ms, None);
    assert_eq!(beyond.server_next_ready_end_ms, None);
}

#[test]
fn shared_soundtrack_restart_uses_its_own_interval_boundary() {
    let audio = plurx_core::transcode::vod_shared_audio_plan(96_000, 160);
    assert_eq!(video_entry_at_or_before(&audio, 40), 40);
    assert_eq!(video_entry_at_or_before(&audio, 1), 1);
    assert_eq!(video_entry_at_or_before(&audio, u32::MAX), 0);
    let grid = plurx_core::transcode::VodFrameGrid::new(24_000, 1_001).expect("grid");
    let mut muxed = grid.plan(8_000, 4_000_000);
    let tail = muxed.entries.len() as u32;
    let mut entry = muxed.entries.last().expect("last video").clone();
    entry.index = tail;
    entry.kind = PlanEntryKind::AudioTail;
    muxed.entries.push(entry);
    assert_eq!(video_entry_at_or_before(&muxed, tail), tail - 1);
}

#[tokio::test]
async fn opaque_build_gates_keep_original_mutex_through_cancellation_and_prune() {
    use std::task::Poll;

    let base = crate::test_tempdir().expect("build gate fixture");
    let serve = bare_serve(base.path());
    let held = serve
        .shared
        .rendition_build_gate("original-key")
        .expect("running rendition gate directory")
        .lock_owned()
        .await;
    let queued_gate = serve
        .shared
        .rendition_build_gate("original-key")
        .expect("running rendition gate directory");
    {
        let first = queued_gate.clone().lock_owned();
        let second = queued_gate.clone().lock_owned();
        tokio::pin!(first, second);
        assert!(futures_util::poll!(first.as_mut()).is_pending());
        assert!(futures_util::poll!(second.as_mut()).is_pending());
        {
            let cancelled = queued_gate.clone().lock_owned();
            tokio::pin!(cancelled);
            assert!(futures_util::poll!(cancelled.as_mut()).is_pending());
        }
        assert!(queued_gate.clone().try_lock_owned().is_err());
        let other = serve
            .shared
            .rendition_build_gate("independent-key")
            .expect("running rendition gate directory")
            .try_lock_owned()
            .expect("another key acquires while the original remains held");
        drop(other);

        drop(held);
        let Poll::Ready(first_guard) = futures_util::poll!(first.as_mut()) else {
            panic!("the first queued waiter must acquire the original gate");
        };
        assert!(futures_util::poll!(second.as_mut()).is_pending());
        drop(first_guard);
        let Poll::Ready(second_guard) = futures_util::poll!(second.as_mut()) else {
            panic!("queued cancellation must preserve the second waiter's place");
        };
        drop(second_guard);
    }

    let held = queued_gate.clone().lock_owned().await;
    drop(queued_gate);
    serve.shared.prune_rendition_builds();
    assert_eq!(serve.shared.rendition_build_count_for_test(), 1);
    let from_guard_only = serve
        .shared
        .rendition_build_gate("original-key")
        .expect("running rendition gate directory");
    assert!(from_guard_only.clone().try_lock_owned().is_err());
    drop(held);

    let borrowed = from_guard_only.lock().await;
    assert!(serve
        .shared
        .rendition_build_gate("original-key")
        .expect("running rendition gate directory")
        .try_lock_owned()
        .is_err());
    drop(borrowed);
    let final_guard = from_guard_only
        .clone()
        .try_lock_owned()
        .expect("borrowed release unlocks the same original mutex");
    drop(from_guard_only);
    serve.shared.prune_rendition_builds();
    assert_eq!(serve.shared.rendition_build_count_for_test(), 1);
    drop(final_guard);
    serve.shared.prune_rendition_builds();
    assert_eq!(serve.shared.rendition_build_count_for_test(), 0);

    #[cfg(target_os = "linux")]
    println!(
        "BUILD_GATE_FRAME_LAYOUT {} {} {}",
        super::shared::finite_closing_frame_bytes(),
        super::shared::prepared_attempt_cleanup_frame_bytes(),
        super::finite_software::projected_driver_future_bytes(),
    );
}
