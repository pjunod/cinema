//! Snapshot recovery budgets and process-local Store metrics.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use plurx_core::domain::OfflinePackageStats;
use plurx_core::error::StoreError;
use plurx_core::store::{LiveAnalysisEngines, PrometheusStoreSnapshot, Store};

/// What this node has budgeted for one Raft snapshot recovery.
///
/// These live in `[cluster]` config and are consumed only when the Hiqlite
/// node is built, so nothing in the admin surface could report them. The
/// Developer readiness route needs to say what they actually are — an
/// operator asked whether the budgets fit their deployment cannot answer that
/// from a document listing the defaults.
///
/// `cluster.trusted_network` was carried here in a first draft and removed:
/// nothing in the daemon reads it, so printing it beside a row about keeping
/// the transport off the public Internet would have implied a boundary the
/// process is not holding.
#[derive(Clone, Debug, Default)]
pub struct SnapshotRecoveryBudgets {
    pub chunk_secs: u64,
    pub transfer_secs: u64,
    pub install_secs: u64,
}

const STORE_METRICS_FRESHNESS_SECS: u64 = 120;

struct StoreMetricsAtomics {
    sequence: AtomicU64,
    published: AtomicBool,
    sampled_elapsed: AtomicU64,
    errors: AtomicU64,
    libraries: AtomicI64,
    users: AtomicI64,
    queued: AtomicI64,
    preparing: AtomicI64,
    ready: AtomicI64,
    failed: AtomicI64,
    queued_bytes: AtomicI64,
    preparing_bytes: AtomicI64,
    ready_bytes: AtomicI64,
    failed_bytes: AtomicI64,
    active_leases: AtomicI64,
    pinned_bytes: AtomicI64,
    outbox_pending: AtomicI64,
    outbox_ok: AtomicI64,
    outbox_failed: AtomicI64,
    background_job_counts: [AtomicI64; plurx_core::store::background_jobs::JOB_METRIC_SLOTS],
    background_job_oldest_age: [AtomicI64; plurx_core::store::background_jobs::JOB_METRIC_SLOTS],
    background_source_io: AtomicI64,
    background_source_recovery: AtomicI64,
    background_legacy_pending: AtomicI64,
    source_leases: [AtomicI64; plurx_core::store::background_jobs::SOURCE_LEASE_KINDS.len()],
    source_readers_per_root: AtomicI64,
    source_lease_schema_version: AtomicI64,
    analysis_queue_depth: [AtomicI64; plurx_core::store::ANALYSIS_QUEUE_METRIC_SLOTS],
    analysis_queue_oldest_age_seconds: [AtomicI64; plurx_core::store::ANALYSIS_QUEUE_METRIC_SLOTS],
    analysis_lifecycle_counts: [AtomicI64; plurx_core::store::ANALYSIS_LIFECYCLE_METRIC_SLOTS],
    analysis_marker_counts: [AtomicI64; plurx_core::store::ANALYSIS_MARKER_METRIC_SLOTS],
    analysis_ready_24h: AtomicI64,
    analysis_attempt_limit_24h: AtomicI64,
    analysis_claimed_24h: AtomicI64,
    analysis_claimable: AtomicI64,
    analysis_running_past_lease: AtomicI64,
    analysis_last_ready_at_ms: AtomicI64,
    /// `[waiting, incompatible, eligible, oldest_queued_at_ms]` of the
    /// pre-worker request half of the queue health.
    analysis_request_health: [AtomicI64; 4],
    analysis_failed_by_code: [AtomicI64; plurx_core::store::ANALYSIS_FAILURE_CODE_SLOTS],
    /// The cumulative counters as this process first saw them. The store's own
    /// are cumulative since the schema landed, and a queue that built 12,000
    /// artifacts last month and nothing since looks identical to a healthy one
    /// through those. The delta is what says whether it works now.
    analysis_baseline_claims: AtomicI64,
    analysis_baseline_lease_losses: AtomicI64,
    analysis_baseline_seen: AtomicBool,
    /// Consecutive samples with a row `running` past its lease. One is a sweep
    /// that has not run yet; two is a queue that is not sweeping.
    analysis_running_past_lease_samples: AtomicU32,
}

