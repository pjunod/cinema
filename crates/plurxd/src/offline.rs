//! Durable offline-package preparation coordinator.
//!
//! JSON handlers only create intent. This loop owns the long-running work so
//! an HTTP disconnect or daemon restart cannot abandon a traveller's queue.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{collections::HashMap, time::SystemTime};

use plurx_core::domain::OfflinePackage;
use plurx_core::error::StoreError;
use plurx_core::store::offline_claim::{ClaimOutcome, OfflineClaimPolicy, OfflineClaimStore};
use plurx_core::store::offline_expiry::{OfflineExpiryPolicy, SweepOutcome, SWEEP_TICK};
use plurx_core::store::{keys, Store};

use crate::transcode::{
    OfflineProduceOutcome, OfflineSpec, OfflineSubtitle, Produced, TranscodeManager,
};

const IDLE_POLL: Duration = Duration::from_secs(2);
const PRODUCE_PASS: Duration = Duration::from_secs(6 * 60 * 60);
const DURATION_TOLERANCE_MS: i64 = 10_000;
const TRANSFER_ACTIVE_FOR: Duration = Duration::from_secs(20);
const TRANSFER_SAMPLE_TTL: Duration = Duration::from_secs(2 * 60);
const TRANSFER_PRUNE_INTERVAL: Duration = Duration::from_secs(30);
const QUALITY_HEIGHTS: [i64; 4] = [360, 480, 720, 1080];
const PREPARE_RESULTS: [&str; 3] = ["ok", "failed", "cancelled"];
const PREPARE_BUCKETS: [u64; 7] = [60, 300, 900, 3_600, 10_800, 21_600, u64::MAX];
const FAILURE_CODES: [&str; 6] = [
    "source_unavailable",
    "invalid_track",
    "encoder_failed",
    // A decode the producer could not certify. Deliberately its own label
    // rather than folded into `encoder_failed`: the encoder did not fail, and
    // an operator watching this metric needs to see the difference between a
    // machine that cannot encode and one whose decoder is producing output
    // nobody should keep.
    "decode_unhealthy",
    "subtitle_failed",
    "other",
];
const QUOTA_REASONS: [&str; 3] = ["registry", "user_bytes", "global_bytes"];

#[derive(Clone, Copy)]
pub(crate) enum OfflineQuota {
    Registry,
    UserBytes,
    GlobalBytes,
}

impl OfflineQuota {
    fn index(self) -> usize {
        match self {
            Self::Registry => 0,
            Self::UserBytes => 1,
            Self::GlobalBytes => 2,
        }
    }
}

#[derive(Clone, Copy)]
struct TransferSample {
    bytes: u64,
    last_seen: Instant,
}

struct TransferRegistry {
    samples: HashMap<String, TransferSample>,
    last_pruned: Instant,
}

/// The one owner of bounded offline counters and preparation histograms.
///
/// Prometheus history is intentionally process-local, like the existing scan
/// counters. A scraper handles resets; durable package state supplies gauges.
/// Arrays encode every permitted label value so request data can never create
/// a new series.
pub(crate) struct OfflineMetrics {
    requests: [AtomicU64; 4],
    quota_rejections: [AtomicU64; 3],
    prepare_count: [AtomicU64; 3],
    prepare_seconds: [AtomicU64; 3],
    prepare_buckets: [[AtomicU64; 7]; 3],
    prepare_work_millis: [AtomicU64; 3],
    partial_work_millis: Mutex<HashMap<String, u64>>,
    prepared_media_seconds: AtomicU64,
    prepared_bytes: AtomicU64,
    transfer_bytes: AtomicU64,
    failures: [AtomicU64; FAILURE_CODES.len()],
    cancellations: AtomicU64,
    /// `plurx_offline_claim_ticks_total{outcome}`: why each worker pass did
    /// or did not ask the authority. Four fixed values.
    claim_ticks: [AtomicU64; 4],
    /// `plurx_offline_expiry_ticks_total{outcome}`: why each expiry pass did
    /// or did not run the replicated sweep. Three fixed values.
    expiry_ticks: [AtomicU64; 3],
    transfers: Mutex<TransferRegistry>,
}

