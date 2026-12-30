use super::*;

fn metrics_sample(value: i64) -> PrometheusStoreSnapshot {
    PrometheusStoreSnapshot {
        libraries: value,
        users: value,
        offline: OfflinePackageStats {
            queued: value,
            preparing: value,
            ready: value,
            failed: value,
            queued_bytes: value,
            preparing_bytes: value,
            ready_bytes: value,
            failed_bytes: value,
            active_leases: value,
            pinned_bytes: value,
        },
        watched_outbox: (value, value, value),
        background_jobs: plurx_core::store::background_jobs::BackgroundJobMetrics {
            counts: [value; plurx_core::store::background_jobs::JOB_METRIC_SLOTS],
            oldest_age_seconds: [value; plurx_core::store::background_jobs::JOB_METRIC_SLOTS],
            source_io_reservations: value,
            source_recovery_pending: value,
            legacy_pending: value,
            source_leases: [value; plurx_core::store::background_jobs::SOURCE_LEASE_KINDS.len()],
            source_readers_per_root: value,
            source_lease_schema_version: value,
        },
        analysis: plurx_core::store::AnalysisStoreMetrics {
            queue_depth: [value; plurx_core::store::ANALYSIS_QUEUE_METRIC_SLOTS],
            queue_oldest_age_seconds: [value; plurx_core::store::ANALYSIS_QUEUE_METRIC_SLOTS],
            lifecycle_counts: [value; plurx_core::store::ANALYSIS_LIFECYCLE_METRIC_SLOTS],
            marker_counts: [value; plurx_core::store::ANALYSIS_MARKER_METRIC_SLOTS],
            failed_by_code: [value; plurx_core::store::ANALYSIS_FAILURE_CODE_SLOTS],
            health: plurx_core::store::AnalysisQueueHealth {
                ready_24h: value,
                attempt_limit_24h: value,
                claimed_24h: value,
                claimable: value,
                running_past_lease: value,
                last_ready_at_ms: value,
                waiting: value,
                incompatible: value,
                eligible: value,
                oldest_queued_at_ms: value,
            },
        },
    }
}

#[test]
fn store_metrics_cache_distinguishes_absent_stale_and_failed_samples() {
    let cache = StoreMetricsCache::default();
    assert_eq!(
        cache.snapshot_at(0),
        StoreMetricsView {
            sample: None,
            age_seconds: None,
            valid: false,
            errors: 0,
            queue_health: None,
        }
    );

    cache.record_error();
    assert_eq!(cache.snapshot_at(30).sample, None);
    assert_eq!(cache.snapshot_at(30).errors, 1);

    let complete = metrics_sample(7);
    cache.publish_at(complete, 40);
    assert_eq!(
        cache.snapshot_at(41),
        StoreMetricsView {
            sample: Some(complete),
            age_seconds: Some(1),
            valid: true,
            errors: 1,
            // Every figure is the same number here, so as many jobs
            // exhausted their retry budget as were claimed at all: over
            // budget by any reading, and `degraded` says so without
            // needing a single claim watched from this process.
            queue_health: Some(AnalysisQueueHealthReport {
                health: complete.analysis.health,
                claims_since_start: 0,
                lease_losses_since_start: 0,
                verdict: plurx_core::store::AnalysisQueueVerdict::Degraded,
            }),
        }
    );

    cache.record_error();
    let stale = cache.snapshot_at(40 + STORE_METRICS_FRESHNESS_SECS + 1);
    assert_eq!(stale.sample, Some(complete));
    assert_eq!(stale.age_seconds, Some(STORE_METRICS_FRESHNESS_SECS + 1));
    assert!(!stale.valid);
    assert_eq!(stale.errors, 2);
}

#[test]
fn store_metrics_cache_never_exposes_a_torn_complete_sample() {
    let cache = StoreMetricsCache::default();
    cache.publish_at(metrics_sample(1), 0);
    let writer = cache.clone();
    let handle = std::thread::spawn(move || {
        for ordinal in 0..10_000 {
            writer.publish_at(metrics_sample(if ordinal % 2 == 0 { 2 } else { 3 }), 0);
        }
    });
    for _ in 0..10_000 {
        let sample = cache
            .snapshot_at(0)
            .sample
            .expect("the initial complete sample remains present");
        let expected = sample.libraries;
        assert_eq!(sample, metrics_sample(expected));
    }
    handle.join().expect("join metrics publisher");
}
