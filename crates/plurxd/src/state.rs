//! Shared application state and its construction.

pub(crate) use crate::clock::clock_ms;
pub use crate::dirs::Dirs;
pub(crate) use crate::system_info::node_hwaccel_key;
pub use crate::system_info::SystemInfo;

pub(crate) use crate::job_manager::{
    analysis_completed_prometheus, fragment_index_validation_prometheus,
    fragment_index_video_identity_options, observe_index_read_rate, AnalysisProgressGuard,
    AnalysisRuntimeMetrics,
};
pub use crate::job_manager::{
    AnalysisProgress, BookHints, DvDiskMode, EnrichOutcome, IdHints, IntegrationMetrics,
    JobManager, JobRun, MaintenanceJob, MaintenanceRuns, ReprobeError, RunNowError, ScanAdmission,
    ScanRequest, ScanRequestRecord, ScanStatus,
};
#[cfg(test)]
pub use crate::job_manager::{ProducingNow, RunResult};

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use plurx_core::domain::OfflinePackageStats;
use plurx_core::error::StoreError;
use plurx_core::secrets::CredentialKey;
use plurx_core::store::{keys, CatalogueReader, PrometheusStoreSnapshot, Store};
use plurx_core::transcode::EncoderCaps;
use serde::Serialize;

use crate::logbuf::{LogBuffer, LogBuffers};
use crate::offline::OfflineManager;
use crate::trakt::TraktManager;
use crate::transcode::TranscodeManager;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod m7_publication;
pub(crate) mod transcode_deps;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SubtitleBackfillStatus {
    pub(crate) lease_holder: Option<String>,
    pub(crate) enqueued_process: u64,
    pub(crate) remaining_files: i64,
    pub(crate) remaining_bytes: i64,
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

/// Rate limit for the "queue is not producing" warning.
///
/// An hourly limit is only a limit while it is armed. Re-arming the moment one
/// sample comes back clean turns a verdict that flaps — a queue degraded by a
/// sweep that keeps almost catching up — into a warning on every bad sample,
/// which is how an hourly warning becomes a per-minute one. Recovery has to
/// hold for a few samples before the next outage is allowed to speak again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct QueueWarnState {
    last_warned_at_ms: i64,
    good_samples: u32,
}

impl QueueWarnState {
    /// Roughly two minutes of quiet at the sampler's 30-45s cadence.
    const GOOD_SAMPLES_BEFORE_REARM: u32 = 4;
    const AN_HOUR_MS: i64 = 60 * 60 * 1_000;

    fn record_good_sample(&mut self) {
        self.good_samples = self.good_samples.saturating_add(1);
        if self.good_samples >= Self::GOOD_SAMPLES_BEFORE_REARM {
            self.last_warned_at_ms = 0;
        }
    }