impl OfflineMetrics {
    fn new() -> Self {
        Self {
            requests: std::array::from_fn(|_| AtomicU64::new(0)),
            quota_rejections: std::array::from_fn(|_| AtomicU64::new(0)),
            prepare_count: std::array::from_fn(|_| AtomicU64::new(0)),
            prepare_seconds: std::array::from_fn(|_| AtomicU64::new(0)),
            prepare_buckets: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU64::new(0))),
            prepare_work_millis: std::array::from_fn(|_| AtomicU64::new(0)),
            partial_work_millis: Mutex::new(HashMap::new()),
            prepared_media_seconds: AtomicU64::new(0),
            prepared_bytes: AtomicU64::new(0),
            transfer_bytes: AtomicU64::new(0),
            failures: std::array::from_fn(|_| AtomicU64::new(0)),
            cancellations: AtomicU64::new(0),
            claim_ticks: std::array::from_fn(|_| AtomicU64::new(0)),
            expiry_ticks: std::array::from_fn(|_| AtomicU64::new(0)),
            transfers: Mutex::new(TransferRegistry {
                samples: HashMap::new(),
                last_pruned: Instant::now(),
            }),
        }
    }

    fn record_request(&self, height: i64) {
        if let Some(index) = QUALITY_HEIGHTS
            .iter()
            .position(|candidate| *candidate == height)
        {
            self.requests[index].fetch_add(1, Ordering::Relaxed);
        }
    }

    fn record_claim_tick(&self, outcome: ClaimOutcome) {
        self.claim_ticks[outcome.index()].fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    fn claim_ticks(&self, outcome: ClaimOutcome) -> u64 {
        self.claim_ticks[outcome.index()].load(Ordering::Relaxed)
    }

    fn record_expiry_tick(&self, outcome: SweepOutcome) {
        self.expiry_ticks[outcome.index()].fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    fn expiry_ticks(&self, outcome: SweepOutcome) -> u64 {
        self.expiry_ticks[outcome.index()].load(Ordering::Relaxed)
    }

    fn record_quota_rejection(&self, quota: OfflineQuota) {
        self.quota_rejections[quota.index()].fetch_add(1, Ordering::Relaxed);
    }

    fn record_prepare(&self, result: usize, package: &OfflinePackage) {
        let seconds = elapsed_since(package.created_at);
        self.prepare_count[result].fetch_add(1, Ordering::Relaxed);
        self.prepare_seconds[result].fetch_add(seconds, Ordering::Relaxed);
        let bucket = PREPARE_BUCKETS
            .iter()
            .position(|upper| seconds <= *upper)
            .unwrap_or(PREPARE_BUCKETS.len() - 1);
        self.prepare_buckets[result][bucket].fetch_add(1, Ordering::Relaxed);
    }

    fn accumulate_work(&self, package_id: &str, elapsed: Duration) {
        let millis = elapsed.as_millis().min(u64::MAX as u128) as u64;
        let mut partial = self
            .partial_work_millis
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let total = partial.entry(package_id.to_owned()).or_default();
        *total = total.saturating_add(millis);
    }

    fn finish_work(&self, result: usize, package_id: &str, elapsed: Duration) {
        let current = elapsed.as_millis().min(u64::MAX as u128) as u64;
        let prior = self
            .partial_work_millis
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(package_id)
            .unwrap_or(0);
        self.prepare_work_millis[result]
            .fetch_add(prior.saturating_add(current), Ordering::Relaxed);
    }

    fn forget_work(&self, package_id: &str) {
        self.partial_work_millis
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(package_id);
    }

    fn record_ready(&self, package: &OfflinePackage, media_ms: i64, bytes: i64, elapsed: Duration) {
        self.record_prepare(0, package);
        self.finish_work(0, &package.id, elapsed);
        self.prepared_media_seconds
            .fetch_add((media_ms.max(0) as u64) / 1_000, Ordering::Relaxed);
        self.prepared_bytes
            .fetch_add(bytes.max(0) as u64, Ordering::Relaxed);
    }

    fn record_failure(&self, package: &OfflinePackage, code: &str, elapsed: Duration) {
        self.record_prepare(1, package);
        self.finish_work(1, &package.id, elapsed);
        let index = FAILURE_CODES
            .iter()
            .position(|known| *known == code)
            .unwrap_or(FAILURE_CODES.len() - 1);
        self.failures[index].fetch_add(1, Ordering::Relaxed);
    }

    fn record_cancellation(&self, package: &OfflinePackage) {
        self.cancellations.fetch_add(1, Ordering::Relaxed);
        if matches!(package.state.as_str(), "queued" | "preparing") {
            self.record_prepare(2, package);
            self.finish_work(2, &package.id, Duration::ZERO);
        }
    }

    fn record_transfer(&self, package_id: &str, bytes: usize) {
        let bytes = bytes as u64;
        self.transfer_bytes.fetch_add(bytes, Ordering::Relaxed);
        let now = Instant::now();
        let mut transfers = self
            .transfers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if now.duration_since(transfers.last_pruned) >= TRANSFER_PRUNE_INTERVAL {
            transfers
                .samples
                .retain(|_, sample| now.duration_since(sample.last_seen) <= TRANSFER_SAMPLE_TTL);
            transfers.last_pruned = now;
        }
        let sample = transfers
            .samples
            .entry(package_id.to_owned())
            .or_insert(TransferSample {
                bytes: 0,
                last_seen: now,
            });
        sample.bytes = sample.bytes.saturating_add(bytes);
        sample.last_seen = now;
    }

    fn transfer_bytes(&self, package_id: &str) -> Option<u64> {
        let transfers = self
            .transfers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        transfers.samples.get(package_id).and_then(|sample| {
            (sample.last_seen.elapsed() <= TRANSFER_ACTIVE_FOR).then_some(sample.bytes)
        })
    }

    fn forget_transfer(&self, package_id: &str) {
        self.transfers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .samples
            .remove(package_id);
    }

    pub(crate) fn prometheus(&self) -> String {
        let mut out = String::from(
            "# HELP plurx_offline_requests_total New offline packages accepted, by quality.\n\
             # TYPE plurx_offline_requests_total counter\n",
        );
        for (index, height) in QUALITY_HEIGHTS.iter().enumerate() {
            let _ = writeln!(
                out,
                "plurx_offline_requests_total{{height=\"{height}\"}} {}",
                self.requests[index].load(Ordering::Relaxed)
            );
        }
        out.push_str(
            "# HELP plurx_offline_quota_rejections_total Offline requests refused by bounded quota class.\n\
             # TYPE plurx_offline_quota_rejections_total counter\n",
        );
        for (index, reason) in QUOTA_REASONS.iter().enumerate() {
            let _ = writeln!(
                out,
                "plurx_offline_quota_rejections_total{{reason=\"{reason}\"}} {}",
                self.quota_rejections[index].load(Ordering::Relaxed)
            );
        }
        out.push_str(
            "# HELP plurx_offline_prepare_seconds Time from accepted request to terminal preparation result.\n\
             # TYPE plurx_offline_prepare_seconds histogram\n",
        );
        for (result_index, result) in PREPARE_RESULTS.iter().enumerate() {
            let mut cumulative = 0;
            for (bucket_index, upper) in PREPARE_BUCKETS.iter().enumerate() {
                cumulative +=
                    self.prepare_buckets[result_index][bucket_index].load(Ordering::Relaxed);
                let le = if *upper == u64::MAX {
                    "+Inf".to_owned()
                } else {
                    upper.to_string()
                };
                let _ = writeln!(
                    out,
                    "plurx_offline_prepare_seconds_bucket{{result=\"{result}\",le=\"{le}\"}} {cumulative}"
                );
            }
            let _ = writeln!(
                out,
                "plurx_offline_prepare_seconds_sum{{result=\"{result}\"}} {}",
                self.prepare_seconds[result_index].load(Ordering::Relaxed)
            );
            let _ = writeln!(
                out,
                "plurx_offline_prepare_seconds_count{{result=\"{result}\"}} {}",
                self.prepare_count[result_index].load(Ordering::Relaxed)
            );
        }
        out.push_str(
            "# HELP plurx_offline_prepare_work_seconds_total Active server work spent on terminal offline preparations.\n\
             # TYPE plurx_offline_prepare_work_seconds_total counter\n",
        );
        for (index, result) in PREPARE_RESULTS.iter().enumerate() {
            let seconds = self.prepare_work_millis[index].load(Ordering::Relaxed) as f64 / 1_000.0;
            let _ = writeln!(
                out,
                "plurx_offline_prepare_work_seconds_total{{result=\"{result}\"}} {seconds:.3}"
            );
        }
        let _ = write!(
            out,
            "# HELP plurx_offline_prepared_media_seconds_total Media duration successfully prepared for offline viewing.\n\
             # TYPE plurx_offline_prepared_media_seconds_total counter\n\
             plurx_offline_prepared_media_seconds_total {}\n\
             # HELP plurx_offline_prepared_bytes_total Completed offline package bytes.\n\
             # TYPE plurx_offline_prepared_bytes_total counter\n\
             plurx_offline_prepared_bytes_total {}\n\
             # HELP plurx_offline_transfer_bytes_total Bytes served through offline media leases.\n\
             # TYPE plurx_offline_transfer_bytes_total counter\n\
             plurx_offline_transfer_bytes_total {}\n\
             # HELP plurx_offline_cancellations_total Offline packages cancelled before device completion.\n\
             # TYPE plurx_offline_cancellations_total counter\n\
             plurx_offline_cancellations_total {}\n",
            self.prepared_media_seconds.load(Ordering::Relaxed),
            self.prepared_bytes.load(Ordering::Relaxed),
            self.transfer_bytes.load(Ordering::Relaxed),
            self.cancellations.load(Ordering::Relaxed),
        );
        out.push_str(
            "# HELP plurx_offline_failures_total Offline preparation failures by bounded code.\n\
             # TYPE plurx_offline_failures_total counter\n",
        );
        for (index, code) in FAILURE_CODES.iter().enumerate() {
            let _ = writeln!(
                out,
                "plurx_offline_failures_total{{code=\"{code}\"}} {}",
                self.failures[index].load(Ordering::Relaxed)
            );
        }
        out.push_str(
            "# HELP plurx_offline_claim_ticks_total Offline worker passes by outcome.\n\
             # TYPE plurx_offline_claim_ticks_total counter\n",
        );
        for outcome in ClaimOutcome::ALL {
            let _ = writeln!(
                out,
                "plurx_offline_claim_ticks_total{{outcome=\"{}\"}} {}",
                outcome.as_str(),
                self.claim_ticks[outcome.index()].load(Ordering::Relaxed)
            );
        }
        out.push_str(
            "# HELP plurx_offline_expiry_ticks_total Offline expiry sweep passes by outcome.\n\
             # TYPE plurx_offline_expiry_ticks_total counter\n",
        );
        for outcome in SweepOutcome::ALL {
            let _ = writeln!(
                out,
                "plurx_offline_expiry_ticks_total{{outcome=\"{}\"}} {}",
                outcome.as_str(),
                self.expiry_ticks[outcome.index()].load(Ordering::Relaxed)
            );
        }
        out
    }
}

fn elapsed_since(created_at: i64) -> u64 {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    now.saturating_sub(created_at.max(0) as u64)
}

pub struct OfflineManager {
    store: Arc<dyn Store>,
    transcode: Arc<TranscodeManager>,
    node_id: String,
    activation: tokio::sync::Mutex<()>,
    active: tokio::sync::Mutex<HashMap<String, ActivePreparation>>,
    restart_admissions: crate::cluster::RestartAdmissions,
    metrics: Arc<OfflineMetrics>,
    /// A package this node just created for itself: claim it now rather
    /// than when the local hint or the forced claim would.
    wake: tokio::sync::Notify,
    #[cfg(test)]
    fail_next_cancel_requeue: std::sync::atomic::AtomicBool,
}

#[derive(Clone)]
struct ActivePreparation {
    cancelled: tokio_util::sync::CancellationToken,
}

impl OfflineManager {
    pub fn new(
        store: Arc<dyn Store>,
        transcode: Arc<TranscodeManager>,
        node_id: String,
        restart_admissions: crate::cluster::RestartAdmissions,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            transcode,
            node_id,
            activation: tokio::sync::Mutex::new(()),
            active: tokio::sync::Mutex::new(HashMap::new()),
            restart_admissions,
            metrics: Arc::new(OfflineMetrics::new()),
            wake: tokio::sync::Notify::new(),
            #[cfg(test)]
            fail_next_cancel_requeue: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub(crate) async fn active_preparations(&self) -> usize {
        self.active.lock().await.len()
    }

    /// A package was created on this node for this node. The worker claims
    /// on its next pass whatever its local replica shows (K-10 §3.1); a
    /// notification with no worker waiting is kept for its next wait.
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }

    /// Whether a wake is waiting for the worker, consuming it.
    #[cfg(test)]
    pub(crate) async fn take_wake(&self) -> bool {
        tokio::time::timeout(Duration::ZERO, self.wake.notified())
            .await
            .is_ok()
    }

    pub(crate) fn record_request(&self, height: i64) {
        self.metrics.record_request(height);
    }

    pub(crate) fn record_quota_rejection(&self, quota: OfflineQuota) {
        self.metrics.record_quota_rejection(quota);
    }

    pub(crate) fn record_cancellation(&self, package: &OfflinePackage) {
        self.metrics.record_cancellation(package);
    }

    pub(crate) fn record_transfer(&self, package_id: &str, bytes: usize) {
        self.metrics.record_transfer(package_id, bytes);
    }

    pub(crate) fn transfer_bytes(&self, package_id: &str) -> Option<u64> {
        self.metrics.transfer_bytes(package_id)
    }

    pub(crate) fn forget_transfer(&self, package_id: &str) {
        self.metrics.forget_transfer(package_id);
    }

    /// Store-free counter handle for the Prometheus substate.
    pub(crate) fn metrics_handle(&self) -> Arc<OfflineMetrics> {
        Arc::clone(&self.metrics)
    }

    #[cfg(test)]
    pub(crate) fn prometheus(&self) -> String {
        self.metrics.prometheus()
    }

    /// Expire the cluster's lapsed packages, and prepare the ones queued for
    /// this node.
    ///
    /// `authority` gates the *claim* and nothing else, and it is asked on
    /// every pass so a promotion needs no restart. The two halves of this loop
    /// are different kinds of work.
    ///
    /// The expiry sweep walks the whole cluster's packages and retires the
    /// ones past their deadline. It is idempotent, reaches the same answer
    /// whoever runs it, and every voter already runs it concurrently — so it
    /// stays ungated, and a learner sweeping alongside them changes nothing.
    ///
    /// `claim_next_offline_package` is not a sweep. It pops from a
    /// cluster-wide queue and binds that package to this node, creating
    /// ownership where there was none. A learner that claimed one would take
    /// work away from the voters and hold it on a node with no drain path:
    /// this release ships no learner removal, so nothing can settle that
    /// ownership afterwards.
    pub async fn run(
        self: Arc<Self>,
        authority: Arc<dyn plurx_core::cluster::coordination::ClusterJobAuthority>,
    ) {
        let store = Arc::clone(&self.store);
        self.run_with_claims(authority, store.as_ref()).await;
    }

    /// [`Self::run`] with the claim policy's two Store calls — the local
    /// queue hint and the replicated claim — taken from `claims`. Production
    /// passes this manager's own store; a test passes a replica that has not
    /// applied a new row yet, which a SQLite store never is.
    async fn run_with_claims<C>(
        self: Arc<Self>,
        authority: Arc<dyn plurx_core::cluster::coordination::ClusterJobAuthority>,
        claims: &C,
    ) where
        C: OfflineClaimStore + ?Sized,
    {
        match self
            .store
            .reset_interrupted_offline_packages(&self.node_id)
            .await
        {
            Ok(count) if count > 0 => {
                tracing::info!(count, "requeued interrupted offline packages")
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "could not recover interrupted offline packages")
            }
        }

        let mut expiry = OfflineExpiryPolicy::new();
        let mut next_expiry_pass = tokio::time::Instant::now();
        let mut policy = OfflineClaimPolicy::new();
        let mut delay = Duration::ZERO;
        loop {
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                () = self.wake.notified() => policy.wake(),
            }
            let now = tokio::time::Instant::now();
            if now >= next_expiry_pass {
                self.expiry_pass(&mut expiry, now.into_std()).await;
                next_expiry_pass = now + SWEEP_TICK;
            }
            delay = self
                .claim_pass(&mut policy, authority.as_ref(), claims)
                .await;
            // Never sleep past the next expiry pass.
            delay =
                delay.min(next_expiry_pass.saturating_duration_since(tokio::time::Instant::now()));
        }
    }

    /// One expiry pass (K-10 §3.4). The local hint comes first: while this
    /// node's replica shows no lapsed package and no forced sweep is owed,
    /// the pass proposes nothing. The replicated sweep, with the same
    /// `expires_at <= now` predicate, stays the only thing that deletes a
    /// package, so a hint can make it run for nothing but never early.
    async fn expiry_pass(&self, policy: &mut OfflineExpiryPolicy, now: Instant) {
        let now_unix = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        match policy.pass(self.store.as_ref(), now_unix, now).await {
            Ok((outcome, expired)) => {
                self.metrics.record_expiry_tick(outcome);
                if expired > 0 {
                    tracing::info!(expired, "expired lapsed offline packages");
                }
            }
            Err(error) => tracing::warn!(%error, "offline expiry sweep failed"),
        }
    }

    /// One claim pass (K-10 §3.1); returns how long to wait before the next.
    ///
    /// The local hint comes first: while nothing is visibly queued for this
    /// node and no forced claim is owed, the pass reads nothing on the
    /// authority — not the switch, and not the queue. Only a hint that fires,
    /// a local wake or the forced claim reaches the gates below and the
    /// replicated claim, which stays the only thing that binds a package.
    async fn claim_pass<C>(
        &self,
        policy: &mut OfflineClaimPolicy,
        authority: &dyn plurx_core::cluster::coordination::ClusterJobAuthority,
        claims: &C,
    ) -> Duration
    where
        C: OfflineClaimStore + ?Sized,
    {
        let now = tokio::time::Instant::now().into_std();
        if !policy.should_claim(claims, &self.node_id, now).await {
            self.metrics.record_claim_tick(ClaimOutcome::SkippedHint);
            return policy.delay();
        }
        // Disabling takes this same lock while it fences every registered
        // claim and commits the setting. A worker therefore cannot slip a
        // newly claimed producer between the disable snapshot and the
        // durable off switch.
        let activation = self.activation.lock().await;
        // Not a duplicate-work concern: claiming binds cluster-wide work to
        // this node, and a node with no vote has no way to hand it back.
        if !self.enabled().await || !authority.may_run_cluster_jobs().await {
            drop(activation);
            policy.gated(now);
            self.metrics.record_claim_tick(ClaimOutcome::Gated);
            return policy.delay();
        }
        let Some(restart_admission) = self.restart_admissions.try_admit().await else {
            drop(activation);
            policy.gated(now);
            self.metrics.record_claim_tick(ClaimOutcome::Gated);
            return policy.delay();
        };
        let package = match policy.claim(claims, &self.node_id, now).await {
            Ok((outcome, package)) => {
                self.metrics.record_claim_tick(outcome);
                package
            }
            Err(error) => {
                tracing::warn!(%error, "offline queue lookup failed");
                None
            }
        };
        let Some(package) = package else {
            drop(restart_admission);
            drop(activation);
            return policy.delay();
        };
        let cancelled = tokio_util::sync::CancellationToken::new();
        self.active.lock().await.insert(
            package.id.clone(),
            ActivePreparation {
                cancelled: cancelled.clone(),
            },
        );
        drop(activation);
        // Registration now owns the lifetime sampled by restart status.
        // Drop the admission only after that handoff is visible.
        drop(restart_admission);
        self.prepare(package.clone(), &cancelled).await;
        self.active.lock().await.remove(&package.id);
        policy.delay()
    }

    pub async fn cancel(&self, package_id: &str) {
        if let Some(active) = self.active.lock().await.get(package_id).cloned() {
            active.cancelled.cancel();
        }
    }

    /// The upgrade fence blocks new claims. Signal registered producers
    /// through their normal yield path so they retain their queued downloads.
    pub(crate) async fn yield_preparations_for_upgrade(&self) {
        for preparation in self.active.lock().await.values() {
            preparation.cancelled.cancel();
        }
    }

    async fn fence_and_cancel_all(&self) -> Result<(), StoreError> {
        #[cfg(test)]
        if self
            .fail_next_cancel_requeue
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(StoreError::Database(
                "injected offline cancellation fence failure".to_owned(),
            ));
        }
        // This replicated transaction is the linearization point for every
        // voter, not merely this process's active-worker map.
        self.store.disable_offline_packages().await?;
        let active = self
            .active
            .lock()
            .await
            .iter()
            .map(|(id, active)| (id.clone(), active.clone()))
            .collect::<Vec<_>>();
        for (_package_id, active) in active {
            active.cancelled.cancel();
        }
        Ok(())
    }

    /// Stop every producer only after its exact claim is durably stale.
    /// Rows remain queued and can resume if the feature is re-enabled. A store
    /// error leaves the affected producer running and is returned to the
    /// caller; cancellation must never outrun its publication fence.
    #[cfg(test)]
    pub async fn cancel_all(&self) -> Result<(), StoreError> {
        let _activation = self.activation.lock().await;
        self.fence_and_cancel_all().await
    }

    /// Linearize the offline kill switch with claim registration.
    pub async fn disable(&self) -> Result<(), StoreError> {
        let _activation = self.activation.lock().await;
        self.fence_and_cancel_all().await
    }

    #[cfg(test)]
    fn test_fail_next_cancel_requeue(&self) {
        self.fail_next_cancel_requeue
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    async fn enabled(&self) -> bool {
        // `stored_switch` is the one parser for a stored boolean. This site
        // read the string itself until three copies of that match existed and
        // none of them trimmed or folded case.
        plurx_core::store::stored_switch(
            self.store
                .get_setting(keys::OFFLINE_ENABLED)
                .await
                .ok()
                .flatten()
                .as_deref(),
            true,
        )
    }

    async fn prepare(
        &self,
        package: OfflinePackage,
        cancelled: &tokio_util::sync::CancellationToken,
    ) {
        let work_started = Instant::now();
        let file = match self.store.get_file(package.file_id).await {
            Ok(Some(file))
                if file.path.to_string_lossy() == package.source_path
                    && file.size == package.source_size
                    && file.mtime == package.source_mtime =>
            {
                file
            }
            Ok(_) => {
                self.fail(
                    &package,
                    "waiting_for_source",
                    "source_unavailable",
                    "The media file is no longer available on the server.",
                    work_started,
                )
                .await;
                return;
            }
            Err(error) => {
                tracing::warn!(package = %package.id, %error, "offline source lookup failed");
                self.requeue(&package, work_started).await;
                return;
            }
        };

        let mode = subtitle_mode(&package);
        let subtitle_index = native_subtitle_slot(&package)
            .or(package.subtitle_index)
            .and_then(|index| selected_subtitle_index(&package, &file, index));
        let subtitle = match (mode, subtitle_index) {
            ("none", _) => OfflineSubtitle::None,
            ("native", Some(index)) => OfflineSubtitle::Native(index),
            ("burned", Some(index)) => OfflineSubtitle::Burn(index),
            _ => {
                self.fail(
                    &package,
                    "validating",
                    "invalid_track",
                    "The selected subtitle is no longer available.",
                    work_started,
                )
                .await;
                return;
            }
        };
        let Some(effective_rate_control) =
            plurx_core::transcode::EffectiveRateControl::parse_snapshot(
                &package.effective_rate_control,
            )
        else {
            self.fail(
                &package,
                "validating",
                "invalid_rate_control",
                "The download's encoding identity is invalid.",
                work_started,
            )
            .await;
            return;
        };
        let audio_delivery = match package.audio_recipe.as_deref() {
            None => None,
            Some(snapshot) => {
                match plurx_core::playback::audio::AudioDelivery::parse_encoded_snapshot(snapshot) {
                    Some(audio) => Some(audio),
                    None => {
                        self.fail(
                            &package,
                            "validating",
                            "invalid_audio_recipe",
                            "The download's audio identity is invalid.",
                            work_started,
                        )
                        .await;
                        return;
                    }
                }
            }
        };
        let spec = OfflineSpec {
            target_height: package.target_height,
            audio_index: package.audio_index,
            subtitle,
            effective_rate_control,
            audio_delivery,
        };
        // Best-effort progress hint: fenced completion remains authoritative
        // and subsequent progress writes retry the current state.
        crate::store_result::observe(
            crate::store_result::Operation::UpdateOfflineProgressStarted,
            crate::store_result::Discard::BestEffort,
            self.store
                .update_offline_progress(
                    &package.id,
                    &self.node_id,
                    package.claim_generation,
                    "transcoding",
                    1,
                )
                .await,
        );
        let outcome = self
            .transcode
            .ensure_offline(
                &package,
                &file,
                &spec,
                Instant::now() + PRODUCE_PASS,
                cancelled,
            )
            .await;
        match outcome {
            Ok(OfflineProduceOutcome::Ready(produced))
            | Ok(OfflineProduceOutcome::Cached(produced)) => {
                self.publish_ready(&package, &file, produced, work_started)
                    .await
            }
            Ok(OfflineProduceOutcome::Yielded(_))
            | Ok(OfflineProduceOutcome::ClaimedElsewhere)
            | Ok(OfflineProduceOutcome::StoreUnavailable)
            | Ok(OfflineProduceOutcome::PolicyChanged)
            | Ok(OfflineProduceOutcome::SourceChanged) => {
                self.requeue(&package, work_started).await
            }
            Ok(OfflineProduceOutcome::HealthRefused) => {
                // Failed rather than requeued. Retrying reaches the same
                // decoder on the same source and settles the same refused
                // receipt, so a requeue here is an encode loop with a
                // spinner on the end of it. The message says what the user can
                // act on: the download is not available from this server, and
                // the reason is the server's, not their connection's.
                tracing::warn!(
                    package = %package.id,
                    "offline preparation refused: the produced generation is not health-qualified"
                );
                self.fail(
                    &package,
                    "transcoding",
                    "decode_unhealthy",
                    "This server could not produce a verified copy of this title for download.",
                    work_started,
                )
                .await;
            }
            Err(error) => {
                tracing::warn!(package = %package.id, %error, "offline preparation failed");
                self.fail(
                    &package,
                    "transcoding",
                    "encoder_failed",
                    "The server could not prepare this download.",
                    work_started,
                )
                .await;
            }
        }
    }

    async fn publish_ready(
        &self,
        package: &OfflinePackage,
        file: &plurx_core::domain::MediaFile,
        produced: Produced,
        work_started: Instant,
    ) {
        let source_duration = file.duration_ms.unwrap_or_default();
        if produced.duration_ms <= 0
            || produced.duration_ms + DURATION_TOLERANCE_MS < source_duration
        {
            self.fail(
                package,
                "publishing",
                "encoder_failed",
                "The prepared package did not contain the complete title.",
                work_started,
            )
            .await;
            return;
        }

        let mut actual_bytes = produced
            .bytes
            .saturating_add(master_playlist(package).len() as i64);
        if subtitle_mode(package) == "native" {
            let Some(index) = native_subtitle_slot(package) else {
                self.fail(
                    package,
                    "extracting_subtitles",
                    "subtitle_failed",
                    "The selected subtitle could not be included.",
                    work_started,
                )
                .await;
                return;
            };
            let sidecar =
                match subtitle_sidecar_path(self.transcode.subtitle_cache_dir(), package, index) {
                    Some(path) => tokio::fs::metadata(path).await,
                    None => Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "invalid subtitle digest",
                    )),
                };
            match sidecar {
                Ok(metadata) => {
                    actual_bytes = actual_bytes
                        .saturating_add(metadata.len() as i64)
                        .saturating_add(subtitle_playlist(produced.duration_ms).len() as i64);
                }
                Err(error) => {
                    tracing::warn!(package = %package.id, %error, "offline subtitle is missing");
                    self.fail(
                        package,
                        "extracting_subtitles",
                        "subtitle_failed",
                        "The selected subtitle could not be included.",
                        work_started,
                    )
                    .await;
                    return;
                }
            }
        }
        match self
            .store
            .mark_offline_package_ready(
                &package.id,
                &self.node_id,
                package.claim_generation,
                &produced.recipe,
                actual_bytes,
                produced.duration_ms,
            )
            .await
        {
            Ok(true) => {
                self.metrics.record_ready(
                    package,
                    produced.duration_ms,
                    actual_bytes,
                    work_started.elapsed(),
                );
                tracing::info!(
                    package = %package.id,
                    recipe = %produced.recipe,
                    bytes = actual_bytes,
                    duration_ms = produced.duration_ms,
                    "offline package ready"
                )
            }
            Ok(false) => tracing::debug!(package = %package.id, "offline package was cancelled"),
            Err(error) => {
                tracing::warn!(package = %package.id, %error, "could not publish offline state")
            }
        }
    }

    async fn requeue(&self, package: &OfflinePackage, work_started: Instant) {
        match self
            .store
            .requeue_offline_package(&package.id, &self.node_id, package.claim_generation)
            .await
        {
            Ok(true) => self
                .metrics
                .accumulate_work(&package.id, work_started.elapsed()),
            Ok(false) => self.metrics.forget_work(&package.id),
            Err(error) => {
                tracing::warn!(package = %package.id, %error, "could not requeue offline package")
            }
        }
        tokio::time::sleep(IDLE_POLL).await;
    }

    async fn fail(
        &self,
        package: &OfflinePackage,
        phase: &str,
        code: &str,
        message: &str,
        work_started: Instant,
    ) {
        match self
            .store
            .fail_offline_package(
                &package.id,
                &self.node_id,
                package.claim_generation,
                phase,
                code,
                message,
            )
            .await
        {
            Ok(true) => self
                .metrics
                .record_failure(package, code, work_started.elapsed()),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(package = %package.id, %error, "could not record offline failure")
            }
        }
    }
}