impl Default for StoreMetricsAtomics {
    fn default() -> Self {
        Self {
            sequence: AtomicU64::new(0),
            published: AtomicBool::new(false),
            sampled_elapsed: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            libraries: AtomicI64::new(0),
            users: AtomicI64::new(0),
            queued: AtomicI64::new(0),
            preparing: AtomicI64::new(0),
            ready: AtomicI64::new(0),
            failed: AtomicI64::new(0),
            queued_bytes: AtomicI64::new(0),
            preparing_bytes: AtomicI64::new(0),
            ready_bytes: AtomicI64::new(0),
            failed_bytes: AtomicI64::new(0),
            active_leases: AtomicI64::new(0),
            pinned_bytes: AtomicI64::new(0),
            outbox_pending: AtomicI64::new(0),
            outbox_ok: AtomicI64::new(0),
            outbox_failed: AtomicI64::new(0),
            background_job_counts: std::array::from_fn(|_| AtomicI64::new(0)),
            background_job_oldest_age: std::array::from_fn(|_| AtomicI64::new(0)),
            background_source_io: AtomicI64::new(0),
            background_source_recovery: AtomicI64::new(0),
            background_legacy_pending: AtomicI64::new(0),
            source_leases: std::array::from_fn(|_| AtomicI64::new(0)),
            source_readers_per_root: AtomicI64::new(0),
            source_lease_schema_version: AtomicI64::new(0),
            analysis_queue_depth: std::array::from_fn(|_| AtomicI64::new(0)),
            analysis_queue_oldest_age_seconds: std::array::from_fn(|_| AtomicI64::new(0)),
            analysis_lifecycle_counts: std::array::from_fn(|_| AtomicI64::new(0)),
            analysis_marker_counts: std::array::from_fn(|_| AtomicI64::new(0)),
            analysis_ready_24h: AtomicI64::new(0),
            analysis_attempt_limit_24h: AtomicI64::new(0),
            analysis_claimed_24h: AtomicI64::new(0),
            analysis_claimable: AtomicI64::new(0),
            analysis_running_past_lease: AtomicI64::new(0),
            analysis_last_ready_at_ms: AtomicI64::new(0),
            analysis_request_health: std::array::from_fn(|_| AtomicI64::new(0)),
            analysis_failed_by_code: std::array::from_fn(|_| AtomicI64::new(0)),
            analysis_baseline_claims: AtomicI64::new(0),
            analysis_baseline_lease_losses: AtomicI64::new(0),
            analysis_baseline_seen: AtomicBool::new(false),
            analysis_running_past_lease_samples: AtomicU32::new(0),
        }
    }
}

/// Sum every lifecycle counter for one event, across its typed reasons.
fn lifecycle_total(analysis: &plurx_core::store::AnalysisStoreMetrics, event: &str) -> i64 {
    plurx_core::store::ANALYSIS_LIFECYCLE_METRICS
        .iter()
        .enumerate()
        .filter(|(_, (name, _))| *name == event)
        .map(|(slot, _)| analysis.lifecycle_counts[slot])
        .sum()
}

/// What the queue has produced, and what this process has watched it do.
///
/// The two `since_start` figures are deltas against the first sample this
/// process took, so they reset on restart — which the field names say, because
/// an operator reading "0 claims" needs to know whether that means the queue
/// is quiet or the daemon is new.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnalysisQueueHealthReport {
    pub health: plurx_core::store::AnalysisQueueHealth,
    pub claims_since_start: i64,
    pub lease_losses_since_start: i64,
    pub verdict: plurx_core::store::AnalysisQueueVerdict,
}

