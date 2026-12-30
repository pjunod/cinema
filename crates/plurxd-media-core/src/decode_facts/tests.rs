use super::*;
use plurx_core::process::fixed_probe::fixtures::build_static_probe;
use std::time::Duration;

const TEST_FACT_WORK: crate::process_control::ChildWork =
    crate::process_control::ChildWork::background("decode-fact test probe");

fn isolated(source: Arc<std::fs::File>) -> DecodeFactSource {
    new_source(
        source,
        Arc::new(tokio::sync::Semaphore::new(1)),
        TEST_FACT_WORK,
    )
}

#[tokio::test]
async fn native_probe_lease_requires_a_positive_join_after_entry() {
    let (_store, _job, active) = crate::background_jobs::tests::active().await;
    let budget = active.fence().source_budget();
    let scratch = crate::test_tempdir().expect("create native lease fixture directory");
    let path = scratch.path().join("held-probe.bin");
    std::fs::write(&path, b"held probe").expect("write native lease fixture");
    let source = Arc::new(std::fs::File::open(path).expect("open native lease fixture"));
    let permission = crate::background_jobs::budgeted(Arc::clone(&budget), async {
        source_reads::ReadPermission::for_source(source).await
    })
    .await
    .expect("prepare probe permission")
    .expect("background lease permission");
    let reserve = || {
        permission
            .raw_retirement()
            .expect("native retirement")
            .expect("background lease")
    };

    drop(reserve());
    assert!(
        budget.native_probes_joined(),
        "a probe that never entered holds no native reader"
    );

    let joined = reserve();
    joined.declare_spawn(&mut || {});
    assert!(!budget.native_probes_joined());
    joined.joined();
    assert!(budget.native_probes_joined());

    let unresolved = reserve();
    unresolved.declare_spawn(&mut || {});
    drop(unresolved);
    assert!(
        !budget.native_probes_joined(),
        "a missing join must survive waiter drop"
    );
    assert!(budget.cancellation().is_cancelled());
    active.finish().await;
}

#[tokio::test]
async fn strict_native_listener_accounts_alias_seek_and_scalar_reads_and_denies_bypasses() {
    use plurx_core::store::background_jobs_resources::BackgroundSourceServiceGrant;

    let root = crate::test_tempdir().expect("create strict source test directory");
    for mode in 20..=23 {
        let (_store, _job, active) = crate::background_jobs::tests::active().await;
        let budget = active.fence().source_budget();
        let probe = root.path().join(format!("strict-reader-{mode}"));
        build_static_probe(&probe, mode);
        let identity =
            DecodeProbeIdentity::discover(probe.to_str().expect("temporary probe path is UTF-8"))
                .await
                .expect("discover strict native reader probe");
        let media = root.path().join(format!("source-{mode}.bin"));
        std::fs::write(&media, b"production-bound source").expect("write strict source fixture");
        let source = Arc::new(std::fs::File::open(media).expect("open strict source fixture"));
        // Allocated receipts end on a five-second wall-clock boundary and the
        // total below covers one receipt, so hold a single one for every read.
        let now = crate::clock::clock_ms();
        budget
            .install_test_service_grant(BackgroundSourceServiceGrant {
                receipt_id: uuid::Uuid::new_v4().to_string(),
                epoch_id: now / 5000,
                expires_at_ms: now + 60_000,
                byte_allowance: None,
                resource_keys: vec!["source_io".into()],
            })
            .await;
        let facts = crate::background_jobs::budgeted(Arc::clone(&budget), async {
            DecodeFactCache::new()
                .get_or_probe(
                    &identity,
                    isolated(source),
                    None,
                    ProbeStreamSelection::Absolute(4),
                    Duration::from_secs(5),
                    None,
                )
                .await
        })
        .await;
        if mode == 21 || mode == 22 {
            let error = facts.expect_err("read refusal cannot become codec evidence");
            assert!(matches!(error, DecodeFactError::SourceService(_)));
            assert_eq!(
                error.fallback_reason(),
                DecodePlanFallbackReason::IdentityIo
            );
        } else {
            assert_eq!(
                facts
                    .expect("supported strict reader returns codec facts")
                    .codec(),
                Some("h264")
            );
        }
        let charged = budget.current_reserved_test_bytes().await;
        match mode {
            20 => assert_eq!(
                charged,
                Some(5),
                "dup, reopen, pread and seek aliases all spend service"
            ),
            21 | 22 => assert_eq!(
                charged, None,
                "refused scalar/vector/mmap/copy operations issue no source read"
            ),
            23 => assert_eq!(
                charged,
                Some(1048576 + 32768),
                "short/EOF reads never refund the full immutable request"
            ),
            _ => unreachable!(),
        }
        active.finish().await;
    }
}

