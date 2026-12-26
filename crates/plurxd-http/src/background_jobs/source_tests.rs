//! Daemon integration tests for the admission crate's shared source budget.

mod tests {
    use plurx_core::store::background_jobs_resources::BackgroundSourceServiceGrant;
    #[cfg(target_os = "linux")]
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    #[cfg(target_os = "linux")]
    use tokio_util::sync::CancellationToken;

    #[cfg(target_os = "linux")]
    #[derive(Clone, Copy, Debug)]
    struct QuotaChildTiming {
        completed: Duration,
        elapsed: Duration,
        credited: Duration,
        active_elapsed: Duration,
        active_credited: Duration,
        active_charged: Duration,
        used_elapsed: Duration,
        used_credited: Duration,
        used_charged: Duration,
    }
    /// The child's active allowance, and a hold no allowance could outlive.
    #[cfg(target_os = "linux")]
    const ACTIVE_BUDGET: Duration = Duration::from_millis(1200);
    #[cfg(target_os = "linux")]
    const HOLD: Duration = Duration::from_secs(2);

    /// Wait for a fact about the real child. While this blocking task runs,
    /// Tokio does not auto-advance the paused clock, so however long the
    /// machine takes costs the child no active budget.
    #[cfg(target_os = "linux")]
    async fn observe_child<T: Send + 'static>(
        what: &'static str,
        mut observed: impl FnMut() -> Option<T> + Send + 'static,
    ) -> T {
        tokio::task::spawn_blocking(move || {
            // Bounds a hang only: the job's own lease is 30 s of wall time.
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            loop {
                if let Some(value) = observed() {
                    return value;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "never observed {what}"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        })
        .await
        .expect("child observation")
    }

    /// Drive the real pause owner and a real child on a paused Tokio clock.
    ///
    /// The clock advances only when the runtime is idle with no blocking work,
    /// so Store calls and `/proc` scans are free however loaded the machine
    /// is. The kernel starting, stopping and killing the child is invisible to
    /// Tokio, so `observe_child` holds the clock across each. The hold ends when
    /// enough credit has been observed, not when a wall-clock receipt expires.
    #[cfg(target_os = "linux")]
    async fn quota_held_scanner(retain_read_activity: bool) -> (Duration, QuotaChildTiming) {
        use plurx_core::{
            process::bounded,
            transcode::{EncoderCaps, Pipeline},
        };
        let (store, _job, active) = crate::background_jobs::tests::active().await;
        let fence = active.fence();
        let budget = fence.source_budget();
        let directory = crate::test_tempdir().expect("create source test temp directory");
        let manager = crate::transcode::TranscodeManager::new(
            store,
            directory.path().into(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let admission = Arc::new(
            manager
                .admit_fragment(1)
                .await
                .expect("admit quota-pacing probe"),
        );
        let cancel = CancellationToken::new();
        let shutdown = CancellationToken::new();
        let pid_file = directory.path().join("child.pid");
        tokio::time::pause();
        let started = tokio::time::Instant::now();
        let child_finished = Arc::new(Mutex::new(None));
        let finished = Arc::clone(&child_finished);
        let result = tokio::time::timeout(
            Duration::from_secs(12),
            crate::source_probe::run_source_admitted_probe(
                &manager,
                &admission,
                &cancel,
                &shutdown,
                None,
                &fence,
                || async { true },
                async {
                    let control =
                        bounded::source_pause_controller().expect("create source pause controller");
                    // This is the exact guard held by an outstanding daemon AVIO
                    // worker. Retaining it forbids aggregate stopped proof even
                    // when the child's own threads have accepted SIGSTOP.
                    let activity = if retain_read_activity {
                        Some(
                            control
                                .enlist(&cancel)
                                .await
                                .expect("register outstanding daemon source read"),
                        )
                    } else {
                        None
                    };
                    let child = async {
                        let child_started = tokio::time::Instant::now();
                        let credited_before = control.paused_duration();
                        let result = bounded::output(
                            "/bin/sh",
                            &[
                                "-c",
                                "echo $$ > \"$1\"; exec sleep 60",
                                "quota-held-child",
                                pid_file.to_str().expect("UTF-8 child pid path"),
                            ],
                            ACTIVE_BUDGET,
                            1024,
                            plurx_core::process::ChildWork::background(
                                "quota-held scanner regression",
                            ),
                        )
                        .await;
                        let observations = control.test_child_active_timeouts();
                        let [timeout] = observations.as_slice() else {
                            panic!(
                                "one actual child active deadline before reap: {observations:?}"
                            );
                        };
                        assert_eq!(
                            timeout.child_id,
                            u64::from(retain_read_activity),
                            "exact scoped child: {timeout:?}"
                        );
                        assert!(timeout.process_id > 0, "{timeout:?}");
                        assert_eq!(timeout.active_budget, ACTIVE_BUDGET, "{timeout:?}");
                        *finished.lock().expect("lock child completion timestamp") =
                            Some(QuotaChildTiming {
                                completed: started.elapsed(),
                                elapsed: child_started.elapsed(),
                                credited: control.paused_duration().saturating_sub(credited_before),
                                active_elapsed: timeout.elapsed,
                                active_credited: timeout.credited,
                                active_charged: timeout.charged,
                                used_elapsed: timeout.used_elapsed,
                                used_credited: timeout.used_credited,
                                used_charged: timeout.used_charged,
                            });
                        result
                    };
                    let allowance = async {
                        // Start the finite hold with the read, after fragment
                        // admission and the initial source-authority check.
                        // `release` ends the hold; this receipt's wall-clock
                        // expiry is out of reach.
                        budget
                            .install_test_service_grant_with(|| {
                                let now = crate::clock::clock_ms();
                                BackgroundSourceServiceGrant {
                                    receipt_id: uuid::Uuid::new_v4().to_string(),
                                    epoch_id: now / 5000,
                                    expires_at_ms: now + 3_600_000,
                                    byte_allowance: Some(0),
                                    resource_keys: vec!["source_io".into()],
                                }
                            })
                            .await;
                        budget.allowance(1).await
                    };
                    let release = async {
                        let expired = || !control.test_child_active_timeouts().is_empty();
                        let pid_path = pid_file.clone();
                        let pid = observe_child("the child's pid", move || {
                            let text = std::fs::read_to_string(&pid_path).ok()?;
                            text.strip_suffix('\n')?.parse::<u32>().ok()
                        })
                        .await;
                        while control.observation().phase == bounded::SourcePausePhase::Running
                            && !expired()
                        {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        assert_ne!(
                            control.observation().phase,
                            bounded::SourcePausePhase::Running,
                            "the owner never asked the paced child to stop"
                        );
                        observe_child("the child stopped", move || {
                            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
                            let (_, state) = stat.rsplit_once(") ")?;
                            state.starts_with('T').then_some(())
                        })
                        .await;
                        while control.paused_duration() < HOLD && !expired() {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        budget.invalidate_grant();
                        while !expired() {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        observe_child("the child reaped", move || {
                            let gone = !std::path::Path::new(&format!("/proc/{pid}")).exists();
                            gone.then_some(())
                        })
                        .await;
                    };
                    let (child, allowance, ()) = tokio::join!(child, allowance, release);
                    drop(activity);
                    allowance.expect("source allowance resolves after the quota hold");
                    child
                },
            ),
        )
        .await
        .expect("bounded source probe finishes at its deadline");
        let elapsed = started.elapsed();
        assert_eq!(
            result
                .expect_err("probe must stop after its child deadline")
                .kind(),
            std::io::ErrorKind::TimedOut
        );
        let child_finished = child_finished
            .lock()
            .expect("lock child completion timestamp")
            .expect("child completion is recorded before probe returns");
        assert_eq!(budget.pacing_waiters(), 0);
        let acks = budget.test_pause_acks();
        if !retain_read_activity {
            let first = acks.first().expect("actual verified-stop Store pause ACK");
            assert!(first.revision > 0, "{first:?}");
            assert_eq!(first.phase, bounded::SourcePausePhase::Paused, "{first:?}");
            // The ACK may precede a finite waiter during a pressure hold;
            // the real controller still requires a live waiter for credit.
            assert_eq!(
                first.credited_before_ack,
                Duration::ZERO,
                "credit before first Store ACK: {first:?}; quota_waiters_at_ack={}",
                first.quota_waiters
            );
            assert!(
                child_finished.active_credited >= HOLD,
                "no confirmed finite hold past the active budget: {child_finished:?}; ACKs={acks:?}"
            );
        } else {
            assert_eq!(
                child_finished.active_credited,
                Duration::ZERO,
                "live daemon read cannot earn aggregate credit: {child_finished:?}; ACKs={acks:?}"
            );
        }
        active.finish().await;
        (elapsed, child_finished)
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn finite_quota_held_scanner_preserves_active_budget_after_verified_stop() {
        let (elapsed, child_finished) = quota_held_scanner(false).await;
        assert!(
            child_finished.active_charged >= ACTIVE_BUDGET,
            "actual run_group timeout must retain 1200ms charged active allowance before kill/reap: total={elapsed:?}, child={child_finished:?}"
        );
        assert_eq!(
            child_finished.used_charged,
            child_finished
                .used_elapsed
                .saturating_sub(child_finished.used_credited),
            "used-decision diagnostic, separate from actual pre-error clock: {child_finished:?}"
        );
        assert_eq!(
            child_finished.active_charged,
            child_finished
                .active_elapsed
                .saturating_sub(child_finished.active_credited),
            "actual internal timer observation: {child_finished:?}"
        );
        assert!(
            child_finished.elapsed >= child_finished.active_elapsed,
            "output contains the actual child wait: {child_finished:?}"
        );
        assert!(
            child_finished.credited >= child_finished.active_credited,
            "output credit contains child credit: {child_finished:?}"
        );
        assert!(
            elapsed >= child_finished.completed,
            "total={elapsed:?}, child={child_finished:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn outstanding_daemon_read_still_spends_active_budget_despite_quota_hold() {
        let (_elapsed, child_finished) = quota_held_scanner(true).await;
        assert!(
            child_finished.completed < Duration::from_millis(2400),
            "a live daemon read is not aggregate source quiescence: {child_finished:?}"
        );
    }

    /// The held-scanner tests end their hold themselves; a real receipt ends by
    /// expiring, and its waiter must then claim the next one.
    #[tokio::test]
    async fn an_exhausted_receipt_releases_its_waiter_when_it_expires() {
        let (_store, _job, active) = crate::background_jobs::tests::active().await;
        let budget = active.fence().source_budget();
        let expires_at_ms = std::sync::atomic::AtomicI64::new(0);
        budget
            .install_test_service_grant_with(|| {
                let now = crate::clock::clock_ms();
                expires_at_ms.store(now + 300, std::sync::atomic::Ordering::Relaxed);
                BackgroundSourceServiceGrant {
                    receipt_id: uuid::Uuid::new_v4().to_string(),
                    epoch_id: now / 5000,
                    expires_at_ms: now + 300,
                    byte_allowance: Some(0),
                    resource_keys: vec!["source_io".into()],
                }
            })
            .await;
        // Bounds a hang only: the job's own lease is 30 s of wall time.
        let granted = tokio::time::timeout(Duration::from_secs(30), budget.allowance(1))
            .await
            .expect("an expired receipt must release its waiter")
            .expect("the next receipt grants the byte");
        assert_eq!(granted, 1);
        assert!(
            crate::clock::clock_ms() >= expires_at_ms.load(std::sync::atomic::Ordering::Relaxed),
            "an exhausted receipt served a byte before it expired"
        );
        assert_eq!(budget.pacing_waiters(), 0);
        active.finish().await;
    }

    #[tokio::test]
    async fn source_bridges_share_actual_byte_service_and_keep_cloned_descriptor_ranges_independent(
    ) {
        let (_store, _job, active) = crate::background_jobs::tests::active().await;
        let budget = active.fence().source_budget();
        let now = crate::clock::clock_ms();
        // Inject only the allocator's issued receipt. Core Store tests cover
        // allocation/conjunction; this case exercises the real HTTP and file
        // hooks. A generous fixture expiry isolates byte limits from timing.
        budget
            .install_test_service_grant(BackgroundSourceServiceGrant {
                receipt_id: uuid::Uuid::new_v4().to_string(),
                epoch_id: now / 5000,
                expires_at_ms: now + 60_000,
                byte_allowance: Some(4096),
                resource_keys: vec!["source_io".into()],
            })
            .await;
        let directory = tempfile::tempdir().expect("source bridge fixture");
        let path = directory.path().join("positioned.bin");
        let bytes: Vec<u8> = (0..8192).map(|index| ((index / 2048) * 53) as u8).collect();
        tokio::fs::write(&path, &bytes)
            .await
            .expect("source fixture");
        let held = std::fs::File::open(&path).expect("held source");
        let a = crate::source_input::SourceInput::open_background_held(
            crate::fragment_index_cluster::SourceFence::clone_current_held(&held)
                .expect("first capability"),
            "application/octet-stream",
            budget.clone(),
        )
        .await
        .expect("first bridge");
        let b = crate::source_input::SourceInput::open_background_held(
            crate::fragment_index_cluster::SourceFence::clone_current_held(&held)
                .expect("same open description"),
            "application/octet-stream",
            budget.clone(),
        )
        .await
        .expect("second bridge");
        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("loopback client");
        async fn range(client: &reqwest::Client, url: &str, from: u64) -> Vec<u8> {
            client
                .get(url)
                .header(
                    reqwest::header::RANGE,
                    format!("bytes={from}-{}", from + 2047),
                )
                .send()
                .await
                .expect("range request")
                .error_for_status()
                .expect("range status")
                .bytes()
                .await
                .expect("range body")
                .to_vec()
        }
        let (first, second) =
            tokio::join!(range(&client, a.url(), 0), range(&client, b.url(), 4096));
        assert_eq!(first, &bytes[..2048]);
        assert_eq!(second, &bytes[4096..6144]);
        let response = client
            .get(a.url())
            .header(reqwest::header::RANGE, "bytes=0-0")
            .send()
            .await
            .expect("exhausted request headers");
        {
            let body = response.bytes();
            tokio::pin!(body);
            assert!(
                tokio::time::timeout(Duration::from_millis(100), &mut body)
                    .await
                    .is_err(),
                "two helpers spent the one 4096-byte receipt; neither may start an extra source byte"
            );
        }
        a.close_and_wait().await.expect("first source cleanup");
        b.close_and_wait().await.expect("second source cleanup");
        active.finish().await;
    }
}