fn stored_subtitle_identity(package: &OfflinePackage) -> Option<&str> {
    package
        .subtitle_cache_identity
        .as_deref()
        .filter(|identity| *identity != plurx_core::domain::EMBEDDED_SUBTITLE_CACHE_IDENTITY)
}

// The old reader only understands the legacy ordinal fields. A saved subtitle
// has one package-local slot and leaves those fields Off for older readers.
pub(crate) fn subtitle_mode(package: &OfflinePackage) -> &str {
    if stored_subtitle_identity(package).is_some() {
        "native"
    } else {
        &package.subtitle_mode
    }
}

pub(crate) fn native_subtitle_slot(package: &OfflinePackage) -> Option<i64> {
    if stored_subtitle_identity(package).is_some() {
        Some(0)
    } else if package.subtitle_mode == "native" {
        package.subtitle_index
    } else {
        None
    }
}

pub(crate) fn selected_subtitle_index(
    package: &OfflinePackage,
    file: &plurx_core::domain::MediaFile,
    index: i64,
) -> Option<i64> {
    if let Some(digest) = stored_subtitle_identity(package) {
        let embedded = file
            .subtitle_streams
            .len()
            .checked_sub(file.downloaded_subtitles.len())?;
        let offset = file
            .downloaded_subtitles
            .iter()
            .position(|track| crate::subtitles::stored_subtitle_digest(track) == digest)?;
        return i64::try_from(embedded + offset).ok();
    }
    // Old packages and embedded streams use the source's immutable ordinal.
    // A downloaded slot without a snapshot cannot safely be rebuilt.
    (file.downloaded_subtitle(index).is_none()
        && file
            .subtitle_streams
            .iter()
            .any(|track| track.index == index))
    .then_some(index)
}