    fn should_warn(&mut self, now: i64) -> bool {
        self.good_samples = 0;
        if self.last_warned_at_ms != 0
            && now.saturating_sub(self.last_warned_at_ms) < Self::AN_HOUR_MS
        {
            return false;
        }
        self.last_warned_at_ms = now;
        true
    }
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
#[derive(Clone)]
pub struct AppState {
    /// Opened once under SelectedStore's actual lock, before scratch/probes.
    /// None means unsupported/unconfigured custody, NEVER zero resource usage.
    pub(crate) resource_runtime:
        Option<Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
    /// Addressed-node HTTPS intent and the actually loaded public identity.
    pub(crate) https: Option<Arc<crate::https::Control>>,
    pub store: Arc<dyn Store>,
    pub(crate) sharing: Arc<crate::sharing::SharingManager>,
    pub(crate) link_receipts: Arc<crate::http::hls::link_receipts::LinkReceipts>,
    /// Fixed-lifetime, digest-only admin proofs for cluster recovery reads.
    /// Ordinary authentication populates it; cache-only routes never reach
    /// Store on a miss.
    pub(crate) cache_only_admin_proofs: crate::http::CacheOnlyAdminProofCache,
    /// Process-local, bounded failed-login history. It never enters the Store,
    /// so a hostile request cannot turn authentication pressure into Raft
    /// writes or a replicated account lockout.
    pub(crate) login_throttle: crate::http::LoginThrottle,
    /// Argon2 admission (workers and queue). Per state, like the throttle:
    /// one per process in production, one per router in tests (see
    /// `http::PasswordCapacity`).
    pub(crate) password_capacity: crate::http::PasswordCapacity,
    /// C-07's façade census. Per state rather than process-global so each
    /// router counts only its own requests (see `http::PlexCensus`).
    pub(crate) plex_census: Arc<crate::http::PlexCensus>,
    /// What became of this process's Jellyfin standard-port listener.
    /// Advisory; Settings -> Developer reports it.
    pub(crate) jellyfin_standard_port: Arc<crate::http::JellyfinStandardPortStatus>,
    /// Node-local network boundary for security-sensitive forwarding headers.
    pub(crate) trusted_proxies: Arc<Vec<ipnet::IpNet>>,
    /// Named Authority/BoundedReplica boundary for eligible catalogue reads.
    pub catalogue: CatalogueReader,
    /// Node-local applied views of settings and media-session routes
    /// (playback-start E1). E1a builds and observes it; no call site reads
    /// through it yet.
    pub applied: plurx_core::store::AppliedView,
    /// The cluster facade (`crate::cluster`): authority, role and peers. It
    /// alone owns the fence, the membership manager and the replication
    /// monitor; feature code asks it.
    pub(crate) cluster: crate::cluster::Cluster,
    /// Shared complete observation owner. Pending startup hands this exact
    /// handle to normal HTTP; a second loop cannot claim its receiver.
    pub(crate) clock_observer: crate::clock_offset::ClockObserver,
    pub(crate) copy_analysis: Arc<crate::copy_analysis::CopyAnalysisRegistry>,
    pub(crate) copy_observation_dir: Option<PathBuf>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) m7_experiment_dir: Option<PathBuf>,
    /// Bounded authenticated client for node-local activity snapshots.
    #[allow(dead_code)] // aggregation child #326 is the first consumer
    pub peer_activity: crate::http::internal_activity::PeerActivityClient,
    /// Five-second cache for authenticated, bounded cluster-status fan-out.
    /// This is process-local diagnostics state and never writes to Store.
    pub(crate) peer_status_cache: crate::http::cluster_operations::PeerStatusCache,
    /// Five-second, background-refreshed committed-membership projection for
    /// operations requests. Request handlers cannot reach Store through it.
    pub(crate) membership_status_cache: crate::http::cluster_operations::MembershipStatusCache,
    /// Fresh, authenticated media-capability snapshots and diagnostics-only
    /// placement offers. P4 observes candidates; it never starts a session.
    pub(crate) media_pool: Arc<crate::media_pool::MediaPool>,
    /// Authenticated remote start/abort and streaming HLS relay transport.
    pub(crate) media_sessions: Arc<crate::media_sessions::MediaSessionCoordinator>,
    /// What tells an idle reader of replicated settings that a save may have
    /// landed on another node. Each reader takes its own clone.
    pub(crate) settings_changes: crate::settings_changes::SettingsChangeSource,
    /// Always-compiled HDHomeRun configuration, readiness, and lineup owner.
    pub(crate) live_tv: Arc<crate::live_tv::LiveTvManager>,
    /// One HTTP client for every Live TV ingress-to-owner exchange, plus a
    /// five-second memory of the owner's address. Signing, expected-node
    /// binding and response verification stay per request inside the
    /// transport; nothing about a credential is held here.
    pub(crate) live_tv_peers: crate::cluster::calls::PeerTransport,
    pub(crate) subtitle_models: Arc<crate::subtitle_models::Runtime>,
    pub server_name: String,
    /// Items whose review-site scores this node is fetching right now.
    pub(crate) rating_fetches: crate::http::annotations::RatingFetches,
    /// Where review-site score providers are reached (overridden in tests).
    pub(crate) provider_endpoints: crate::http::annotations::ProviderEndpoints,
    /// This node's short hostname, resolved once from membership at
    /// construction (the name the roster shows for it); `None` when the
    /// machine has no usable name.
    pub node_hostname: Option<String>,
    /// Stable identity of the node that owns local transcode/offline bytes.
    pub node_id: String,
    /// Whether LAN discovery must distinguish this node from cluster peers.
    pub cluster_advertisement: bool,
    /// Reported by the Developer readiness route; not consulted by any
    /// recovery path, which reads them from `Config` when it builds the node.
    pub snapshot_recovery_budgets: crate::state::SnapshotRecoveryBudgets,
    pub artwork_dir: PathBuf,
    /// Shared peer-artwork HTTP client, per-filename singleflight, and global
    /// response-buffer bound for request and background reconciliation paths.
    pub(crate) artwork_fetch: Arc<crate::http::images::ArtworkCoordinator>,
    /// Finished content-addressed transcodes. Offline routes never join a
    /// request-controlled path directly to this root.
    pub cache_dir: PathBuf,
    /// Explicit ffmpeg/cache-bookkeeping root. Kept separately because cache
    /// relocation may make it non-sibling to the finished-transcode root.
    pub(crate) runtime_cache_dir: PathBuf,
    /// Optional shared-cache mount, admitted only while its voter-majority
    /// canary proof remains current.
    pub(crate) shared_cache: Arc<crate::shared_cache::SharedCacheCoordinator>,
    pub(crate) playback_cache: Arc<crate::playback_cache::PlaybackCacheBudget>,
    /// Where extracted subtitles are kept, keyed by file identity and source
    /// fingerprint — see `http::stream::subtitles_vtt`.
    pub subs_dir: PathBuf,
    pub jobs: Arc<JobManager>,
    pub(crate) backup: Arc<crate::backup::BackupManager>,
    pub transcode: Arc<TranscodeManager>,
    pub(crate) source_http_starts: Arc<crate::http::shared_source_playback::SourceStartRegistry>,
    pub offline: Arc<OfflineManager>,
    /// Short-lived, revision-bound EPUB resource capabilities. Publication
    /// markup receives one of these, never the user's reusable API token.
    pub publications: Arc<crate::http::publication::PublicationSessions>,
    pub remote: Arc<crate::http::remote::Hub>,
    pub invitations: Arc<crate::http::remote::invitations::Hub>,
    pub trakt: Arc<TraktManager>,
    pub system: Arc<SystemInfo>,
    pub logs: Arc<LogBuffer>,
    /// Replication/membership detail kept out of the general diagnostics ring.
    pub cluster_logs: Arc<LogBuffer>,
    /// Shared-library connection, setup and Tailscale-share events, kept
    /// apart so playback chatter cannot evict a connection failure.
    pub sharing_logs: Arc<LogBuffer>,
    /// The coming-soon rail's cached answer from Curator (plan §11.2).
    pub coming_soon: Arc<crate::http::ComingSoonCache>,
    /// Pushes watch state to Curator when enabled (plan §11.1).
    pub watched: Arc<crate::watched::WatchedNotifier>,
    /// Leading/trailing progress write coalescer. Every player may report as
    /// often as it likes; durable watch commits stay bounded for Raft.
    pub progress: Arc<crate::progress::ProgressCoalescer>,
    /// What the storage under each library actually reads at
    /// (`crate::storeprobe`). Behind a lock and not in `SystemInfo` because,
    /// unlike the encoder list, it is not a fact about the machine that is
    /// true for the process's life: a mount can be re-exported, a link can be
    /// re-cabled, and the number is re-measurable on demand.
    ///
    /// Filled by a background task shortly after boot rather than during it —
    /// the numbers are worth having, but not at the price of a server that
    /// will not answer until a sleeping array has spun up.
    pub storage: Arc<tokio::sync::RwLock<crate::storeprobe::StorageReport>>,
    /// The operator-run tone-map census (`pipeprobe::census`): at most one
    /// run, its live status and the node's stored result. Process-local; it
    /// starts only from Settings → System and never on its own.
    pub(crate) tone_map_census: Arc<crate::pipeprobe::ToneMapCensus>,
    /// Keeps the click path off the NAS, and announces a start once playback
    /// is real rather than once a decision has been made.
    pub availability: Arc<crate::playstart::AvailabilityCache>,
    /// Advisory, bounded file observations for item detail only. Playback
    /// never consults this cache when deciding whether a source opens.
    pub detail_availability: Arc<crate::availability::AvailabilityCache>,
    /// The library index coverage measurement: the one running and the last
    /// result (`/api/v1/analysis/coverage`). Process-local.
    pub(crate) index_coverage: Arc<crate::http::index_coverage::CoverageRuns>,
    pub starts: Arc<crate::playstart::StartNotifier>,
    /// Finite-playback start attempts and how each ended (C-08 M5 row 4).
    pub start_attempts: Arc<crate::playstart::StartAttempts>,
    /// Live telemetry for progressive `/stream.mp4` remuxes, which are not
    /// transcode sessions and so have nowhere else to report from.
    pub streams: Arc<crate::progressive::Streams>,
    /// Deliveries that keep no record of themselves — direct play. The other
    /// three routes are listed from the machinery that already owns their
    /// lifetimes, so this holds only what would otherwise be invisible; see
    /// [`crate::delivery`].
    pub direct_plays: Arc<crate::delivery::DirectPlays>,
    /// Last progress beat per viewer and item, for
    /// `plurx_watched_seconds_total` (C-08 M5). One per process, like the
    /// direct-play registry beside it.
    pub watch_ledger: Arc<crate::telemetry::WatchLedger>,
    /// Store-backed gauges sampled away from the Prometheus request path.
    pub store_metrics: StoreMetricsCache,
    /// Graceful drain. The cluster leave endpoint cancels this only after its
    /// own voter removal has committed; `main` cancels it when a process
    /// signal starts the drain, so owners see one token for either cause.
    pub shutdown: tokio_util::sync::CancellationToken,
    /// Test-only rendezvous inside the real cache-admin revocation fence.
    /// Production has no hook or alternate path.
    #[cfg(test)]
    pub(crate) cache_revocation_test_barrier: Option<Arc<tokio::sync::Barrier>>,
    /// The HLS route group's test points (TRANSCODE-DECOMPOSITION-PLAN §3.9,
    /// M8, Decision D-M8-J), in every build and shared by every clone.
    /// Production never fills the slot, so every point reads
    /// [`crate::http::hls::NoopHlsRouteHooks`].
    pub(crate) hls_route_hooks:
        Arc<crate::seam_hooks::HookSlot<dyn crate::http::hls::HlsRouteHooks>>,
    pub started_at: Instant,
}