/// Lock-free view consumed by the Prometheus handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreMetricsView {
    pub sample: Option<PrometheusStoreSnapshot>,
    pub age_seconds: Option<u64>,
    pub valid: bool,
    pub errors: u64,
    /// Absent until the first sample lands: a verdict with nothing behind it
    /// would read as `idle`, which is a claim, not an absence.
    pub queue_health: Option<AnalysisQueueHealthReport>,
}

/// Last complete Store-backed sample used by the Prometheus handler.
///
/// A single-writer sequence protects atomic publication without putting a
/// mutex on a runtime thread. Scrapes see the complete preceding or complete
/// next sample, never a mixture of both.
#[derive(Clone)]
pub struct StoreMetricsCache {
    inner: Arc<StoreMetricsAtomics>,
    started_at: Instant,
}

impl Default for StoreMetricsCache {
    fn default() -> Self {
        Self {
            inner: Arc::new(StoreMetricsAtomics::default()),
            started_at: Instant::now(),
        }
    }
}

impl StoreMetricsCache {
    /// Read and publish one complete Store sample. On failure, retain the
    /// previous sample and count the failed refresh.
    pub async fn refresh(
        &self,
        store: &dyn Store,
        node_id: &str,
        sampled_at_unix_seconds: i64,
        live: Option<&LiveAnalysisEngines>,
    ) -> Result<(), StoreError> {
        match store
            .prometheus_store_snapshot_with(node_id, sampled_at_unix_seconds, live)
            .await
        {
            Ok(snapshot) => {
                self.publish(snapshot);
                Ok(())
            }
            Err(error) => {
                self.record_error();
                Err(error)
            }
        }
    }

    #[must_use]
    pub fn snapshot(&self) -> StoreMetricsView {
        self.snapshot_at(self.started_at.elapsed().as_secs())
    }