pub(crate) fn subtitle_sidecar_path(
    dir: &std::path::Path,
    package: &OfflinePackage,
    index: i64,
) -> Option<std::path::PathBuf> {
    if let Some(digest) = stored_subtitle_identity(package) {
        return crate::subtitles::stored_vtt_path(
            dir,
            package.file_id,
            package.source_size,
            package.source_mtime,
            digest,
        );
    }
    Some(crate::subtitles::vtt_path_for_identity(
        dir,
        package.file_id,
        index,
        package.source_size,
        package.source_mtime,
    ))
}

pub fn master_playlist(package: &OfflinePackage) -> String {
    let rung = crate::transcode::ladder(Some(package.target_height))
        .into_iter()
        .find(|rung| rung.height == package.target_height);
    let (peak, average) = rung
        .map(|rung| (rung.peak_kbps * 1000, rung.total_kbps * 1000))
        .unwrap_or((1, 1));
    let subtitles = native_subtitle_slot(package).map(|index| {
        let language = package.subtitle_language.as_deref().unwrap_or("und");
        format!(
            "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"Downloaded\",\
                 DEFAULT=YES,AUTOSELECT=YES,FORCED=NO,LANGUAGE=\"{language}\",\
                 URI=\"subs/{index}/index.m3u8\"\n"
        )
    });
    let has_subtitles = subtitles.is_some();
    let resolution = match (package.output_width, package.output_height) {
        (Some(width), Some(height)) if width > 0 && height > 0 => {
            format!(",RESOLUTION={width}x{height}")
        }
        _ => String::new(),
    };
    format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n{}#EXT-X-STREAM-INF:BANDWIDTH={peak},\
         AVERAGE-BANDWIDTH={average},CLOSED-CAPTIONS=NONE{}{resolution}\nindex.m3u8\n",
        subtitles.unwrap_or_default(),
        if has_subtitles {
            ",SUBTITLES=\"subs\""
        } else {
            ""
        },
    )
}