#[async_trait::async_trait]
impl crate::live_tv::LiveTvEncoding for TranscodeManager {
    #[cfg(target_os = "linux")]
    fn admissions(&self) -> plurxd_admission::admission::Admissions {
        TranscodeManager::admissions(self)
    }

    async fn admit_live_tv(
        &self,
        source_height: u16,
        codec: &str,
        hdr: Option<&str>,
        target_height: u16,
        max_wait: Duration,
    ) -> Result<crate::live_tv::LiveVideoAdmission, String> {
        let admission = TranscodeManager::admit_live_tv(
            self,
            source_height,
            codec,
            hdr,
            target_height,
            max_wait,
        )
        .await?;
        Ok(crate::live_tv::LiveVideoAdmission::new(
            admission.encoder,
            admission.software_threads(),
            admission,
        ))
    }

    fn macos_processing_context(&self) -> Option<plurx_core::transcode::MacosProcessingContext> {
        self.macos_video_report()
            .context(self.macos_video_processing_enabled())
    }

    fn record_codec_qualification(
        &self,
        encoder: plurx_core::transcode::Encoder,
        grade: plurx_core::transcode::OutputGrade,
    ) {
        self.record_codec_qualification_session(encoder, grade, None);
    }
}

impl crate::source_probe::ProbeJobs for JobManager {
    fn execution_authority(
        &self,
    ) -> Arc<dyn plurx_core::cluster::coordination::ClusterJobAuthority> {
        JobManager::execution_authority(self)
    }

    #[cfg(target_os = "linux")]
    fn title_viewer_wake(&self) -> tokio::sync::futures::Notified<'_> {
        self.title_viewer_wake.notified()
    }

    fn start_probe_progress(
        self: Arc<Self>,
        token: &plurx_core::store::background_jobs::JobToken,
        file_id: i64,
        total_bytes: u64,
    ) -> crate::source_probe::ProbeProgress {
        Box::new(JobManager::start_probe_progress(
            &self,
            token,
            file_id,
            total_bytes,
        ))
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn start_title_progress(
        self: Arc<Self>,
        token: &plurx_core::store::background_jobs::JobToken,
        file_id: i64,
    ) -> crate::source_probe::ProbeProgress {
        Box::new(JobManager::start_title_progress(&self, token, file_id))
    }
}