    fn snapshot_at(&self, elapsed: u64) -> StoreMetricsView {
        loop {
            let before = self.inner.sequence.load(Ordering::Acquire);
            if before & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let published = self.inner.published.load(Ordering::Relaxed);
            let sampled_elapsed = self.inner.sampled_elapsed.load(Ordering::Relaxed);
            let errors = self.inner.errors.load(Ordering::Relaxed);
            let sample = PrometheusStoreSnapshot {
                libraries: self.inner.libraries.load(Ordering::Relaxed),
                users: self.inner.users.load(Ordering::Relaxed),
                offline: OfflinePackageStats {
                    queued: self.inner.queued.load(Ordering::Relaxed),
                    preparing: self.inner.preparing.load(Ordering::Relaxed),
                    ready: self.inner.ready.load(Ordering::Relaxed),
                    failed: self.inner.failed.load(Ordering::Relaxed),
                    queued_bytes: self.inner.queued_bytes.load(Ordering::Relaxed),
                    preparing_bytes: self.inner.preparing_bytes.load(Ordering::Relaxed),
                    ready_bytes: self.inner.ready_bytes.load(Ordering::Relaxed),
                    failed_bytes: self.inner.failed_bytes.load(Ordering::Relaxed),
                    active_leases: self.inner.active_leases.load(Ordering::Relaxed),
                    pinned_bytes: self.inner.pinned_bytes.load(Ordering::Relaxed),
                },
                watched_outbox: (
                    self.inner.outbox_pending.load(Ordering::Relaxed),
                    self.inner.outbox_ok.load(Ordering::Relaxed),
                    self.inner.outbox_failed.load(Ordering::Relaxed),
                ),
                background_jobs: plurx_core::store::background_jobs::BackgroundJobMetrics {
                    counts: std::array::from_fn(|slot| {
                        self.inner.background_job_counts[slot].load(Ordering::Relaxed)
                    }),
                    oldest_age_seconds: std::array::from_fn(|slot| {
                        self.inner.background_job_oldest_age[slot].load(Ordering::Relaxed)
                    }),
                    source_io_reservations: self.inner.background_source_io.load(Ordering::Relaxed),
                    source_recovery_pending: self
                        .inner
                        .background_source_recovery
                        .load(Ordering::Relaxed),
                    legacy_pending: self.inner.background_legacy_pending.load(Ordering::Relaxed),
                    source_leases: std::array::from_fn(|kind| {
                        self.inner.source_leases[kind].load(Ordering::Relaxed)
                    }),
                    source_readers_per_root: self
                        .inner
                        .source_readers_per_root
                        .load(Ordering::Relaxed),
                    source_lease_schema_version: self
                        .inner
                        .source_lease_schema_version
                        .load(Ordering::Relaxed),
                },
                analysis: plurx_core::store::AnalysisStoreMetrics {
                    queue_depth: std::array::from_fn(|slot| {
                        self.inner.analysis_queue_depth[slot].load(Ordering::Relaxed)
                    }),
                    queue_oldest_age_seconds: std::array::from_fn(|slot| {
                        self.inner.analysis_queue_oldest_age_seconds[slot].load(Ordering::Relaxed)
                    }),
                    lifecycle_counts: std::array::from_fn(|slot| {
                        self.inner.analysis_lifecycle_counts[slot].load(Ordering::Relaxed)
                    }),
                    marker_counts: std::array::from_fn(|slot| {
                        self.inner.analysis_marker_counts[slot].load(Ordering::Relaxed)
                    }),
                    failed_by_code: std::array::from_fn(|slot| {
                        self.inner.analysis_failed_by_code[slot].load(Ordering::Relaxed)
                    }),
                    health: plurx_core::store::AnalysisQueueHealth {
                        ready_24h: self.inner.analysis_ready_24h.load(Ordering::Relaxed),
                        attempt_limit_24h: self
                            .inner
                            .analysis_attempt_limit_24h
                            .load(Ordering::Relaxed),
                        claimed_24h: self.inner.analysis_claimed_24h.load(Ordering::Relaxed),
                        claimable: self.inner.analysis_claimable.load(Ordering::Relaxed),
                        running_past_lease: self
                            .inner
                            .analysis_running_past_lease
                            .load(Ordering::Relaxed),
                        last_ready_at_ms: self
                            .inner
                            .analysis_last_ready_at_ms
                            .load(Ordering::Relaxed),
                        waiting: self.inner.analysis_request_health[0].load(Ordering::Relaxed),
                        incompatible: self.inner.analysis_request_health[1].load(Ordering::Relaxed),
                        eligible: self.inner.analysis_request_health[2].load(Ordering::Relaxed),
                        oldest_queued_at_ms: self.inner.analysis_request_health[3]
                            .load(Ordering::Relaxed),
                    },
                },
            };
            // Every input the verdict rules on is read before the sequence is
            // re-checked. A baseline or a streak sampled after the check could
            // belong to the next publication and disagree with the counters it
            // is subtracted from.
            let baseline_claims = self.inner.analysis_baseline_claims.load(Ordering::Relaxed);
            let baseline_losses = self
                .inner
                .analysis_baseline_lease_losses
                .load(Ordering::Relaxed);
            let running_past_lease_samples = self
                .inner
                .analysis_running_past_lease_samples
                .load(Ordering::Relaxed);
            let after = self.inner.sequence.load(Ordering::Acquire);
            if before == after {
                let age_seconds = published.then(|| elapsed.saturating_sub(sampled_elapsed));
                let claims_since_start = lifecycle_total(&sample.analysis, "claim")
                    .saturating_sub(baseline_claims)
                    .max(0);
                let lease_losses_since_start = lifecycle_total(&sample.analysis, "lease_loss")
                    .saturating_sub(baseline_losses)
                    .max(0);
                let queue_health = published.then(|| AnalysisQueueHealthReport {
                    health: sample.analysis.health,
                    claims_since_start,
                    lease_losses_since_start,
                    verdict: plurx_core::store::analysis_queue_verdict(
                        sample.analysis.health,
                        claims_since_start,
                        lease_losses_since_start,
                        running_past_lease_samples,
                    ),
                });
                return StoreMetricsView {
                    sample: published.then_some(sample),
                    age_seconds,
                    valid: age_seconds.is_some_and(|age| age <= STORE_METRICS_FRESHNESS_SECS),
                    errors,
                    queue_health,
                };
            }
        }
    }