#[cfg(target_os = "linux")]
async fn strict_quota_stopped_thread_fixture(retain_daemon_activity: bool) {
    use plurx_core::{
        process::bounded, store::background_jobs_resources::BackgroundSourceServiceGrant,
    };
    let (_store, _job, active) = crate::background_jobs::tests::active().await;
    let budget = active.fence().source_budget();
    let now = crate::clock::clock_ms();
    budget
        .install_test_service_grant(BackgroundSourceServiceGrant {
            receipt_id: uuid::Uuid::new_v4().to_string(),
            epoch_id: now / 5000,
            expires_at_ms: now + 60_000,
            byte_allowance: Some(0),
            resource_keys: vec!["source_io".into()],
        })
        .await;
    let root = crate::test_tempdir().expect("create strict source test directory");
    let probe = root.path().join("quota-blocked-threaded-parser");
    build_static_probe(&probe, 24);
    let identity =
        DecodeProbeIdentity::discover(probe.to_str().expect("temporary quota probe path is UTF-8"))
            .await
            .expect("discover strict quota probe");
    let media = root.path().join("source.bin");
    std::fs::write(&media, b"production-bound source").expect("write strict source fixture");
    let source = Arc::new(std::fs::File::open(media).expect("open strict source fixture"));
    let control = bounded::SourcePauseController::new(Duration::from_secs(10));
    let cancel = tokio_util::sync::CancellationToken::new();
    let activity = if retain_daemon_activity {
        Some(
            control
                .enlist(&cancel)
                .await
                .expect("register daemon source activity"),
        )
    } else {
        None
    };
    let task = tokio::spawn({
        let budget = Arc::clone(&budget);
        let control = control.clone();
        let cancel = cancel.clone();
        async move {
            bounded::pausable(
                control,
                crate::background_jobs::budgeted(budget, async {
                    DecodeFactCache::new()
                        .get_or_probe(
                            &identity,
                            isolated(source),
                            None,
                            ProbeStreamSelection::Absolute(4),
                            Duration::from_secs(8),
                            Some(&cancel),
                        )
                        .await
                }),
            )
            .await
        }
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while budget.pacing_waiters() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("actual native broker is waiting for finite quota");
    control.request_pause();
    if let Some(activity) = activity {
        control.wait_active_budget(Duration::from_millis(350)).await;
        assert_eq!(control.observation().phase,bounded::SourcePausePhase::Stopping,
            "a retained daemon read prevents aggregate paused-time credit despite stopped native threads");
        drop(activity);
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        while control.observation().phase != bounded::SourcePausePhase::Paused {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("every actual parser thread and daemon read acknowledged stopped");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        !task.is_finished(),
        "verified quota hold must preserve the same parser operation"
    );
    let stopped_cancel = tokio::time::Instant::now();
    cancel.cancel();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("stopped parser cancellation settles within three seconds")
            .expect("stopped parser task joins without panic"),
        Err(DecodeFactError::Cancelled)
    );
    assert!(
        stopped_cancel.elapsed() < Duration::from_secs(3),
        "cancel must join stopped group and wake the existing broker quota callback"
    );
    assert_eq!(
        budget.pacing_waiters(),
        0,
        "no detached callback retains a budget future"
    );
    active.finish().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn strict_native_quota_cancellation_joins_all_stopped_threads_and_broker() {
    strict_quota_stopped_thread_fixture(false).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn strict_native_group_hold_never_excludes_outstanding_daemon_read_time() {
    strict_quota_stopped_thread_fixture(true).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires exact packaged static parser PLURX_TEST_STRICT_FFPROBE and generated PLURX_TEST_STRICT_MEDIA"]
async fn packaged_static_ffprobe_uses_supported_bounded_source_read_syscalls() {
    let probe =
        std::env::var("PLURX_TEST_STRICT_FFPROBE").expect("supply packaged static parser artifact");
    // Existing discovery validates static ELF, immutable executable snapshot,
    // exact build digest and fresh bounded -version before collection.
    let identity = DecodeProbeIdentity::discover(&probe)
        .await
        .expect("qualify exact packaged parser identity");
    let media = std::path::PathBuf::from(
        std::env::var_os("PLURX_TEST_STRICT_MEDIA").expect("generated qualification media"),
    );
    let (_store, _job, active) = crate::background_jobs::tests::active().await;
    let budget = active.fence().source_budget();
    let source = Arc::new(
        plurx_core::fs_secure::open_read_nofollow(&media)
            .await
            .expect("open packaged source without following symlinks")
            .into_std()
            .await,
    );
    let facts = crate::background_jobs::budgeted(Arc::clone(&budget), async {
        DecodeFactCache::new()
            .get_or_probe(
                &identity,
                isolated(source),
                None,
                ProbeStreamSelection::FirstPlayable,
                Duration::from_secs(10),
                None,
            )
            .await
    })
    .await
    .expect("real packaged parser needs only permitted scalar reads and anonymous allocation");
    assert!(facts.codec().is_some());
    assert!(
        budget.current_reserved_test_bytes().await.unwrap_or(0) > 0,
        "actual parser source reads must enter shared service accounting"
    );
    active.finish().await;
}