pub fn subtitle_playlist(duration_ms: i64) -> String {
    let target = ((duration_ms.max(1) + 999) / 1000).max(1);
    format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{target}\n\
         #EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n\
         #EXTINF:{:.6},\nseg00000.vtt\n#EXT-X-ENDLIST\n",
        duration_ms.max(1) as f64 / 1000.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    use plurx_core::domain::{
        ItemKind, LibraryKind, NewItem, NewLibrary, NewOfflinePackage, OfflineCreateOutcome,
        ProbeResult, SubtitleStream,
    };
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::{
        ArtifactQualification, EffectiveRateControl, EncoderCaps, Pipeline,
    };

    struct Fixture {
        manager: Arc<OfflineManager>,
        store: Arc<dyn Store>,
        file: plurx_core::domain::MediaFile,
        user_id: i64,
        _root: tempfile::TempDir,
    }

    async fn seeded_fixture() -> Fixture {
        let root = crate::test_tempdir().expect("root");
        let source = root.path().join("movie.mkv");
        std::fs::write(&source, b"offline lifecycle fixture").expect("source");
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let user = store
            .create_user("traveller", "hash", false)
            .await
            .expect("user");
        let library = store
            .create_library(&NewLibrary {
                name: "Offline".into(),
                kind: LibraryKind::Movies,
                paths: vec![root.path().to_path_buf()],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Flight".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let file_id = store
            .upsert_file(
                item,
                &source.to_string_lossy(),
                25,
                7,
                &ProbeResult {
                    duration_ms: Some(90_000),
                    container: Some("mkv".into()),
                    video_codec: Some("hevc".into()),
                    width: Some(1920),
                    height: Some(1080),
                    subtitle_streams: vec![SubtitleStream {
                        index: 4,
                        codec: "subrip".into(),
                        language: Some("eng".into()),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            )
            .await
            .expect("file");
        let file = store
            .get_file(file_id)
            .await
            .expect("file lookup")
            .expect("file");
        let transcode = Arc::new(TranscodeManager::new(
            Arc::clone(&store),
            root.path().join("transcode"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        ));
        let manager = OfflineManager::new(
            Arc::clone(&store),
            transcode,
            "test-node".into(),
            crate::cluster::RestartAdmissions::for_fence(crate::serving_fence::ServingFence::new(
                plurx_core::cluster::migration::status::ReplicationMonitor::sqlite()
                    .metrics_handle(),
            )),
        );
        Fixture {
            manager,
            store,
            file,
            user_id: user.id,
            _root: root,
        }
    }

    async fn seeded_recovery_fixture() -> Fixture {
        let mut fixture = seeded_fixture().await;
        fixture
            .store
            .put_setting(plurx_core::store::keys::HWACCEL, "videotoolbox")
            .await
            .expect("select hardware decode path");
        let caps = EncoderCaps {
            videotoolbox: true,
            ..Default::default()
        };
        let transcode = Arc::new(
            TranscodeManager::new(
                Arc::clone(&fixture.store),
                fixture._root.path().join("recovery-transcode"),
                caps,
                Pipeline::Cpu,
            )
            .with_cache(
                fixture._root.path().join("recovery-cache"),
                "ffmpeg version 6.1.1-offline-manager-test".into(),
                "test-node".into(),
            ),
        );
        transcode.test_publish_artifact_qualification(ArtifactQualification::HealthQualified);
        // This fixture proves the operator-enabled recovery path. Recovery is
        // now controlled by the direct Developer switch, so qualification
        // evidence alone must not silently authorize it in tests either.
        transcode.set_automatic_decoder_recovery(true);
        fixture.manager = OfflineManager::new(
            Arc::clone(&fixture.store),
            transcode,
            "test-node".into(),
            crate::cluster::RestartAdmissions::for_fence(crate::serving_fence::ServingFence::new(
                plurx_core::cluster::migration::status::ReplicationMonitor::sqlite()
                    .metrics_handle(),
            )),
        );
        fixture
    }

    async fn claimed_package(
        fixture: &Fixture,
        id: &str,
        subtitle_mode: &str,
        subtitle_index: Option<i64>,
    ) -> OfflinePackage {
        let package = NewOfflinePackage {
            audio_recipe: None,
            id: id.into(),
            request_id: format!("request-{id}"),
            user_id: fixture.user_id,
            file_id: fixture.file.id,
            node_id: "test-node".into(),
            source_path: fixture.file.path.to_string_lossy().into_owned(),
            source_size: fixture.file.size,
            source_mtime: fixture.file.mtime,
            effective_rate_control: EffectiveRateControl::Vbr.snapshot_value(),
            target_height: 720,
            output_width: Some(1280),
            output_height: Some(720),
            audio_index: None,
            audio_offset_ms: 0,
            subtitle_index,
            subtitle_language: subtitle_index.map(|_| "en".into()),
            subtitle_cache_identity: None,
            subtitle_mode: subtitle_mode.into(),
            estimated_bytes: 100,
            reserved_bytes: 120,
            expires_at: i64::MAX,
        };
        assert!(matches!(
            fixture
                .store
                .create_offline_package(&package, 10, 1_000, 2_000)
                .await
                .expect("create package"),
            OfflineCreateOutcome::Created(_)
        ));
        fixture
            .store
            .claim_next_offline_package("test-node")
            .await
            .expect("claim package")
            .expect("queued package")
    }

    /// The gate's answer, movable while the loop that holds it keeps running.
    struct MovableAuthority(std::sync::atomic::AtomicBool);

    #[plurx_core::cluster::coordination::cluster_job_async_trait]
    impl plurx_core::cluster::coordination::ClusterJobAuthority for MovableAuthority {
        async fn may_run_cluster_jobs(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn voter_authority() -> Arc<dyn plurx_core::cluster::coordination::ClusterJobAuthority> {
        Arc::new(MovableAuthority(std::sync::atomic::AtomicBool::new(true)))
    }

    async fn stored_package(fixture: &Fixture, id: &str) -> OfflinePackage {
        fixture
            .store
            .offline_package_for_user(id, fixture.user_id)
            .await
            .expect("package lookup")
            .expect("package")
    }

    fn produced(duration_ms: i64, bytes: i64) -> Produced {
        Produced {
            recipe: "recipe-under-test".into(),
            bytes,
            duration_ms,
            segments: 2,
            parts: 1,
        }
    }

    fn package(mode: &str, index: Option<i64>) -> OfflinePackage {
        OfflinePackage {
            audio_recipe: None,
            id: "pkg".into(),
            request_id: "request".into(),
            user_id: 1,
            file_id: 2,
            node_id: "node".into(),
            source_path: "/media/movie.mkv".into(),
            source_size: 3,
            source_mtime: 4,
            recipe_hash: None,
            claim_generation: 1,
            decoder_recovery_state: "primary".into(),
            alternate_recipe_hash: None,
            effective_rate_control: "vbr".into(),
            target_height: 720,
            output_width: Some(1280),
            output_height: Some(720),
            audio_index: Some(0),
            audio_offset_ms: 0,
            subtitle_index: index,
            subtitle_language: index.map(|_| "en".to_owned()),
            subtitle_cache_identity: None,
            subtitle_mode: mode.into(),
            state: "preparing".into(),
            phase: "transcoding".into(),
            progress_millis: 0,
            estimated_bytes: 1,
            reserved_bytes: 2,
            actual_bytes: None,
            duration_ms: None,
            error_code: None,
            error_message: None,
            created_at: 0,
            updated_at: 0,
            last_access_at: 0,
            expires_at: 1,
        }
    }

    #[test]
    fn master_advertises_only_the_selected_native_subtitle() {
        let master = master_playlist(&package("native", Some(7)));
        assert!(master.contains("SUBTITLES=\"subs\""), "{master}");
        assert!(master.contains("subs/7/index.m3u8"), "{master}");
        assert!(master.contains("LANGUAGE=\"en\""), "{master}");
        assert!(master.contains("RESOLUTION=1280x720"), "{master}");
        assert!(!master.contains("CODECS="), "{master}");

        let mut plain = package("none", None);
        plain.target_height = 999;
        plain.output_width = None;
        plain.output_height = None;
        let master = master_playlist(&plain);
        assert!(
            master.contains("BANDWIDTH=1,AVERAGE-BANDWIDTH=1"),
            "{master}"
        );
        assert!(!master.contains("SUBTITLES="), "{master}");
        assert!(!master.contains("RESOLUTION="), "{master}");
    }

    #[tokio::test]
    async fn offline_saved_subtitle_keeps_its_bytes_when_the_original_ordinal_moves() {
        use plurx_core::domain::{DownloadedSubtitle, SubtitleStream};

        let fixture = seeded_fixture().await;
        let mut file = fixture.file.clone();
        let selected = DownloadedSubtitle {
            source_size: file.size,
            source_mtime: file.mtime,
            provider_file_id: 20,
            transcription: None,
            text_translation: None,
            language: "en".into(),
            title: "Selected".into(),
            hearing_impaired: false,
            forced: false,
            vtt: "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nSelected\n".into(),
        };
        let mut other = selected.clone();
        other.provider_file_id = 21;
        other.vtt = other.vtt.replace("Selected", "Different caption");
        file.subtitle_streams = vec![SubtitleStream {
            index: 0,
            codec: "webvtt".into(),
            ..Default::default()
        }];
        file.downloaded_subtitles = vec![selected.clone()];
        let mut package = package("none", None);
        package.file_id = file.id;
        package.source_size = file.size;
        package.source_mtime = file.mtime;
        package.subtitle_cache_identity = Some(crate::subtitles::stored_subtitle_digest(&selected));
        package.subtitle_language = Some("en".into());
        assert!(master_playlist(&package).contains("subs/0/index.m3u8"));
        let mut without_identity = package.clone();
        without_identity.subtitle_cache_identity = None;
        assert!(!master_playlist(&without_identity).contains("SUBTITLES="));
        let cache = fixture.manager.transcode.subtitle_cache_dir();
        let bound = subtitle_sidecar_path(cache, &package, 0)
            .expect("package binds the selected subtitle sidecar");
        assert_eq!(bound, crate::subtitles::vtt_path(cache, &file, 0));

        file.subtitle_streams.push(SubtitleStream {
            index: 1,
            codec: "webvtt".into(),
            ..Default::default()
        });
        file.downloaded_subtitles.insert(0, other);
        assert_eq!(selected_subtitle_index(&package, &file, 0), Some(1));
        assert_ne!(bound, crate::subtitles::vtt_path(cache, &file, 0));
        assert_eq!(bound, crate::subtitles::vtt_path(cache, &file, 1));
        file.subtitle_streams.pop();
        file.downloaded_subtitles.pop();
        assert_eq!(selected_subtitle_index(&package, &file, 0), None);
    }

    #[test]
    fn subtitle_package_is_one_complete_vod_segment() {
        let playlist = subtitle_playlist(90_500);
        assert!(playlist.contains("#EXT-X-TARGETDURATION:91"));
        assert!(playlist.contains("#EXTINF:90.500000"));
        assert!(playlist.ends_with("#EXT-X-ENDLIST\n"));
    }

    #[test]
    fn metrics_have_only_the_declared_bounded_labels() {
        let metrics = OfflineMetrics::new();
        let mut ready = package("none", None);
        ready.id = "secret-package-id".into();
        ready.created_at = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("clock")
            .as_secs() as i64
            - 120;
        metrics.record_request(720);
        metrics.record_request(999); // An unadvertised height creates no label.
        metrics.record_quota_rejection(OfflineQuota::Registry);
        metrics.record_quota_rejection(OfflineQuota::UserBytes);
        metrics.record_quota_rejection(OfflineQuota::GlobalBytes);
        metrics.accumulate_work(&ready.id, Duration::from_millis(500));
        metrics.record_ready(&ready, 90_000, 400, Duration::from_millis(1_500));
        metrics.record_transfer(&ready.id, 123);

        let mut failed = ready.clone();
        failed.id = "another-secret".into();
        metrics.record_failure(&failed, "unexpected_dynamic_code", Duration::from_secs(3));
        let mut cancelled = ready.clone();
        cancelled.state = "preparing".into();
        metrics.record_cancellation(&cancelled);
        let mut completed = ready.clone();
        completed.id = "completed-package".into();
        completed.state = "ready".into();
        metrics.record_cancellation(&completed);
        metrics.accumulate_work("forgotten-package", Duration::from_millis(50));
        metrics.forget_work("forgotten-package");

        assert_eq!(metrics.transfer_bytes(&ready.id), Some(123));
        let text = metrics.prometheus();
        assert!(text.contains("plurx_offline_requests_total{height=\"720\"} 1"));
        assert!(!text.contains("height=\"999\""));
        assert!(text.contains("plurx_offline_quota_rejections_total{reason=\"global_bytes\"} 1"));
        assert!(text.contains("plurx_offline_prepare_seconds_count{result=\"ok\"} 1"));
        assert!(text.contains("plurx_offline_prepare_seconds_count{result=\"failed\"} 1"));
        assert!(text.contains("plurx_offline_prepare_seconds_count{result=\"cancelled\"} 1"));
        assert!(text.contains("plurx_offline_prepare_work_seconds_total{result=\"ok\"} 2.000"));
        assert!(text.contains("plurx_offline_failures_total{code=\"other\"} 1"));
        assert!(text.contains("plurx_offline_transfer_bytes_total 123"));
        assert!(!text.contains(&ready.id));
        assert!(!text.contains(&failed.id));

        metrics.forget_transfer(&ready.id);
        assert_eq!(metrics.transfer_bytes(&ready.id), None);
    }

    #[tokio::test]
    async fn cancellation_signals_one_or_every_active_preparation() {
        let fixture = seeded_fixture().await;
        let first = tokio_util::sync::CancellationToken::new();
        let second = tokio_util::sync::CancellationToken::new();
        fixture.manager.active.lock().await.insert(
            "first".into(),
            ActivePreparation {
                cancelled: first.clone(),
            },
        );
        fixture.manager.active.lock().await.insert(
            "second".into(),
            ActivePreparation {
                cancelled: second.clone(),
            },
        );

        fixture.manager.cancel("first").await;
        assert!(first.is_cancelled());
        assert!(!second.is_cancelled());
        fixture.manager.cancel("missing").await;

        fixture.manager.cancel_all().await.expect("cancel all");
        assert!(second.is_cancelled());
    }

    #[tokio::test]
    async fn disable_refuses_to_cancel_or_commit_off_without_a_durable_fence() {
        let fixture = seeded_fixture().await;
        let package = claimed_package(&fixture, "disable-fence", "none", None).await;
        let cancelled = tokio_util::sync::CancellationToken::new();
        fixture.manager.active.lock().await.insert(
            package.id.clone(),
            ActivePreparation {
                cancelled: cancelled.clone(),
            },
        );

        fixture.manager.test_fail_next_cancel_requeue();
        assert!(fixture.manager.disable().await.is_err());
        assert!(!cancelled.is_cancelled());
        assert_eq!(
            stored_package(&fixture, &package.id).await.state,
            "preparing"
        );
        assert!(fixture.manager.enabled().await);

        fixture.manager.disable().await.expect("retry disable");
        assert!(cancelled.is_cancelled());
        assert_eq!(stored_package(&fixture, &package.id).await.state, "queued");
        assert!(!fixture.manager.enabled().await);
    }

    /// A node with no vote expires the cluster's packages but claims none of
    /// them, and a promoted one starts claiming without a restart.
    ///
    /// The two halves of the loop are different kinds of work and only one is
    /// gated. The expiry sweep is idempotent and cluster-wide by design —
    /// every voter runs it concurrently already. `claim_next_offline_package`
    /// pops from a cluster-wide queue and binds the package to this node,
    /// creating ownership on a node that this release cannot remove.
    #[tokio::test]
    async fn a_node_without_a_vote_expires_packages_but_claims_none() {
        let fixture = seeded_fixture().await;
        let queued = claimed_package(&fixture, "gated", "none", None).await;
        assert!(fixture
            .store
            .requeue_offline_package(&queued.id, "test-node", queued.claim_generation)
            .await
            .expect("return it to the queue"));
        assert_eq!(stored_package(&fixture, "gated").await.state, "queued");

        // A second package, already past its deadline, so the ungated sweep
        // has something to prove it still runs. Expiry deletes the row.
        let lapsed = NewOfflinePackage {
            audio_recipe: None,
            id: "lapsed".into(),
            request_id: "request-lapsed".into(),
            user_id: fixture.user_id,
            file_id: fixture.file.id,
            node_id: "test-node".into(),
            source_path: fixture.file.path.to_string_lossy().into_owned(),
            source_size: fixture.file.size,
            source_mtime: fixture.file.mtime,
            effective_rate_control: EffectiveRateControl::Vbr.snapshot_value(),
            target_height: 720,
            output_width: Some(1280),
            output_height: Some(720),
            audio_index: None,
            audio_offset_ms: 0,
            subtitle_index: None,
            subtitle_language: None,
            subtitle_cache_identity: None,
            subtitle_mode: "none".into(),
            estimated_bytes: 100,
            reserved_bytes: 120,
            expires_at: 1,
        };
        assert!(matches!(
            fixture
                .store
                .create_offline_package(&lapsed, 10, 1_000, 2_000)
                .await
                .expect("create the second package"),
            OfflineCreateOutcome::Created(_)
        ));

        let authority = Arc::new(MovableAuthority(std::sync::atomic::AtomicBool::new(false)));
        let task = tokio::spawn(Arc::clone(&fixture.manager).run(Arc::clone(&authority)
            as Arc<dyn plurx_core::cluster::coordination::ClusterJobAuthority>));

        // The sweep runs on the first pass and is not gated.
        let swept = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let present = fixture
                    .store
                    .offline_package_for_user("lapsed", fixture.user_id)
                    .await
                    .expect("package lookup")
                    .is_some();
                if !present {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        swept.expect("the expiry sweep is cluster-wide and stays ungated");

        // The claim does not.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            stored_package(&fixture, "gated").await.state,
            "queued",
            "a node with no vote must not bind cluster-wide work to itself"
        );

        authority.0.store(true, Ordering::SeqCst);
        let claimed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if stored_package(&fixture, "gated").await.state != "queued" {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        claimed.expect("a promoted node claims without a restart");

        task.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn restart_requeues_interrupted_work_even_while_offline_is_disabled() {
        let fixture = seeded_fixture().await;
        let package = claimed_package(&fixture, "restart", "none", None).await;
        assert_eq!(package.state, "preparing");
        fixture
            .store
            .put_setting(keys::OFFLINE_ENABLED, "off")
            .await
            .expect("disable offline");

        let task = tokio::spawn(Arc::clone(&fixture.manager).run(voter_authority()));
        for _ in 0..20 {
            tokio::task::yield_now().await;
            if stored_package(&fixture, "restart").await.state == "queued" {
                break;
            }
        }
        assert_eq!(stored_package(&fixture, "restart").await.state, "queued");
        assert!(!fixture.manager.enabled().await);
        task.abort();
    }

    /// The preparer reads the stored switch the same way the settings page and
    /// the offline API read it.
    ///
    /// This is the third of three readers, and it was the one nothing covered:
    /// the test above stores lowercase `off`, which the hand-written
    /// `matches!` this reader used to carry also read as disabled, so that
    /// reader could have been left behind entirely and the suite would still
    /// have been green. Case and surrounding whitespace are the whole point —
    /// they are what the three copies disagreed about — so they are what this
    /// asserts.
    #[tokio::test(start_paused = true)]
    async fn the_preparer_reads_the_stored_switch_the_way_every_other_reader_does() {
        let fixture = seeded_fixture().await;
        for (stored, expected) in [
            ("0", false),
            ("false", false),
            (" OFF ", false),
            ("No", false),
            ("True", true),
            ("1", true),
            ("ON", true),
            ("", true),
        ] {
            fixture
                .store
                .put_setting(keys::OFFLINE_ENABLED, stored)
                .await
                .expect("store the switch");
            assert_eq!(
                fixture.manager.enabled().await,
                expected,
                "the preparer reads {stored:?} as {expected}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn queue_marks_a_changed_source_failed_and_keeps_the_typed_reason() {
        let fixture = seeded_fixture().await;
        let mut package = claimed_package(&fixture, "changed-source", "none", None).await;
        assert!(fixture
            .store
            .requeue_offline_package(&package.id, "test-node", package.claim_generation)
            .await
            .expect("requeue"));
        package.source_mtime += 1;
        fixture
            .store
            .delete_offline_package(&package.id, fixture.user_id)
            .await
            .expect("delete original package");
        let replacement = NewOfflinePackage {
            audio_recipe: None,
            id: package.id.clone(),
            request_id: package.request_id.clone(),
            user_id: package.user_id,
            file_id: package.file_id,
            node_id: package.node_id.clone(),
            source_path: package.source_path.clone(),
            source_size: package.source_size,
            source_mtime: package.source_mtime,
            effective_rate_control: package.effective_rate_control.clone(),
            target_height: package.target_height,
            output_width: package.output_width,
            output_height: package.output_height,
            audio_index: package.audio_index,
            audio_offset_ms: package.audio_offset_ms,
            subtitle_index: package.subtitle_index,
            subtitle_language: package.subtitle_language.clone(),
            subtitle_cache_identity: package.subtitle_cache_identity.clone(),
            subtitle_mode: package.subtitle_mode.clone(),
            estimated_bytes: package.estimated_bytes,
            reserved_bytes: package.reserved_bytes,
            expires_at: i64::MAX,
        };
        fixture
            .store
            .create_offline_package(&replacement, 10, 1_000, 2_000)
            .await
            .expect("replace package");

        assert_eq!(
            stored_package(&fixture, "changed-source").await.state,
            "queued"
        );
        // One queue pass awaits both the claim and the durable failure write.
        fixture
            .manager
            .claim_pass(
                &mut OfflineClaimPolicy::new(),
                voter_authority().as_ref(),
                fixture.store.as_ref(),
            )
            .await;
        let failed = stored_package(&fixture, "changed-source").await;
        assert_eq!(failed.state, "failed");
        assert_eq!(failed.phase, "waiting_for_source");
        assert_eq!(failed.error_code.as_deref(), Some("source_unavailable"));
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_production_returns_to_the_durable_queue() {
        let fixture = seeded_fixture().await;
        let package = claimed_package(&fixture, "yielded", "native", Some(4)).await;
        let cancelled = tokio_util::sync::CancellationToken::new();
        fixture.manager.active.lock().await.insert(
            package.id.clone(),
            ActivePreparation {
                cancelled: cancelled.clone(),
            },
        );
        fixture.manager.yield_preparations_for_upgrade().await;
        assert!(cancelled.is_cancelled());

        fixture.manager.prepare(package, &cancelled).await;

        let queued = stored_package(&fixture, "yielded").await;
        assert_eq!(queued.state, "queued");
        assert_eq!(queued.phase, "waiting_for_encoder");
        assert!(fixture.manager.enabled().await);
    }

    #[tokio::test]
    async fn decoder_recovery_survives_offline_manager_requeue_and_terminal_handoff() {
        let fixture = seeded_recovery_fixture().await;
        fixture.manager.transcode.test_script_offline_production([
            OfflineProduceOutcome::HealthRefused,
            OfflineProduceOutcome::Yielded("production_interrupted"),
            OfflineProduceOutcome::HealthRefused,
        ]);
        let package = claimed_package(&fixture, "manager-recovery", "none", None).await;

        fixture
            .manager
            .prepare(package, &tokio_util::sync::CancellationToken::new())
            .await;
        let queued = stored_package(&fixture, "manager-recovery").await;
        assert_eq!(queued.state, "queued", "{queued:?}");
        assert_eq!(queued.decoder_recovery_state, "alternate");
        let alternate = queued
            .alternate_recipe_hash
            .clone()
            .expect("durable alternate recipe");
        let first_attempts = fixture.manager.transcode.test_offline_produced_recipes();
        assert_eq!(first_attempts.len(), 2);
        assert_ne!(first_attempts[0], alternate);
        assert_eq!(first_attempts[1], alternate);

        let resumed = fixture
            .store
            .claim_next_offline_package("test-node")
            .await
            .expect("reclaim recovered package")
            .expect("recovered package");
        fixture
            .manager
            .prepare(resumed, &tokio_util::sync::CancellationToken::new())
            .await;
        let failed = stored_package(&fixture, "manager-recovery").await;
        assert_eq!(failed.state, "failed");
        assert_eq!(failed.error_code.as_deref(), Some("decode_unhealthy"));
        assert_eq!(
            fixture.manager.transcode.test_offline_produced_recipes(),
            vec![first_attempts[0].clone(), alternate.clone(), alternate],
            "the shipping coordinator must hand the consumed alternate back to the worker without retrying primary"
        );
    }

    #[tokio::test]
    async fn invalid_persisted_selection_and_rate_control_fail_before_encoding() {
        let fixture = seeded_fixture().await;
        let invalid_track = claimed_package(&fixture, "invalid-track", "native", None).await;
        fixture
            .manager
            .prepare(invalid_track, &tokio_util::sync::CancellationToken::new())
            .await;
        let invalid_track = stored_package(&fixture, "invalid-track").await;
        assert_eq!(invalid_track.state, "failed");
        assert_eq!(invalid_track.phase, "validating");
        assert_eq!(invalid_track.error_code.as_deref(), Some("invalid_track"));

        let fixture = seeded_fixture().await;
        let mut invalid_rate = claimed_package(&fixture, "invalid-rate", "burned", Some(4)).await;
        invalid_rate.effective_rate_control = "not-a-rate-control".into();
        fixture
            .manager
            .prepare(invalid_rate, &tokio_util::sync::CancellationToken::new())
            .await;
        let invalid_rate = stored_package(&fixture, "invalid-rate").await;
        assert_eq!(invalid_rate.state, "failed");
        assert_eq!(
            invalid_rate.error_code.as_deref(),
            Some("invalid_rate_control")
        );
    }

    #[tokio::test]
    async fn encoder_setup_failure_is_a_typed_terminal_state() {
        let fixture = seeded_fixture().await;
        let package = claimed_package(&fixture, "encoder-failure", "none", None).await;

        fixture
            .manager
            .prepare(package, &tokio_util::sync::CancellationToken::new())
            .await;

        let failed = stored_package(&fixture, "encoder-failure").await;
        assert_eq!(failed.state, "failed");
        assert_eq!(failed.phase, "transcoding");
        assert_eq!(failed.error_code.as_deref(), Some("encoder_failed"));
    }

    #[tokio::test]
    async fn complete_video_publication_moves_preparing_to_ready_with_verified_state() {
        let fixture = seeded_fixture().await;
        let package = claimed_package(&fixture, "ready-video", "none", None).await;
        assert!(fixture
            .store
            .set_offline_package_recipe(
                &package.id,
                "test-node",
                package.claim_generation,
                "recipe-under-test",
            )
            .await
            .expect("bind ready-video recipe"));

        fixture
            .manager
            .publish_ready(
                &package,
                &fixture.file,
                produced(90_000, 400),
                Instant::now(),
            )
            .await;

        let ready = stored_package(&fixture, "ready-video").await;
        assert_eq!(ready.state, "ready");
        assert_eq!(ready.phase, "ready");
        assert_eq!(ready.recipe_hash.as_deref(), Some("recipe-under-test"));
        assert_eq!(ready.duration_ms, Some(90_000));
        assert_eq!(
            ready.actual_bytes,
            Some(400 + master_playlist(&package).len() as i64)
        );
        assert!(fixture
            .manager
            .prometheus()
            .contains("plurx_offline_prepare_seconds_count{result=\"ok\"} 1"));
    }

    #[tokio::test]
    async fn incomplete_or_missing_subtitle_publication_never_reports_ready() {
        let fixture = seeded_fixture().await;
        let package = claimed_package(&fixture, "short-video", "none", None).await;
        fixture
            .manager
            .publish_ready(
                &package,
                &fixture.file,
                produced(70_000, 300),
                Instant::now(),
            )
            .await;
        let failed = stored_package(&fixture, "short-video").await;
        assert_eq!(failed.state, "failed");
        assert_eq!(failed.phase, "publishing");

        let fixture = seeded_fixture().await;
        let package = claimed_package(&fixture, "missing-index", "native", None).await;
        fixture
            .manager
            .publish_ready(
                &package,
                &fixture.file,
                produced(90_000, 300),
                Instant::now(),
            )
            .await;
        let failed = stored_package(&fixture, "missing-index").await;
        assert_eq!(failed.state, "failed");
        assert_eq!(failed.phase, "extracting_subtitles");
        assert_eq!(failed.error_code.as_deref(), Some("subtitle_failed"));

        let fixture = seeded_fixture().await;
        let package = claimed_package(&fixture, "missing-sidecar", "native", Some(4)).await;
        fixture
            .manager
            .publish_ready(
                &package,
                &fixture.file,
                produced(90_000, 300),
                Instant::now(),
            )
            .await;
        let failed = stored_package(&fixture, "missing-sidecar").await;
        assert_eq!(failed.state, "failed");
        assert_eq!(failed.phase, "extracting_subtitles");
    }

    #[tokio::test]
    async fn native_subtitle_publication_counts_the_complete_rendition() {
        let fixture = seeded_fixture().await;
        let package = claimed_package(&fixture, "native-ready", "native", Some(4)).await;
        assert!(fixture
            .store
            .set_offline_package_recipe(
                &package.id,
                "test-node",
                package.claim_generation,
                "recipe-under-test",
            )
            .await
            .expect("bind native-ready recipe"));
        let sidecar = crate::subtitles::vtt_path_for_identity(
            fixture.manager.transcode.subtitle_cache_dir(),
            package.file_id,
            4,
            package.source_size,
            package.source_mtime,
        );
        tokio::fs::create_dir_all(sidecar.parent().expect("sidecar parent"))
            .await
            .expect("sidecar parent");
        tokio::fs::write(&sidecar, b"WEBVTT\n\n")
            .await
            .expect("sidecar");

        fixture
            .manager
            .publish_ready(
                &package,
                &fixture.file,
                produced(90_000, 400),
                Instant::now(),
            )
            .await;

        let ready = stored_package(&fixture, "native-ready").await;
        let expected = 400
            + master_playlist(&package).len() as i64
            + b"WEBVTT\n\n".len() as i64
            + subtitle_playlist(90_000).len() as i64;
        assert_eq!(ready.state, "ready");
        assert_eq!(ready.actual_bytes, Some(expected));
    }

    /// A package queued for `test-node` whose source no longer matches, so a
    /// claim is visible at once: preparation fails it `waiting_for_source`
    /// without starting an encoder.
    async fn queue_stale_package(fixture: &Fixture, id: &str) {
        let package = NewOfflinePackage {
            audio_recipe: None,
            id: id.into(),
            request_id: format!("request-{id}"),
            user_id: fixture.user_id,
            file_id: fixture.file.id,
            node_id: "test-node".into(),
            source_path: fixture.file.path.to_string_lossy().into_owned(),
            source_size: fixture.file.size,
            source_mtime: fixture.file.mtime + 1,
            effective_rate_control: EffectiveRateControl::Vbr.snapshot_value(),
            target_height: 720,
            output_width: Some(1280),
            output_height: Some(720),
            audio_index: None,
            audio_offset_ms: 0,
            subtitle_index: None,
            subtitle_language: None,
            subtitle_cache_identity: None,
            subtitle_mode: "none".into(),
            estimated_bytes: 100,
            reserved_bytes: 120,
            expires_at: i64::MAX,
        };
        assert!(matches!(
            fixture
                .store
                .create_offline_package(&package, 10, 1_000, 2_000)
                .await
                .expect("create package"),
            OfflineCreateOutcome::Created(_)
        ));
    }

    /// How long, on the virtual clock, until `id` leaves the queue.
    async fn time_to_claim(fixture: &Fixture, id: &str, limit: Duration) -> Duration {
        let start = tokio::time::Instant::now();
        while stored_package(fixture, id).await.state == "queued" {
            assert!(
                start.elapsed() <= limit,
                "{id} was still queued after {limit:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        start.elapsed()
    }

    /// K-10 §3.1: an idle worker asks the authority only on the forced
    /// interval.
    ///
    /// Ten minutes over an empty queue used to be 300 replicated claims (one
    /// every 2 s). The local hint now answers every pass, and the claim runs
    /// at start and then once every 30 s: 20 or 21, depending on whether the
    /// last one lands inside the window.
    #[tokio::test(start_paused = true)]
    async fn claim_an_idle_worker_asks_the_authority_only_on_the_forced_interval() {
        let fixture = seeded_fixture().await;
        let task = tokio::spawn(Arc::clone(&fixture.manager).run(voter_authority()));
        tokio::time::sleep(Duration::from_secs(600)).await;
        let metrics = &fixture.manager.metrics;
        let claims = metrics.claim_ticks(ClaimOutcome::Claimed)
            + metrics.claim_ticks(ClaimOutcome::EmptyClaim);
        assert!(
            (20..=21).contains(&claims),
            "{claims} claims in ten idle minutes"
        );
        assert!(metrics.claim_ticks(ClaimOutcome::SkippedHint) >= 40);
        assert_eq!(metrics.claim_ticks(ClaimOutcome::Gated), 0);
        assert!(fixture
            .manager
            .prometheus()
            .contains("plurx_offline_claim_ticks_total{outcome=\"skipped_hint\"}"));
        task.abort();
    }

    /// K-10 §3.1: a package created on this node is claimed on the next pass,
    /// not when the idle worker next looks.
    #[tokio::test(start_paused = true)]
    async fn claim_a_locally_created_package_wakes_the_worker() {
        let fixture = seeded_fixture().await;
        let task = tokio::spawn(Arc::clone(&fixture.manager).run(voter_authority()));
        // Long enough idle for the backoff to reach its 10 s ceiling, and
        // clear of the forced claims at 60 s and 90 s.
        tokio::time::sleep(Duration::from_secs(65)).await;
        queue_stale_package(&fixture, "woken").await;
        fixture.manager.wake();
        let waited = time_to_claim(&fixture, "woken", Duration::from_millis(500)).await;
        assert!(waited < plurx_core::store::offline_claim::BASE_TICK);
        task.abort();
    }

    /// A replica that has not applied the newest offline rows: its local
    /// queue hint stays silent, and the replicated claim still goes to the
    /// authority. On SQLite the "local" hint is the authority, so without
    /// this the woken pass would see the package anyway and claim it whether
    /// or not the wake forced the claim.
    struct LaggingReplica(Arc<dyn Store>);

    #[plurx_core::cluster::coordination::cluster_job_async_trait]
    impl OfflineClaimStore for LaggingReplica {
        async fn queue_hint(&self, _node_id: &str) -> Result<bool, StoreError> {
            Ok(false)
        }

        async fn claim(&self, node_id: &str) -> Result<Option<OfflinePackage>, StoreError> {
            self.0.claim_next_offline_package(node_id).await
        }
    }

    /// K-10 §3.1, #540 review finding 2: the wake forces the claim.
    ///
    /// A package this node created is on the authority when `create`
    /// returns, but the local replica may not have applied it yet. The wake
    /// must make the next pass claim whatever the hint says: on a replica
    /// whose hint is still silent, the package is claimed within one base
    /// tick, not when the forced claim next falls due (90 s here, 25 s
    /// away).
    #[tokio::test(start_paused = true)]
    async fn claim_a_wake_claims_what_the_local_replica_does_not_show_yet() {
        let fixture = seeded_fixture().await;
        let manager = Arc::clone(&fixture.manager);
        let replica = LaggingReplica(Arc::clone(&fixture.store));
        let task = tokio::spawn(async move {
            manager.run_with_claims(voter_authority(), &replica).await;
        });
        // Clear of the forced claims at 60 s and 90 s.
        tokio::time::sleep(Duration::from_secs(65)).await;
        queue_stale_package(&fixture, "woken-lagging").await;
        fixture.manager.wake();
        let waited = time_to_claim(&fixture, "woken-lagging", Duration::from_millis(500)).await;
        assert!(waited < plurx_core::store::offline_claim::BASE_TICK);
        task.abort();
    }

    /// A package that belongs to another node, so this worker's claim never
    /// touches it and only the expiry sweep can remove it.
    async fn put_expiring_package(fixture: &Fixture, id: &str, expires_at: i64) {
        let package = NewOfflinePackage {
            audio_recipe: None,
            id: id.into(),
            request_id: format!("request-{id}"),
            user_id: fixture.user_id,
            file_id: fixture.file.id,
            node_id: "another-node".into(),
            source_path: fixture.file.path.to_string_lossy().into_owned(),
            source_size: fixture.file.size,
            source_mtime: fixture.file.mtime,
            effective_rate_control: EffectiveRateControl::Vbr.snapshot_value(),
            target_height: 720,
            output_width: Some(1280),
            output_height: Some(720),
            audio_index: None,
            audio_offset_ms: 0,
            subtitle_index: None,
            subtitle_language: None,
            subtitle_cache_identity: None,
            subtitle_mode: "none".into(),
            estimated_bytes: 100,
            reserved_bytes: 120,
            expires_at,
        };
        assert!(matches!(
            fixture
                .store
                .create_offline_package(&package, 10, 1_000, 2_000)
                .await
                .expect("create package"),
            OfflineCreateOutcome::Created(_)
        ));
    }

    async fn package_exists(fixture: &Fixture, id: &str) -> bool {
        fixture
            .store
            .offline_package_for_user(id, fixture.user_id)
            .await
            .expect("package lookup")
            .is_some()
    }

    fn sweeps(metrics: &OfflineMetrics) -> u64 {
        metrics.expiry_ticks(SweepOutcome::Swept) + metrics.expiry_ticks(SweepOutcome::EmptySweep)
    }

    /// K-10 §3.4: an idle worker runs the replicated expiry sweep only on the
    /// forced interval.
    ///
    /// Thirty minutes with nothing lapsed used to be 30 sweeps, one a minute,
    /// each a replicated `txn`. The local hint now answers every pass, and the
    /// sweep runs at start and then once every 10 minutes: 3, or 4 when the
    /// last forced one lands on the window's edge.
    #[tokio::test(start_paused = true)]
    async fn expiry_an_idle_worker_sweeps_only_on_the_forced_interval() {
        let fixture = seeded_fixture().await;
        let task = tokio::spawn(Arc::clone(&fixture.manager).run(voter_authority()));
        tokio::time::sleep(Duration::from_secs(30 * 60)).await;
        let metrics = &fixture.manager.metrics;
        let sweeps = sweeps(metrics);
        assert!(
            (3..=4).contains(&sweeps),
            "{sweeps} sweeps in thirty idle minutes"
        );
        assert!(metrics.expiry_ticks(SweepOutcome::SkippedHint) >= 26);
        assert!(fixture
            .manager
            .prometheus()
            .contains("plurx_offline_expiry_ticks_total{outcome=\"skipped_hint\"}"));
        task.abort();
    }

    /// K-10 §3.4: a package that lapses while the worker is idle is expired
    /// on the next pass — within one sweep tick of its expiry, not when the
    /// forced sweep next falls due — and a package that has not lapsed is
    /// left alone.
    #[tokio::test(start_paused = true)]
    async fn expiry_a_lapsed_package_is_swept_within_one_tick_and_a_live_one_is_kept() {
        let fixture = seeded_fixture().await;
        let task = tokio::spawn(Arc::clone(&fixture.manager).run(voter_authority()));
        // Past the forced sweep at start and clear of the next one at 600 s.
        tokio::time::sleep(Duration::from_secs(65)).await;
        let before = sweeps(&fixture.manager.metrics);
        let now_unix = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("wall clock")
            .as_secs() as i64;
        put_expiring_package(&fixture, "lapsed", now_unix - 1).await;
        put_expiring_package(&fixture, "live", now_unix + 3_600).await;
        let start = tokio::time::Instant::now();
        while package_exists(&fixture, "lapsed").await {
            assert!(
                start.elapsed() <= SWEEP_TICK,
                "a lapsed package outlived one sweep tick"
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert!(package_exists(&fixture, "live").await, "expired early");
        assert_eq!(fixture.manager.metrics.expiry_ticks(SweepOutcome::Swept), 1);
        assert_eq!(sweeps(&fixture.manager.metrics), before + 1);
        task.abort();
    }

    /// K-10 §3.1: a package made `queued` for this node by another node — a
    /// re-home after node removal, or a re-enable — reaches it through the
    /// local hint within the idle ceiling, with no wake and well before the
    /// forced claim.
    #[tokio::test(start_paused = true)]
    async fn claim_a_package_queued_elsewhere_is_claimed_within_the_idle_ceiling() {
        let fixture = seeded_fixture().await;
        let task = tokio::spawn(Arc::clone(&fixture.manager).run(voter_authority()));
        tokio::time::sleep(Duration::from_secs(61)).await;
        queue_stale_package(&fixture, "rehomed").await;
        time_to_claim(
            &fixture,
            "rehomed",
            plurx_core::store::offline_claim::IDLE_TICK_MAX + Duration::from_millis(100),
        )
        .await;
        task.abort();
    }
}