    fn publish(&self, sample: PrometheusStoreSnapshot) {
        self.publish_at(sample, self.started_at.elapsed().as_secs());
    }

    fn publish_at(&self, sample: PrometheusStoreSnapshot, elapsed: u64) {
        let sequence = loop {
            let current = self.inner.sequence.load(Ordering::Acquire);
            if current & 1 == 0
                && self
                    .inner
                    .sequence
                    .compare_exchange(
                        current,
                        current.wrapping_add(1),
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
            {
                break current;
            }
            std::hint::spin_loop();
        };
        self.inner
            .libraries
            .store(sample.libraries, Ordering::Relaxed);
        self.inner.users.store(sample.users, Ordering::Relaxed);
        self.inner
            .queued
            .store(sample.offline.queued, Ordering::Relaxed);
        self.inner
            .preparing
            .store(sample.offline.preparing, Ordering::Relaxed);
        self.inner
            .ready
            .store(sample.offline.ready, Ordering::Relaxed);
        self.inner
            .failed
            .store(sample.offline.failed, Ordering::Relaxed);
        self.inner
            .queued_bytes
            .store(sample.offline.queued_bytes, Ordering::Relaxed);
        self.inner
            .preparing_bytes
            .store(sample.offline.preparing_bytes, Ordering::Relaxed);
        self.inner
            .ready_bytes
            .store(sample.offline.ready_bytes, Ordering::Relaxed);
        self.inner
            .failed_bytes
            .store(sample.offline.failed_bytes, Ordering::Relaxed);
        self.inner
            .active_leases
            .store(sample.offline.active_leases, Ordering::Relaxed);
        self.inner
            .pinned_bytes
            .store(sample.offline.pinned_bytes, Ordering::Relaxed);
        self.inner
            .outbox_pending
            .store(sample.watched_outbox.0, Ordering::Relaxed);
        self.inner
            .outbox_ok
            .store(sample.watched_outbox.1, Ordering::Relaxed);
        self.inner
            .outbox_failed
            .store(sample.watched_outbox.2, Ordering::Relaxed);
        for (target, value) in self
            .inner
            .analysis_queue_depth
            .iter()
            .zip(sample.analysis.queue_depth)
        {
            target.store(value, Ordering::Relaxed);
        }
        for (target, value) in self
            .inner
            .analysis_queue_oldest_age_seconds
            .iter()
            .zip(sample.analysis.queue_oldest_age_seconds)
        {
            target.store(value, Ordering::Relaxed);
        }
        for (target, value) in self
            .inner
            .analysis_lifecycle_counts
            .iter()
            .zip(sample.analysis.lifecycle_counts)
        {
            target.store(value, Ordering::Relaxed);
        }
        for (target, value) in self
            .inner
            .analysis_marker_counts
            .iter()
            .zip(sample.analysis.marker_counts)
        {
            target.store(value, Ordering::Relaxed);
        }
        for (target, value) in self
            .inner
            .background_job_counts
            .iter()
            .zip(sample.background_jobs.counts)
        {
            target.store(value, Ordering::Relaxed);
        }
        for (target, value) in self
            .inner
            .background_job_oldest_age
            .iter()
            .zip(sample.background_jobs.oldest_age_seconds)
        {
            target.store(value, Ordering::Relaxed);
        }
        self.inner.background_source_recovery.store(
            sample.background_jobs.source_recovery_pending,
            Ordering::Relaxed,
        );
        for (target, value) in self
            .inner
            .source_leases
            .iter()
            .zip(sample.background_jobs.source_leases)
        {
            target.store(value, Ordering::Relaxed);
        }
        self.inner.source_readers_per_root.store(
            sample.background_jobs.source_readers_per_root,
            Ordering::Relaxed,
        );
        self.inner.source_lease_schema_version.store(
            sample.background_jobs.source_lease_schema_version,
            Ordering::Relaxed,
        );
        self.inner.background_source_io.store(
            sample.background_jobs.source_io_reservations,
            Ordering::Relaxed,
        );
        self.inner
            .background_legacy_pending
            .store(sample.background_jobs.legacy_pending, Ordering::Relaxed);
        let health = sample.analysis.health;
        self.inner
            .analysis_ready_24h
            .store(health.ready_24h, Ordering::Relaxed);
        self.inner
            .analysis_attempt_limit_24h
            .store(health.attempt_limit_24h, Ordering::Relaxed);
        self.inner
            .analysis_claimed_24h
            .store(health.claimed_24h, Ordering::Relaxed);
        self.inner
            .analysis_claimable
            .store(health.claimable, Ordering::Relaxed);
        self.inner
            .analysis_running_past_lease
            .store(health.running_past_lease, Ordering::Relaxed);
        self.inner
            .analysis_last_ready_at_ms
            .store(health.last_ready_at_ms, Ordering::Relaxed);
        for (target, value) in self.inner.analysis_request_health.iter().zip([
            health.waiting,
            health.incompatible,
            health.eligible,
            health.oldest_queued_at_ms,
        ]) {
            target.store(value, Ordering::Relaxed);
        }
        for (target, value) in self
            .inner
            .analysis_failed_by_code
            .iter()
            .zip(sample.analysis.failed_by_code)
        {
            target.store(value, Ordering::Relaxed);
        }
        let claims = lifecycle_total(&sample.analysis, "claim");
        let losses = lifecycle_total(&sample.analysis, "lease_loss");
        // Re-anchor when a counter has gone backwards as well as on the first
        // sample. These are monotonic in the store, so a decrease means the
        // term under us changed — a restored backup, a rebuilt node, a
        // leadership change onto a lagging log. Keeping the old baseline would
        // pin the delta at zero from then on, and a permanent zero reads as
        // `idle`: the one verdict that never asks anyone to look.
        let baseline_ran_backwards = claims
            < self.inner.analysis_baseline_claims.load(Ordering::Relaxed)
            || losses
                < self
                    .inner
                    .analysis_baseline_lease_losses
                    .load(Ordering::Relaxed);
        if !self
            .inner
            .analysis_baseline_seen
            .swap(true, Ordering::Relaxed)
            || baseline_ran_backwards
        {
            self.inner
                .analysis_baseline_claims
                .store(claims, Ordering::Relaxed);
            self.inner
                .analysis_baseline_lease_losses
                .store(losses, Ordering::Relaxed);
        }
        if health.running_past_lease > 0 {
            self.inner
                .analysis_running_past_lease_samples
                .fetch_add(1, Ordering::Relaxed);
        } else {
            self.inner
                .analysis_running_past_lease_samples
                .store(0, Ordering::Relaxed);
        }
        self.inner.sampled_elapsed.store(elapsed, Ordering::Relaxed);
        self.inner.published.store(true, Ordering::Relaxed);
        self.inner
            .sequence
            .store(sequence.wrapping_add(2), Ordering::Release);
    }

    fn record_error(&self) {
        self.inner.errors.fetch_add(1, Ordering::Relaxed);
    }
}

/// Everything a request handler needs. Cheap to clone (all shared via `Arc`).
#[cfg(test)]
#[path = "state/store_metrics_tests.rs"]
mod tests;