impl AppState {
    pub(crate) fn probe_deps(&self) -> crate::source_probe::ProbeDeps {
        crate::source_probe::ProbeDeps {
            store: Arc::clone(&self.store),
            node_id: self.node_id.clone(),
            jobs: self.jobs.clone(),
            transcode: Arc::clone(&self.transcode),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            runtime_cache_dir: self.runtime_cache_dir.clone(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            m7_experiment_dir: self.m7_experiment_dir.clone(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            ffmpeg: self.system.ffmpeg.clone(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            renditions: &m7_publication::RenditionDirs,
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn source_start_compactor(&self) -> Box<dyn Fn() + Send + Sync> {
        let registry = Arc::clone(&self.source_http_starts);
        Box::new(move || registry.reconcile_direct_applications())
    }

    #[cfg(test)]
    pub(crate) fn replace_transcode_for_test(&mut self, transcode: Arc<TranscodeManager>) {
        if !Arc::ptr_eq(&self.transcode, &transcode) {
            self.source_http_starts = Arc::default();
        }
        self.transcode = transcode;
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn reconcile_source_direct_for_test(&self) {
        self.source_http_starts.reconcile_direct_applications();
        self.transcode.reconcile_source_direct_tasks();
    }

    pub(crate) fn playstart_deps(&self) -> crate::playstart::PlaystartDeps {
        crate::playstart::PlaystartDeps {
            store: Arc::clone(&self.store),
            node_id: self.node_id.clone(),
            start_attempts: Arc::clone(&self.start_attempts),
            starts: Arc::clone(&self.starts),
            direct_plays: Arc::clone(&self.direct_plays),
            trakt: Arc::clone(&self.trakt),
        }
    }

    /// Whether PGS subtitle tracks are served through the `pgs-v1` overlay.
    ///
    /// Read at the request boundary rather than latched at boot, so an
    /// operator who turns it on in Settings sees the next request honour it.
    ///
    /// The store error is propagated rather than answered `false`, and that is
    /// deliberate. Off is not the safe default here: it is the expensive one.
    /// A selected PGS track with the overlay off becomes a burn-in, which
    /// re-encodes the video and drops it to SDR, so one failed read during a
    /// leader election would silently turn a direct-play HDR remux into a full
    /// SDR transcode. The handlers that ask this already propagate store
    /// errors a few lines later, so swallowing it here buys no availability —
    /// it only substitutes a wrong answer for an honest failure.
    pub(crate) async fn pgs_overlay_enabled(&self) -> Result<bool, plurx_core::error::StoreError> {
        Ok(plurx_core::store::stored_switch(
            self.store.get_setting(keys::PGS_OVERLAY).await?.as_deref(),
            false,
        ))
    }

    /// Resolve the operator's bounded forward subtitle span at the request
    /// boundary. A malformed hand-edited row falls back to the 200-second
    /// default; the settings API itself only persists values inside 30–900.
    pub(crate) async fn subtitle_window_seconds(&self) -> i64 {
        let stored = self
            .store
            .get_setting(keys::SUBTITLE_WINDOW_SECS)
            .await
            .ok()
            .flatten();
        plurx_core::store::bounded_subtitle_window_seconds(stored.as_deref())
    }

    /// The subtitle-source store as a consumer on this node sees it. Nothing
    /// is read here: `subtitles.stored_sources` is read by a lookup, and only
    /// once one is going to consult the store, so a manifest poll for a warm
    /// overlay generation pays nothing for it.
    pub(crate) fn subtitle_source_access(&self) -> crate::subtitle_source::StoreAccess {
        crate::subtitle_source::StoreAccess::from_setting(
            Arc::clone(&self.store),
            &self.runtime_cache_dir,
        )
        .on_node(Some(&self.node_id))
        .with_cluster(self.cluster.calls(), self.cluster.directory())
        .with_jobs(Arc::clone(&self.jobs) as Arc<dyn crate::subtitle_source::JobsPort>)
    }

    pub(crate) async fn subtitle_backfill_status(
        &self,
    ) -> Result<SubtitleBackfillStatus, StoreError> {
        let diagnostics = self.store.subtitle_backfill_diagnostics(clock_ms()).await?;
        Ok(SubtitleBackfillStatus {
            lease_holder: diagnostics.lease_holder,
            enqueued_process: self.jobs.subtitle_backfill_enqueued_process(),
            remaining_files: diagnostics.remaining_files,
            remaining_bytes: diagnostics.remaining_bytes,
        })
    }

    /// Real selected-Store fixtures use production state inputs without
    /// starting build_state's unrelated detached telemetry publisher.
    /// Directory creation and all actual background owners remain with the
    /// calling fixture; this projection starts no daemon loop.
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    pub(crate) fn from_selected_store_for_test(
        config: &plurx_core::config::Config,
        selected: &plurx_core::cluster::migration::SelectedStore,
        dirs: Dirs,
    ) -> Self {
        Self::new_configured(
            AppConfig {
                sharing_network: config.sharing.clone(),
                server_name: config.server.name.clone(),
                node_id: selected.identity.node_id.clone(),
                cluster_advertisement: !config.cluster.advertise_host.trim().is_empty(),
                trusted_proxies: config.server.trusted_proxies.clone(),
                scan_prune_percent: config.storage.scan_prune_percent,
                credential_key: Arc::clone(&selected.credential_key),
                cluster_parts: crate::cluster::ClusterParts::of(selected),
                cluster_id: selected.identity.cluster_id.clone(),
                shared_cache_dir: config.cluster.shared_cache_dir.clone(),
                shared_cache_id: config.cluster.shared_cache_id.clone(),
                catalogue: selected.catalogue_reader(),
                applied: selected.applied_view(),
                snapshot_recovery_budgets: SnapshotRecoveryBudgets {
                    chunk_secs: config.cluster.snapshot_chunk_timeout_secs,
                    transfer_secs: config.cluster.snapshot_transfer_timeout_secs,
                    install_secs: config.cluster.install_snapshot_timeout_secs,
                },
                data_dir: config.storage.data_dir.clone(),
                credential_key_path: config.cluster.credential_key_path(&config.storage.data_dir),
                backup_source: selected.local_client().map(crate::cluster::backup_source),
            },
            Arc::clone(&selected.store),
            dirs,
            Default::default(),
            Default::default(),
            LogBuffers {
                general: Arc::new(LogBuffer::new(32)),
                cluster: Arc::new(LogBuffer::new(32)),
                sharing: Arc::new(LogBuffer::new(32)),
            },
            None,
        )
    }

    /// `node_id` is this server's stable id — the `node_id` a cache location
    /// is recorded against, so a cluster can tell whose copy is whose.
    ///
    /// The state holds the HLS route test hooks with priming turned off, so
    /// its admitted preparation candidates stage without priming (Decision
    /// D-M8-K) until a test calls
    /// [`crate::http::hls::prime_prepared_successors`];
    /// [`AppState::new_unhooked`] leaves the production no-op in place.
    #[cfg(test)]
    pub fn new(
        server_name: String,
        store: Arc<dyn Store>,
        dirs: Dirs,
        node_id: String,
        encoder_caps: EncoderCaps,
        system: SystemInfo,
        logs: Arc<LogBuffer>,
    ) -> Self {
        let state = Self::new_unhooked(
            server_name,
            store,
            dirs,
            node_id,
            encoder_caps,
            system,
            logs,
        );
        crate::http::hls::prime_prepared_successors(&state, false);
        state
    }

    /// [`AppState::new`] without the HLS route test hooks: every route point
    /// reads the no-op production installs.
    #[cfg(test)]
    pub fn new_unhooked(
        server_name: String,
        store: Arc<dyn Store>,
        dirs: Dirs,
        node_id: String,
        encoder_caps: EncoderCaps,
        system: SystemInfo,
        logs: Arc<LogBuffer>,
    ) -> Self {
        Self::new_unhooked_with_runtime(
            server_name,
            store,
            dirs,
            node_id,
            encoder_caps,
            system,
            logs,
            None,
        )
    }

    /// [`AppState::new`] holding the node resource runtime the daemon builds
    /// its state with; finite VOD and direct play on Linux run through it.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_runtime(
        server_name: String,
        store: Arc<dyn Store>,
        dirs: Dirs,
        node_id: String,
        encoder_caps: EncoderCaps,
        system: SystemInfo,
        logs: Arc<LogBuffer>,
        resource_runtime: Option<Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
    ) -> Self {
        let state = Self::new_unhooked_with_runtime(
            server_name,
            store,
            dirs,
            node_id,
            encoder_caps,
            system,
            logs,
            resource_runtime,
        );
        crate::http::hls::prime_prepared_successors(&state, false);
        state
    }

    /// [`AppState::new_unhooked`] holding the node resource runtime the
    /// daemon builds its state with.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_unhooked_with_runtime(
        server_name: String,
        store: Arc<dyn Store>,
        dirs: Dirs,
        node_id: String,
        encoder_caps: EncoderCaps,
        system: SystemInfo,
        logs: Arc<LogBuffer>,
        resource_runtime: Option<Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
    ) -> Self {
        let catalogue = CatalogueReader::authority(Arc::clone(&store));
        let applied = plurx_core::store::AppliedView::authority(Arc::clone(&store));
        Self::new_configured(
            AppConfig {
                sharing_network: Default::default(),
                server_name,
                node_id,
                cluster_advertisement: false,
                trusted_proxies: Vec::new(),
                scan_prune_percent: plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
                // Process-lifetime key. Production resolves one from disk in
                // `open_store`; this constructor is for callers that have no
                // data directory to resolve it from, so nothing sealed under
                // it is expected to outlive the process.
                credential_key: Arc::new(CredentialKey::generate()),
                cluster_parts: crate::cluster::ClusterParts::standalone(),
                cluster_id: String::new(),
                shared_cache_dir: PathBuf::new(),
                shared_cache_id: String::new(),
                catalogue,
                applied,
                snapshot_recovery_budgets: SnapshotRecoveryBudgets::default(),
                data_dir: PathBuf::new(),
                credential_key_path: PathBuf::new(),
                backup_source: None,
            },
            store,
            dirs,
            encoder_caps,
            system,
            LogBuffers {
                general: logs,
                cluster: Arc::new(LogBuffer::default()),
                sharing: Arc::new(LogBuffer::new(64)),
            },
            resource_runtime,
        )
    }

    pub fn new_configured(
        config: AppConfig,
        store: Arc<dyn Store>,
        dirs: Dirs,
        encoder_caps: EncoderCaps,
        system: SystemInfo,
        logs: LogBuffers,
        resource_runtime: Option<Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
    ) -> Self {
        let AppConfig {
            sharing_network,
            server_name,
            node_id,
            cluster_advertisement,
            trusted_proxies,
            scan_prune_percent,
            credential_key,
            cluster_parts,
            cluster_id,
            shared_cache_dir,
            shared_cache_id,
            catalogue,
            applied,
            snapshot_recovery_budgets,
            data_dir,
            credential_key_path,
            backup_source,
        } = config;
        let copy_observation_dir = (!data_dir.as_os_str().is_empty())
            .then(|| data_dir.join("copy-ranges").join("observations"));
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let m7_experiment_dir = (!data_dir.as_os_str().is_empty()).then(|| data_dir.join("dv-m7"));
        let cluster = crate::cluster::Cluster::compose(cluster_parts, applied.applied_mark());
        let node_hostname = cluster.own_hostname();
        let clock_observer = crate::clock_offset::ClockObserver::new(cluster.operations().clock());
        let Dirs {
            artwork: artwork_dir,
            transcode: transcode_dir,
            cache: cache_dir,
            subs: subs_dir,
            runtime_cache,
            renditions,
        } = dirs;
        // Every regenerable playback namespace shares physical capacity and
        // outstanding write grants. Durable state and artwork are excluded.
        let playback_cache = crate::playback_cache::with_applied_settings(
            applied.clone(),
            vec![
                cache_dir.clone(),
                subs_dir.clone(),
                runtime_cache.clone(),
                renditions.clone(),
                transcode_dir.clone(),
            ],
        );
        // The finite-media orphan sweep reserves this child. Only the Live TV
        // registry can distinguish active tuner scratch from restart debris.
        let live_tv_scratch = transcode_dir.join(crate::transcode::LIVE_TV_WORK_DIR_NAME);
        let system = Arc::new(system);
        let peer_activity = crate::http::internal_activity::PeerActivityClient::new(
            cluster.calls(),
            cluster.directory(),
        );
        let jobs = Arc::new(
            JobManager::new_with_scan_prune_percent(
                Arc::clone(&store),
                artwork_dir.clone(),
                scan_prune_percent,
                node_id.clone(),
                Arc::new(cluster.jobs().clone()),
            )
            .with_source_checkpoint_dir(
                (!data_dir.as_os_str().is_empty())
                    .then(|| data_dir.join("source-attestation-checkpoints")),
            )
            .with_dv_disk_capabilities(system.dv_disk.clone())
            .with_applied_view(applied.clone())
            .with_cluster(cluster.jobs().clone(), cluster.calls(), cluster.directory())
            .with_peer_activity(Arc::new(peer_activity.clone())),
        );
        let sharing = Arc::new(crate::sharing::SharingManager::new(
            Arc::clone(&credential_key),
            data_dir.join("sharing-tls"),
            sharing_network,
        ));
        // A replicated daemon applies the Raft log in this process; that watch
        // is how an idle settings reader (the Live TV observer, the takeover
        // gate, the clock-enforcement follower) learns of a save elsewhere.
        let settings_changes = match backup_source
            .as_ref()
            .and_then(crate::cluster::BackupSource::applied_changes)
        {
            Some(applied) => crate::settings_changes::SettingsChangeSource::Applied(applied),
            None if cluster.jobs().clustered() => {
                crate::settings_changes::SettingsChangeSource::Polled
            }
            None => crate::settings_changes::SettingsChangeSource::LocalOnly,
        };
        let subtitle_models = Arc::new(crate::subtitle_models::Runtime::new(&data_dir));
        let backup = crate::backup::BackupManager::new(
            Arc::clone(&store),
            Arc::clone(&jobs),
            backup_source,
            data_dir,
            credential_key_path,
            node_id.clone(),
            credential_key.id().to_owned(),
            Duration::from_secs(snapshot_recovery_budgets.transfer_secs)
                .saturating_add(Duration::from_secs(45)),
        );
        let coming_soon = crate::http::ComingSoonCache::new();
        let watched = crate::watched::WatchedNotifier::new(Arc::clone(&store));
        let progress = crate::progress::ProgressCoalescer::new(Arc::clone(&store));
        let shared_cache = crate::shared_cache::SharedCacheCoordinator::new(
            shared_cache_dir,
            shared_cache_id,
            &cluster_id,
            node_id.clone(),
            cluster.calls(),
            cluster.directory(),
            Arc::clone(&store),
        );
        let transcode = Arc::new(
            TranscodeManager::new(
                Arc::clone(&store),
                transcode_dir,
                encoder_caps,
                system.tone_map.selected(),
            )
            .with_source_identity(node_id.clone(), sharing.accepted_drivers.boot_id())
            .with_encoder_override(crate::transcoder_optimization::effective_override(&system))
            .with_decoders(system.decoders.clone())
            // Cloned from the policy this process installed, which happens in
            // `probe_system` before this state is built. Handing it over makes
            // the dependency visible in one place instead of being a global
            // this manager reaches for at an unstated moment.
            .with_diagnostic_policy(std::sync::Arc::new(
                crate::decoder_health::diagnostic_policy().clone(),
            ))
            .with_measured_decoders(system.measured_decoders.clone())
            .with_decode_probe(system.decode_probe_identity.clone())
            .with_dv_strippable(system.dovi_rpu)
            .with_dv_convertible(system.dolby_vision_convert)
            .with_dovi_reshape(system.dovi_reshape)
            .with_dovi_reshape_hardware(system.dovi_reshape_hardware.clone())
            .with_dovi_passthrough(system.dovi_passthrough)
            .with_dovi_passthrough_qsv(system.dovi_passthrough_qsv)
            .with_hdr10_passthrough(system.hdr10_passthrough)
            .with_hdr10_passthrough_qsv(system.hdr10_passthrough_qsv)
            .with_hdr10_passthrough_vaapi(system.hdr10_passthrough_vaapi)
            .with_metal_tone_map_parity(
                system
                    .tone_map
                    .parity(plurx_core::transcode::Pipeline::VtToneMapMetal),
            )
            .with_cache_layout(
                cache_dir.clone(),
                runtime_cache.clone(),
                subs_dir.clone(),
                renditions,
                system.ffmpeg_version.clone().unwrap_or_default(),
                node_id.clone(),
                Some(cluster.calls()),
                Some(cluster.directory()),
                resource_runtime.clone(),
            )
            .with_subtitle_jobs(jobs.clone())
            .with_serving_authority(cluster.authority())
            .with_shared_cache(Arc::clone(&shared_cache)),
        );
        transcode.register_playback_cache(&playback_cache);
        crate::subtitle_translation::runtime::register_playback_cache(
            &playback_cache,
            &runtime_cache,
        );
        crate::fragment_index_cluster::register_playback_cache(
            &playback_cache,
            &runtime_cache,
            Arc::clone(&store),
            node_id.clone(),
        );
        crate::copy_analysis::register_playback_cache(
            &playback_cache,
            &runtime_cache,
            Arc::clone(&store),
            node_id.clone(),
        );
        #[cfg(unix)]
        crate::copy_analysis::truehd_artifact::register_playback_cache(
            &playback_cache,
            &runtime_cache,
            Arc::clone(&store),
            node_id.clone(),
        );
        transcode.attach_copy_analysis(Arc::clone(&jobs.copy_analysis));
        crate::http::chapter_thumbs::register_playback_cache(&playback_cache, &runtime_cache);
        crate::subtitle_source::register_playback_cache(
            &playback_cache,
            &runtime_cache,
            &subs_dir,
            Arc::clone(&store),
            &node_id,
        );
        // PLURX_TRAKT_BASE overrides the API base for tests/mocks.
        let trakt_base = std::env::var("PLURX_TRAKT_BASE")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| plurx_core::trakt::DEFAULT_BASE.to_owned());
        let trakt = Arc::new(TraktManager::new(
            Arc::clone(&store),
            credential_key,
            trakt_base,
        ));
        let offline = OfflineManager::new(
            Arc::clone(&store),
            Arc::clone(&transcode),
            node_id.clone(),
            cluster.restart_admissions(),
        );
        let media_pool = crate::media_pool::MediaPool::new(cluster.calls(), cluster.directory());
        let media_sessions = crate::media_sessions::MediaSessionCoordinator::with_directory(
            cluster.calls(),
            cluster.directory(),
            Arc::clone(&store),
            Arc::new(applied.clone()),
        );
        let cache_only_admin_proofs =
            crate::http::CacheOnlyAdminProofCache::new(cluster.role().is_clustered());
        let live_tv_peers = cluster.calls();
        let live_tv = crate::live_tv::LiveTvManager::new(
            Arc::clone(&store),
            Arc::clone(&system),
            transcode.clone(),
            cluster.authority(),
            node_id.clone(),
            live_tv_scratch,
            runtime_cache.join("live-tv"),
        );
        live_tv.set_settings_changes(settings_changes.clone());
        live_tv.set_applied_view(applied.clone());
        let copy_analysis = Arc::clone(&jobs.copy_analysis);

        AppState {
            resource_runtime,
            https: None,
            store,
            sharing,
            link_receipts: Default::default(),
            cache_only_admin_proofs,
            login_throttle: Default::default(),
            password_capacity: Default::default(),
            plex_census: Default::default(),
            jellyfin_standard_port: Default::default(),
            trusted_proxies: Arc::new(trusted_proxies),
            catalogue,
            applied,
            peer_activity,
            peer_status_cache: Default::default(),
            membership_status_cache: Default::default(),
            clock_observer,
            copy_analysis,
            copy_observation_dir,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            m7_experiment_dir,
            node_hostname,
            cluster,
            media_pool,
            media_sessions,
            settings_changes,
            live_tv,
            live_tv_peers,
            subtitle_models,
            server_name,
            rating_fetches: Default::default(),
            provider_endpoints: Default::default(),
            node_id,
            cluster_advertisement,
            snapshot_recovery_budgets,
            artwork_dir,
            artwork_fetch: crate::http::images::ArtworkCoordinator::new(),
            cache_dir,
            runtime_cache_dir: runtime_cache,
            shared_cache,
            playback_cache,
            subs_dir,
            jobs,
            backup,
            transcode,
            source_http_starts: Arc::default(),
            offline,
            publications: crate::http::publication::PublicationSessions::new(),
            remote: Arc::new(crate::http::remote::Hub::default()),
            invitations: Arc::new(crate::http::remote::invitations::Hub::default()),
            trakt,
            system,
            logs: logs.general,
            cluster_logs: logs.cluster,
            sharing_logs: logs.sharing,
            coming_soon,
            watched,
            progress,
            storage: Arc::new(tokio::sync::RwLock::new(Default::default())),
            tone_map_census: Default::default(),
            availability: Arc::new(crate::playstart::AvailabilityCache::new()),
            detail_availability: crate::availability::AvailabilityCache::new(),
            index_coverage: Arc::default(),
            starts: Arc::new(crate::playstart::StartNotifier::new()),
            start_attempts: Arc::new(crate::playstart::StartAttempts::new()),
            streams: crate::progressive::Streams::new(),
            direct_plays: crate::delivery::DirectPlays::new(),
            watch_ledger: Arc::new(crate::telemetry::WatchLedger::default()),
            store_metrics: StoreMetricsCache::default(),
            shutdown: tokio_util::sync::CancellationToken::new(),
            #[cfg(test)]
            cache_revocation_test_barrier: None,
            hls_route_hooks: crate::http::hls::unfilled_hls_route_hooks(),
            started_at: Instant::now(),
        }
    }

    /// Point this state at another replication monitor, and the cluster
    /// facade with it.
    #[cfg(test)]
    pub(crate) fn replace_replication(
        &mut self,
        replication: plurx_core::cluster::migration::status::ReplicationMonitor,
    ) {
        self.cluster = self.cluster.with_replication(replication);
    }

    /// Point this state at another membership manager, and the cluster
    /// facade with it, so a fixture can never leave the two disagreeing.
    #[cfg(test)]
    pub(crate) fn replace_membership(
        &mut self,
        membership: plurx_core::cluster::membership::MembershipManager,
    ) {
        self.cluster = self
            .cluster
            .with_membership(membership, self.applied.applied_mark());
        self.live_tv_peers = self.cluster.calls();
        self.peer_activity = crate::http::internal_activity::PeerActivityClient::new(
            self.cluster.calls(),
            self.cluster.directory(),
        );
    }

    pub(crate) fn reconcile_context(
        &self,
    ) -> crate::background_jobs::analysis_reconcile::ReconcileContext<'_> {
        crate::background_jobs::analysis_reconcile::ReconcileContext {
            store: &*self.store,
            node_id: &self.node_id,
            jobs: Some(self.cluster.jobs()),
            peers: Some(&self.peer_activity),
        }
    }

    /// Refresh all Store-backed Prometheus gauges as one complete sample.
    /// A failure preserves the previous sample and increments its bounded
    /// source counter.
    pub async fn refresh_store_metrics(&self) -> Result<(), StoreError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .min(i64::MAX as u64) as i64;
        // Due pre-worker requests split into eligible and incompatible
        // against the engines live workers run now. An empty or unreadable
        // inventory is unknown, not "nobody can run anything".
        let live = crate::background_jobs::analysis_reconcile::engines_in(self.reconcile_context())
            .await
            .ok()
            .filter(|engines| !engines.is_empty())
            .map(|engines| plurx_core::store::LiveAnalysisEngines {
                engines,
                members: None,
            });
        match self
            .store
            .prometheus_store_snapshot_with(&self.node_id, now, live.as_ref())
            .await
        {
            Ok(snapshot) => {
                self.store_metrics.publish(snapshot);
                Ok(())
            }
            Err(error) => {
                self.store_metrics.record_error();
                Err(error)
            }
        }
    }

    /// Say out loud, once an hour per node, that the queue is not working.
    ///
    /// The numbers existed before this: `plurx_analysis_queue_depth` and the
    /// lifecycle counters were the evidence that eventually named a
    /// seventy-two hour outage. What did not exist was anything that turned
    /// them into a sentence, so a queue failing every job it claimed looked
    /// like a queue with a lot of history.
    fn warn_if_the_queue_is_not_producing(&self, warn_state: &mut QueueWarnState) {
        let Some(report) = self.store_metrics.snapshot().queue_health else {
            return;
        };
        if !matches!(
            report.verdict,
            plurx_core::store::AnalysisQueueVerdict::Dead
                | plurx_core::store::AnalysisQueueVerdict::Degraded
        ) {
            warn_state.record_good_sample();
            return;
        }
        let now = clock_ms();
        if !warn_state.should_warn(now) {
            return;
        }
        tracing::warn!(
            verdict = report.verdict.as_str(),
            claims_since_start = report.claims_since_start,
            lease_losses_since_start = report.lease_losses_since_start,
            ready_24h = report.health.ready_24h,
            attempt_limit_24h = report.health.attempt_limit_24h,
            claimed_24h = report.health.claimed_24h,
            claimable = report.health.claimable,
            running_past_lease = report.health.running_past_lease,
            "fragment-index queue is {}: {} claimed and {} ready in 24h, {} waiting",
            report.verdict.as_str(),
            report.health.claimed_24h,
            report.health.ready_24h,
            report.health.claimable
        );
    }

    /// Keep the scrape snapshot fresh without coupling availability to a
    /// Store or leader round trip. The first sample starts immediately.
    pub async fn store_metrics_loop(self) {
        let stagger = self.node_id.bytes().fold(0_u64, |hash, byte| {
            hash.wrapping_mul(1_099_511_628_211)
                .wrapping_add(u64::from(byte))
        }) % 15;
        let base_interval = Duration::from_secs(30 + stagger);
        let mut consecutive_errors = 0_u32;
        let mut warn_state = QueueWarnState::default();
        let mut custody_warning = QueueWarnState::default();
        loop {
            if let Err(error) = self.refresh_store_metrics().await {
                consecutive_errors = consecutive_errors.saturating_add(1);
                tracing::debug!(%error, "refreshing Store-backed metrics snapshot failed");
            } else {
                consecutive_errors = 0;
                self.warn_if_the_queue_is_not_producing(&mut warn_state);
                if let Some(sample) = self.store_metrics.snapshot().sample {
                    let pending = sample.background_jobs.source_recovery_pending;
                    if pending == 0 {
                        custody_warning.record_good_sample();
                    } else if custody_warning.should_warn(clock_ms()) {
                        tracing::warn!(pending, "Source owners are still holding capacity long after their leases lapsed; the source custody sweep is not running on any node.");
                    }
                }
            }
            let backoff = 1_u32 << consecutive_errors.min(3);
            let interval = base_interval.saturating_mul(backoff);
            tokio::select! {
                () = self.shutdown.cancelled() => break,
                () = tokio::time::sleep(interval) => {}
            }
        }
    }
}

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

pub struct AppConfig {
    pub sharing_network: plurx_core::config::SharingNetworkConfig,
    pub server_name: String,
    pub node_id: String,
    pub cluster_advertisement: bool,
    pub trusted_proxies: Vec<ipnet::IpNet>,
    pub scan_prune_percent: u8,
    /// Node-local key for durable credentials plurx replays rather than
    /// verifies. Resolved by `open_store` so a boot that cannot open the
    /// existing Trakt rows fails before any subsystem starts.
    pub credential_key: Arc<CredentialKey>,
    /// Actual backend's cluster handles, selected before HTTP starts and
    /// composed into the facade; tests default to SQLite.
    pub cluster_parts: crate::cluster::ClusterParts,
    pub cluster_id: String,
    pub shared_cache_dir: PathBuf,
    pub shared_cache_id: String,
    pub catalogue: CatalogueReader,
    pub applied: plurx_core::store::AppliedView,
    pub snapshot_recovery_budgets: SnapshotRecoveryBudgets,
    pub data_dir: PathBuf,
    pub credential_key_path: PathBuf,
    pub(crate) backup_source: Option<crate::cluster::BackupSource>,
}

#[cfg(test)]
#[path = "state/store_metrics_tests.rs"]
mod tests;
