//! Cluster feature visibility: one process-wide outcome recorder for every
//! feature that depends on another node, and the per-node admission verdict
//! that explains a refusal. The contract (ids, reasons, wire shape) is
//! `docs/cluster/CLUSTER-FEATURE-VISIBILITY.md`; a name here changes there
//! first.
//!
//! [`record`] is the only write path. It is cheap enough for a request path:
//! one relaxed atomic add for every outcome, and for a refusal one short
//! uncontended lock that appends to a fixed 32-entry ring. Labels are fixed
//! enums, so the exported series are bounded by the registry.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};

/// How far back `outcomes_window` reaches.
pub(crate) const WINDOW_SECONDS: u64 = 3600;
const BUCKET_SECONDS: u64 = 60;
const BUCKETS: usize = (WINDOW_SECONDS / BUCKET_SECONDS) as usize;
/// Recent refusals kept per feature.
pub(crate) const RING_ENTRIES: usize = 32;
const MAX_DETAIL_BYTES: usize = 160;
const MAX_PEER_ID_BYTES: usize = 128;

/// The registry. Order is the UI's row order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Feature {
    RemotePlacement,
    SessionTakeover,
    ControlRelay,
    SourceForward,
    ReceiverForward,
    PeerFetch,
    SharedSubtitles,
    ReplicaReads,
    ClockGuard,
    JobDistribution,
    LivetvOwnership,
    ActivityAggregation,
}

/// Every outcome reason any feature may report. Each feature accepts only
/// the subset [`Feature::reasons`] lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Reason {
    Placed,
    AdmissionRefused,
    WorkerFailed,
    ClockSkipped,
    GrantRefused,
    TakenOver,
    Refused,
    Failed,
    Relayed,
    Started,
    Fetched,
    Served,
    Local,
    LeaderFallback,
    Done,
    Owned,
    Reported,
    Unreachable,
}

/// What an outcome says about the feature's health.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReasonKind {
    Success,
    Refusal,
    /// The work was done, by a slower path (a leader read instead of the
    /// local replica).
    Fallback,
}

impl Feature {
    pub(crate) const ALL: [Self; 12] = [
        Self::RemotePlacement,
        Self::SessionTakeover,
        Self::ControlRelay,
        Self::SourceForward,
        Self::ReceiverForward,
        Self::PeerFetch,
        Self::SharedSubtitles,
        Self::ReplicaReads,
        Self::ClockGuard,
        Self::JobDistribution,
        Self::LivetvOwnership,
        Self::ActivityAggregation,
    ];

    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::RemotePlacement => "remote_placement",
            Self::SessionTakeover => "session_takeover",
            Self::ControlRelay => "control_relay",
            Self::SourceForward => "source_forward",
            Self::ReceiverForward => "receiver_forward",
            Self::PeerFetch => "peer_fetch",
            Self::SharedSubtitles => "shared_subtitles",
            Self::ReplicaReads => "replica_reads",
            Self::ClockGuard => "clock_guard",
            Self::JobDistribution => "job_distribution",
            Self::LivetvOwnership => "livetv_ownership",
            Self::ActivityAggregation => "activity_aggregation",
        }
    }

    pub(crate) const fn reasons(self) -> &'static [Reason] {
        use Reason::*;
        match self {
            Self::RemotePlacement => &[
                Placed,
                AdmissionRefused,
                WorkerFailed,
                ClockSkipped,
                GrantRefused,
            ],
            Self::SessionTakeover => &[TakenOver, Refused, Failed],
            Self::ControlRelay => &[Relayed, Failed],
            Self::SourceForward => &[Started, AdmissionRefused, Failed],
            Self::ReceiverForward => &[Started, Refused, Failed],
            Self::PeerFetch => &[Fetched, Failed],
            Self::SharedSubtitles => &[Served, Failed],
            Self::ReplicaReads => &[Local, LeaderFallback],
            Self::ClockGuard => &[Refused],
            Self::JobDistribution => &[Done, Failed],
            Self::LivetvOwnership => &[Owned],
            Self::ActivityAggregation => &[Reported, Unreachable],
        }
    }

    /// Whether this feature's work is subject to this node's resource
    /// admission, so an Unknown ceiling makes it not ready.
    pub(crate) const fn admission_gated(self) -> bool {
        matches!(self, Self::RemotePlacement | Self::SourceForward)
    }

    /// A guard's refusals are the feature working: the clock guard has no
    /// success outcome to wait for.
    const fn refusals_are_work(self) -> bool {
        matches!(self, Self::ClockGuard)
    }

    fn index(self) -> usize {
        self as usize
    }

    fn reason_slot(self, reason: Reason) -> Option<usize> {
        self.reasons().iter().position(|known| *known == reason)
    }
}

impl Reason {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Placed => "placed",
            Self::AdmissionRefused => "admission_refused",
            Self::WorkerFailed => "worker_failed",
            Self::ClockSkipped => "clock_skipped",
            Self::GrantRefused => "grant_refused",
            Self::TakenOver => "taken_over",
            Self::Refused => "refused",
            Self::Failed => "failed",
            Self::Relayed => "relayed",
            Self::Started => "started",
            Self::Fetched => "fetched",
            Self::Served => "served",
            Self::Local => "local",
            Self::LeaderFallback => "leader_fallback",
            Self::Done => "done",
            Self::Owned => "owned",
            Self::Reported => "reported",
            Self::Unreachable => "unreachable",
        }
    }

    pub(crate) const fn kind(self) -> ReasonKind {
        match self {
            Self::Placed
            | Self::TakenOver
            | Self::Relayed
            | Self::Started
            | Self::Fetched
            | Self::Served
            | Self::Local
            | Self::Done
            | Self::Owned
            | Self::Reported => ReasonKind::Success,
            Self::LeaderFallback => ReasonKind::Fallback,
            Self::AdmissionRefused
            | Self::WorkerFailed
            | Self::ClockSkipped
            | Self::GrantRefused
            | Self::Refused
            | Self::Failed
            | Self::Unreachable => ReasonKind::Refusal,
        }
    }
}

const MAX_REASONS: usize = 5;

/// Per (feature, reason) minute buckets over the last hour. A bucket is
/// keyed by its minute so a stale bucket is recognised and reset rather than
/// aged by a timer.
#[derive(Clone, Copy, Default)]
struct WindowBucket {
    minute: u64,
    count: u64,
}

struct FeatureRing {
    windows: [[WindowBucket; BUCKETS]; MAX_REASONS],
    recent: VecDeque<RecentRefusal>,
}

impl Default for FeatureRing {
    fn default() -> Self {
        Self {
            windows: [[WindowBucket::default(); BUCKETS]; MAX_REASONS],
            recent: VecDeque::with_capacity(RING_ENTRIES),
        }
    }
}

/// The recorder. One process-wide instance backs [`record`]; tests build
/// their own with an explicit clock.
pub(crate) struct Recorder {
    totals: [[AtomicU64; MAX_REASONS]; Feature::ALL.len()],
    last_success: [AtomicI64; Feature::ALL.len()],
    last_refusal: [AtomicI64; Feature::ALL.len()],
    rings: [Mutex<FeatureRing>; Feature::ALL.len()],
}

impl Default for Recorder {
    fn default() -> Self {
        Self {
            totals: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU64::new(0))),
            last_success: std::array::from_fn(|_| AtomicI64::new(0)),
            last_refusal: std::array::from_fn(|_| AtomicI64::new(0)),
            rings: std::array::from_fn(|_| Mutex::new(FeatureRing::default())),
        }
    }
}

static RECORDER: LazyLock<Recorder> = LazyLock::new(Recorder::default);

/// Record one outcome of `feature` on this node. `detail` is a short
/// code-written sentence (never a title, path, user or session id); it is
/// kept only for refusals. Cheap: callers may use it on any request path.
pub(crate) fn record(feature: Feature, reason: Reason, detail: &str) {
    RECORDER.record_at(unix_now(), feature, reason, detail, None);
}

/// [`record`] for an outcome that names the peer node involved.
pub(crate) fn record_peer(feature: Feature, reason: Reason, detail: &str, peer_node_id: &str) {
    RECORDER.record_at(unix_now(), feature, reason, detail, Some(peer_node_id));
}

/// Counters this node samples from `plurx-core` (replica reads, the clock
/// guard), whose code cannot call this recorder: the totals last seen, so
/// each sample records only what happened since.
#[derive(Default)]
struct SampledTotals {
    replica_local: u64,
    replica_fallback: u64,
    clock: BTreeMap<&'static str, u64>,
}

impl SampledTotals {
    fn advance(previous: &mut u64, now: u64) -> u64 {
        // A counter that went backwards (a new reader) restarts the delta.
        let delta = now.checked_sub(*previous).unwrap_or(now);
        *previous = now;
        delta
    }

    fn sample(
        &mut self,
        recorder: &Recorder,
        now_unix: i64,
        replica: Option<(u64, u64)>,
        clock: &[(&'static str, u64)],
    ) {
        if let Some((local, fallback)) = replica {
            let local = Self::advance(&mut self.replica_local, local);
            let fallback = Self::advance(&mut self.replica_fallback, fallback);
            recorder.record_many_at(
                now_unix,
                Feature::ReplicaReads,
                Reason::Local,
                local,
                "",
                None,
            );
            recorder.record_many_at(
                now_unix,
                Feature::ReplicaReads,
                Reason::LeaderFallback,
                fallback,
                "",
                None,
            );
        }
        for (cause, total) in clock {
            let previous = self.clock.entry(cause).or_default();
            let delta = Self::advance(previous, *total);
            recorder.record_many_at(
                now_unix,
                Feature::ClockGuard,
                Reason::Refused,
                delta,
                &format!("{delta} refused: clock {cause}"),
                None,
            );
        }
    }
}

const SAMPLE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);

/// Sample the `plurx-core` counters into the recorder every 15 s, so their
/// window counts carry the minute they happened in (to 15 s), whether or
/// not anyone is reading.
pub(crate) async fn sample_loop(
    state: crate::state::AppState,
    shutdown: tokio_util::sync::CancellationToken,
) {
    let mut totals = SampledTotals::default();
    let mut tick = tokio::time::interval(SAMPLE_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return,
            _ = tick.tick() => {}
        }
        totals.sample(
            &RECORDER,
            unix_now(),
            state.catalogue.bounded_read_counts(),
            &state.cluster.clock().refusals_by_cause(),
        );
    }
}

/// Counter since process start; for tests and the developer evidence.
pub(crate) fn count(feature: Feature, reason: Reason) -> u64 {
    RECORDER.total(feature, reason)
}

/// Windowed (last hour) count of one outcome on this node.
pub(crate) fn count_window(feature: Feature, reason: Reason) -> u64 {
    RECORDER
        .cell(unix_now(), feature)
        .outcomes_window
        .get(reason.label())
        .copied()
        .unwrap_or(0)
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

fn bounded(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

impl Recorder {
    pub(crate) fn record_at(
        &self,
        now_unix: i64,
        feature: Feature,
        reason: Reason,
        detail: &str,
        peer_node_id: Option<&str>,
    ) {
        self.record_many_at(now_unix, feature, reason, 1, detail, peer_node_id);
    }

    /// `count` outcomes at once, for a counter sampled from elsewhere: one
    /// ring entry stands for the batch.
    pub(crate) fn record_many_at(
        &self,
        now_unix: i64,
        feature: Feature,
        reason: Reason,
        count: u64,
        detail: &str,
        peer_node_id: Option<&str>,
    ) {
        if count == 0 {
            return;
        }
        let slot = feature.reason_slot(reason);
        debug_assert!(
            slot.is_some(),
            "{} is not a {} outcome in the contract",
            reason.label(),
            feature.id()
        );
        let Some(slot) = slot else {
            return;
        };
        let index = feature.index();
        self.totals[index][slot].fetch_add(count, Ordering::Relaxed);
        match reason.kind() {
            ReasonKind::Success => self.last_success[index].store(now_unix, Ordering::Relaxed),
            ReasonKind::Refusal => self.last_refusal[index].store(now_unix, Ordering::Relaxed),
            ReasonKind::Fallback => {}
        }
        let minute = u64::try_from(now_unix).unwrap_or(0) / BUCKET_SECONDS;
        let Ok(mut ring) = self.rings[index].lock() else {
            return;
        };
        let bucket = &mut ring.windows[slot][(minute % BUCKETS as u64) as usize];
        if bucket.minute != minute {
            *bucket = WindowBucket { minute, count: 0 };
        }
        bucket.count += count;
        if reason.kind() == ReasonKind::Refusal {
            if ring.recent.len() == RING_ENTRIES {
                ring.recent.pop_front();
            }
            ring.recent.push_back(RecentRefusal {
                unix: now_unix,
                reason: reason.label().to_owned(),
                detail: bounded(detail, MAX_DETAIL_BYTES),
                peer_node_id: peer_node_id.map(|peer| bounded(peer, MAX_PEER_ID_BYTES)),
            });
        }
    }

    fn total(&self, feature: Feature, reason: Reason) -> u64 {
        feature.reason_slot(reason).map_or(0, |slot| {
            self.totals[feature.index()][slot].load(Ordering::Relaxed)
        })
    }

    /// This node's counters for one feature, before state derivation.
    pub(crate) fn cell(&self, now_unix: i64, feature: Feature) -> FeatureCounters {
        let index = feature.index();
        let now_minute = u64::try_from(now_unix).unwrap_or(0) / BUCKET_SECONDS;
        let oldest = now_minute.saturating_sub(BUCKETS as u64 - 1);
        let mut outcomes = BTreeMap::new();
        let mut outcomes_window = BTreeMap::new();
        let ring = self.rings[index].lock().ok();
        for (slot, reason) in feature.reasons().iter().enumerate() {
            outcomes.insert(
                reason.label().to_owned(),
                self.totals[index][slot].load(Ordering::Relaxed),
            );
            let windowed = ring.as_ref().map_or(0, |ring| {
                ring.windows[slot]
                    .iter()
                    .filter(|bucket| bucket.minute >= oldest && bucket.minute <= now_minute)
                    .map(|bucket| bucket.count)
                    .sum()
            });
            outcomes_window.insert(reason.label().to_owned(), windowed);
        }
        let stamp = |value: i64| (value > 0).then_some(value);
        FeatureCounters {
            outcomes,
            outcomes_window,
            last_success_unix: stamp(self.last_success[index].load(Ordering::Relaxed)),
            last_refusal_unix: stamp(self.last_refusal[index].load(Ordering::Relaxed)),
            recent_refusals: ring
                .map(|ring| ring.recent.iter().rev().cloned().collect())
                .unwrap_or_default(),
        }
    }

    fn prometheus(&self) -> String {
        let mut out = String::from(
            "# HELP plurx_cluster_feature_outcomes_total Outcomes of each cluster feature on this node, by reason.\n\
             # TYPE plurx_cluster_feature_outcomes_total counter\n",
        );
        for feature in Feature::ALL {
            for reason in feature.reasons() {
                out.push_str(&format!(
                    "plurx_cluster_feature_outcomes_total{{feature=\"{}\",reason=\"{}\"}} {}\n",
                    feature.id(),
                    reason.label(),
                    self.total(feature, *reason)
                ));
            }
        }
        out
    }
}

pub(crate) struct FeatureCounters {
    pub outcomes: BTreeMap<String, u64>,
    pub outcomes_window: BTreeMap<String, u64>,
    pub last_success_unix: Option<i64>,
    pub last_refusal_unix: Option<i64>,
    pub recent_refusals: Vec<RecentRefusal>,
}

// --- Local admission refusals -------------------------------------------

/// A local playback start refused by this node's resource admission. These
/// are not cluster features (they run whether or not a peer asked), so they
/// are counted apart from the registry; the per-node `admission` verdict is
/// their UI surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdmissionPath {
    LocalDirect,
    CopyVod,
    FiniteVod,
    SharedSource,
}

/// The admission dimension a refusal names. `Ledger` is a refusal that
/// names no dimension (the ledger itself refused or was unavailable).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdmissionDimension {
    Cpu,
    Memory,
    Handles,
    Processes,
    KernelTasks,
    Scratch,
    Hardware,
    Tuner,
    Ledger,
}

impl AdmissionPath {
    const ALL: [Self; 4] = [
        Self::LocalDirect,
        Self::CopyVod,
        Self::FiniteVod,
        Self::SharedSource,
    ];
    const fn label(self) -> &'static str {
        match self {
            Self::LocalDirect => "local_direct",
            Self::CopyVod => "copy_vod",
            Self::FiniteVod => "finite_vod",
            Self::SharedSource => "shared_source",
        }
    }
}

impl AdmissionDimension {
    const ALL: [Self; 9] = [
        Self::Cpu,
        Self::Memory,
        Self::Handles,
        Self::Processes,
        Self::KernelTasks,
        Self::Scratch,
        Self::Hardware,
        Self::Tuner,
        Self::Ledger,
    ];
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Memory => "memory",
            Self::Handles => "handles",
            Self::Processes => "processes",
            Self::KernelTasks => "kernel_tasks",
            Self::Scratch => "scratch",
            Self::Hardware => "hardware",
            Self::Tuner => "tuner",
            Self::Ledger => "ledger",
        }
    }

    pub(crate) fn from_resource(
        dimension: plurx_core::adaptive_resources::ResourceDimension,
    ) -> Self {
        use plurx_core::adaptive_resources::ResourceDimension as D;
        match dimension {
            D::Cpu => Self::Cpu,
            D::Memory => Self::Memory,
            D::Handles => Self::Handles,
            D::Processes => Self::Processes,
            D::KernelTasks => Self::KernelTasks,
            D::Hardware => Self::Hardware,
            D::Tuner => Self::Tuner,
            D::Scratch => Self::Scratch,
        }
    }
}

const ADMISSION_SERIES: usize = AdmissionPath::ALL.len() * AdmissionDimension::ALL.len() * 2;
static ADMISSION_REFUSALS: [AtomicU64; ADMISSION_SERIES] =
    [const { AtomicU64::new(0) }; ADMISSION_SERIES];

fn admission_slot(path: AdmissionPath, dimension: AdmissionDimension, unknown: bool) -> usize {
    let path = AdmissionPath::ALL
        .iter()
        .position(|known| *known == path)
        .unwrap_or(0);
    let dimension = AdmissionDimension::ALL
        .iter()
        .position(|known| *known == dimension)
        .unwrap_or(0);
    (path * AdmissionDimension::ALL.len() + dimension) * 2 + usize::from(unknown)
}

/// Count one local start refused by admission. `unknown` is true when the
/// node could not measure that dimension's ceiling (the #2186 shape), false
/// when a known ceiling or the request's own size refused it.
pub(crate) fn record_admission_refusal(
    path: AdmissionPath,
    dimension: AdmissionDimension,
    unknown: bool,
) {
    ADMISSION_REFUSALS[admission_slot(path, dimension, unknown)].fetch_add(1, Ordering::Relaxed);
    ADMISSION_WINDOW.record_at(unix_now());
}

/// Every local admission refusal on this node, in minute buckets over the
/// window, with the first and last refusal time each bucket saw.
#[derive(Clone, Copy, Default)]
struct RefusalBucket {
    minute: u64,
    count: u64,
    first_unix: i64,
    last_unix: i64,
}

pub(crate) struct AdmissionWindow {
    buckets: Mutex<[RefusalBucket; BUCKETS]>,
}

impl Default for AdmissionWindow {
    fn default() -> Self {
        Self {
            buckets: Mutex::new([RefusalBucket::default(); BUCKETS]),
        }
    }
}

static ADMISSION_WINDOW: LazyLock<AdmissionWindow> = LazyLock::new(AdmissionWindow::default);

/// Local admission refusals in the window: how many, and the first and
/// last time one happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RefusalWindow {
    pub count: u64,
    pub first_unix: Option<i64>,
    pub last_unix: Option<i64>,
}

impl AdmissionWindow {
    pub(crate) fn record_at(&self, now_unix: i64) {
        let minute = u64::try_from(now_unix).unwrap_or(0) / BUCKET_SECONDS;
        let Ok(mut buckets) = self.buckets.lock() else {
            return;
        };
        let bucket = &mut buckets[(minute % BUCKETS as u64) as usize];
        if bucket.minute != minute || bucket.count == 0 {
            *bucket = RefusalBucket {
                minute,
                count: 0,
                first_unix: now_unix,
                last_unix: now_unix,
            };
        }
        bucket.count += 1;
        bucket.first_unix = bucket.first_unix.min(now_unix);
        bucket.last_unix = bucket.last_unix.max(now_unix);
    }

    pub(crate) fn summary(&self, now_unix: i64) -> RefusalWindow {
        let now_minute = u64::try_from(now_unix).unwrap_or(0) / BUCKET_SECONDS;
        let oldest = now_minute.saturating_sub(BUCKETS as u64 - 1);
        let mut window = RefusalWindow {
            count: 0,
            first_unix: None,
            last_unix: None,
        };
        let Ok(buckets) = self.buckets.lock() else {
            return window;
        };
        for bucket in buckets.iter().filter(|bucket| {
            bucket.count > 0 && bucket.minute >= oldest && bucket.minute <= now_minute
        }) {
            window.count += bucket.count;
            window.first_unix = Some(
                window
                    .first_unix
                    .map_or(bucket.first_unix, |first| first.min(bucket.first_unix)),
            );
            window.last_unix = Some(
                window
                    .last_unix
                    .map_or(bucket.last_unix, |last| last.max(bucket.last_unix)),
            );
        }
        window
    }
}

pub(crate) fn admission_refusal_count(
    path: AdmissionPath,
    dimension: AdmissionDimension,
    unknown: bool,
) -> u64 {
    ADMISSION_REFUSALS[admission_slot(path, dimension, unknown)].load(Ordering::Relaxed)
}

/// Classify a ledger refusal against the capacity it was checked against:
/// a named hard limit is that dimension; missing evidence (typed or
/// untyped) on a node with an Unknown ceiling is the first Unknown
/// dimension; every other typed refusal (unavailable, full, stale, ...) is
/// the ledger itself.
pub(crate) fn classify_ledger_refusal(
    refusal: Option<plurx_core::adaptive_resources::AdmissionRefusal>,
    capacity: Option<&plurx_core::adaptive_resources::ResourceCapacity>,
) -> (AdmissionDimension, bool) {
    use plurx_core::adaptive_resources::AdmissionRefusal;
    if let Some(AdmissionRefusal::HardLimit(dimension)) = refusal {
        let unknown = capacity.is_some_and(|capacity| {
            capacity
                .unknown_measured()
                .iter()
                .any(|(unknown, _)| *unknown == dimension)
        });
        return (AdmissionDimension::from_resource(dimension), unknown);
    }
    if !matches!(refusal, None | Some(AdmissionRefusal::InsufficientEvidence)) {
        return (AdmissionDimension::Ledger, false);
    }
    match capacity.and_then(|capacity| capacity.unknown_measured().first().copied()) {
        Some((dimension, _)) => (AdmissionDimension::from_resource(dimension), true),
        None => (AdmissionDimension::Ledger, false),
    }
}

fn prometheus_admission_refusals() -> String {
    let mut out = String::from(
        "# HELP plurx_admission_refusals_total Local playback starts refused by this node's resource admission, by path, dimension and whether that ceiling was unknown.\n\
         # TYPE plurx_admission_refusals_total counter\n",
    );
    for path in AdmissionPath::ALL {
        for dimension in AdmissionDimension::ALL {
            for unknown in [false, true] {
                out.push_str(&format!(
                    "plurx_admission_refusals_total{{path=\"{}\",dimension=\"{}\",unknown=\"{}\"}} {}\n",
                    path.label(),
                    dimension.label(),
                    unknown,
                    admission_refusal_count(path, dimension, unknown)
                ));
            }
        }
    }
    out
}

/// Both counters of this module in Prometheus text format.
pub(crate) fn prometheus() -> String {
    RECORDER.prometheus() + &prometheus_admission_refusals()
}

// --- Node admission -----------------------------------------------------

/// Whether this node can admit new media work now, and which measured
/// ceilings it could not read. Absent (`None`) where the resource ledger is
/// unsupported by design (macOS): there is no admission to report.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct NodeAdmission {
    pub can_admit: bool,
    #[serde(default)]
    pub unknown_dimensions: Vec<String>,
    /// Local starts this node's admission refused in the last
    /// `window_seconds` (all paths of `plurx_admission_refusals_total`).
    /// Filled only by the features endpoint, never in media-pool snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusals_window: Option<u64>,
    /// The first of those refusals, when there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_refusal_unix: Option<i64>,
    /// The last of those refusals, when there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refusal_unix: Option<i64>,
}

/// A short code-written sentence naming why a node cannot admit, for a
/// refusal's `detail`: `memory capacity unknown`, or the ledger.
pub(crate) fn admission_detail(admission: &NodeAdmission) -> String {
    if admission.unknown_dimensions.is_empty() {
        "resource ledger unreadable".to_owned()
    } else {
        format!(
            "{} capacity unknown",
            admission.unknown_dimensions.join(", ")
        )
    }
}

impl NodeAdmission {
    /// This verdict with the node's windowed admission refusals attached.
    pub(crate) fn with_refusals(mut self, window: RefusalWindow) -> Self {
        self.refusals_window = Some(window.count);
        self.first_refusal_unix = window.first_unix;
        self.last_refusal_unix = window.last_unix;
        self
    }
}

impl NodeAdmission {
    pub(crate) fn from_capacity(
        capacity: &plurx_core::adaptive_resources::ResourceCapacity,
    ) -> Self {
        let unknown_dimensions = capacity
            .unknown_measured()
            .into_iter()
            .map(|(dimension, _)| {
                AdmissionDimension::from_resource(dimension)
                    .label()
                    .to_owned()
            })
            .collect::<Vec<_>>();
        Self {
            can_admit: capacity.admits_by_evidence(ADAPTIVE_WORKER_DEMAND, false),
            unknown_dimensions,
            ..Self::default()
        }
    }
}

/// The dimensions an adaptive worker's reservation adds to: a producer
/// process (CPU, memory, handles, one process and its kernel task) and the
/// segments it writes (scratch); never hardware or tuner slots. Only which
/// dimensions are non-zero matters to the evidence rule. Memory is not
/// serialized-cold here: the adaptive trial policy refuses Unknown memory
/// itself (`TrialRefusal::UnknownMemory`).
const ADAPTIVE_WORKER_DEMAND: plurx_core::adaptive_resources::ResourceVector =
    plurx_core::adaptive_resources::ResourceVector {
        cpu_ns_per_second: 1,
        peak_memory_bytes: 1,
        handles: 1,
        processes: 1,
        hardware_slots: 0,
        tuner_slots: 0,
        scratch_bytes: 1,
    };

/// This module's one background loop, every 15 s. It keeps the ledger's
/// capacity sample fresh off every request path, so a stale Unknown reading
/// does not latch the node out of placement and no reader waits on the
/// observer: request paths read the cached sample. It holds no lease and
/// waits on nothing but the shutdown token and its own refresh budget.
pub(crate) async fn background_loop(
    state: crate::state::AppState,
    shutdown: tokio_util::sync::CancellationToken,
) {
    let Some(runtime) = state.resource_runtime.clone() else {
        return;
    };
    let mut tick = tokio::time::interval(ADMISSION_REFRESH_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return,
            _ = tick.tick() => {}
        }
        let deadline = std::time::Instant::now() + ADMISSION_REFRESH_BUDGET;
        let _ = runtime.refresh_admission_capacity(deadline).await;
    }
}

const ADMISSION_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);
const ADMISSION_REFRESH_BUDGET: std::time::Duration = std::time::Duration::from_millis(500);

/// This node's admission verdict from its resource ledger's cached sample
/// (kept fresh by [`background_loop`], never on a request path).
/// `None` off Linux: the ledger opens there too, but it cannot measure
/// handles, kernel tasks or scratch by design and remote adaptive placement
/// does not run there, so there is no verdict to judge the node on.
pub(crate) fn local_admission(state: &crate::state::AppState) -> Option<NodeAdmission> {
    let runtime = state.resource_runtime.as_ref()?;
    admission_verdict(
        cfg!(target_os = "linux"),
        runtime
            .accounting()
            .as_ref()
            .map(|snapshot| &snapshot.capacity)
            .map_err(|_| ()),
    )
}

fn admission_verdict(
    linux: bool,
    capacity: Result<&plurx_core::adaptive_resources::ResourceCapacity, ()>,
) -> Option<NodeAdmission> {
    if !linux {
        return None;
    }
    Some(match capacity {
        Ok(capacity) => NodeAdmission::from_capacity(capacity),
        // An unreadable ledger admits nothing; there is no dimension to name.
        Err(()) => NodeAdmission::default(),
    })
}

// --- Wire shape ---------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RecentRefusal {
    pub unix: i64,
    pub reason: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_node_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct FeatureSetting {
    /// `toggle`, `policy`, `always` or `enforced`.
    pub kind: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

impl FeatureSetting {
    fn always() -> Self {
        Self {
            kind: "always".into(),
            enabled: true,
            value: None,
        }
    }
    fn toggle(enabled: bool) -> Self {
        Self {
            kind: "toggle".into(),
            enabled,
            value: None,
        }
    }
    fn enforced() -> Self {
        Self {
            kind: "enforced".into(),
            enabled: true,
            value: None,
        }
    }
}

/// `state` values of a feature cell.
pub(crate) mod cell_state {
    pub const CANNOT_ADMIT: &str = "cannot_admit";
    pub const WORKING: &str = "working";
    pub const IDLE: &str = "idle";
    pub const REFUSING_SOME: &str = "refusing_some";
    pub const FALLING_BACK: &str = "falling_back";
    pub const OFF: &str = "off";
    pub const NOT_APPLICABLE: &str = "not_applicable";
    pub const NOT_REPORTING: &str = "not_reporting";
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct FeatureCell {
    pub node_id: String,
    pub state: String,
    pub ready: bool,
    #[serde(default)]
    pub outcomes: BTreeMap<String, u64>,
    #[serde(default)]
    pub outcomes_window: BTreeMap<String, u64>,
    #[serde(default)]
    pub last_success_unix: Option<i64>,
    #[serde(default)]
    pub last_refusal_unix: Option<i64>,
    #[serde(default)]
    pub recent_refusals: Vec<RecentRefusal>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct FeatureNode {
    pub node_id: String,
    pub name: String,
    pub reachable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission: Option<NodeAdmission>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct FeatureRow {
    pub id: String,
    pub setting: FeatureSetting,
    pub nodes: Vec<FeatureCell>,
}

/// `GET /api/v1/cluster/features`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ClusterFeatures {
    pub generated_unix: i64,
    pub window_seconds: u64,
    pub nodes: Vec<FeatureNode>,
    pub features: Vec<FeatureRow>,
}

/// One feature on the answering node, as a peer reports it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct LocalFeature {
    pub id: String,
    pub setting: FeatureSetting,
    pub cell: FeatureCell,
}

/// `GET /internal/v1/cluster/features/local`: this node only.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct LocalClusterFeatures {
    pub node: FeatureNode,
    #[serde(default)]
    pub features: Vec<LocalFeature>,
}

/// The state rule of the contract, from one cell's windowed outcomes.
pub(crate) fn derive_state(
    feature: Feature,
    setting: &FeatureSetting,
    applicable: bool,
    window: &BTreeMap<String, u64>,
) -> &'static str {
    if !applicable {
        return cell_state::NOT_APPLICABLE;
    }
    if !setting.enabled {
        return cell_state::OFF;
    }
    let mut success = 0;
    let mut refusal = 0;
    let mut fallback = 0;
    for reason in feature.reasons() {
        let count = window.get(reason.label()).copied().unwrap_or(0);
        match reason.kind() {
            ReasonKind::Success => success += count,
            ReasonKind::Refusal => refusal += count,
            ReasonKind::Fallback => fallback += count,
        }
    }
    if feature.refusals_are_work() {
        return if refusal > 0 {
            cell_state::WORKING
        } else {
            cell_state::IDLE
        };
    }
    match (success > 0, refusal > 0, fallback > 0) {
        (false, true, _) => cell_state::CANNOT_ADMIT,
        (true, true, _) => cell_state::REFUSING_SOME,
        (false, false, true) => cell_state::FALLING_BACK,
        (true, false, _) => cell_state::WORKING,
        (false, false, false) => cell_state::IDLE,
    }
}

/// What this node knows about a feature's switch and applicability.
struct FeatureFacts {
    setting: FeatureSetting,
    applicable: bool,
    /// A state read from the node itself rather than derived from outcome
    /// counters (Live TV ownership is a gauge, not an event).
    observed: Option<Observed>,
}

/// A feature's state as the node observes it now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Observed {
    Working,
    CannotAdmit,
}

/// The operator toggles this build has for registry features, read once per
/// answer. A feature with no toggle is `always` (or `enforced`).
struct FeatureToggles {
    remote_placement: bool,
    session_takeover: bool,
    shared_subtitles: bool,
    replica_reads: bool,
    clock_enforced: bool,
    /// Live TV: enabled, owned by this node, device proved. `None` when the
    /// settings could not be read.
    live_tv: Option<(bool, bool, bool)>,
}

async fn feature_toggles(state: &crate::state::AppState) -> FeatureToggles {
    let on = |key: &'static str| async move {
        state.applied.setting(key).await.ok().flatten().as_deref() == Some("1")
    };
    let live_tv = state.live_tv.config().await.ok().map(|config| {
        (
            config.enabled,
            config.owner_node_id == state.node_id,
            state.live_tv.device_ready(),
        )
    });
    FeatureToggles {
        remote_placement: on(plurx_core::store::keys::CLUSTER_MEDIA_POOL_ENABLED).await,
        session_takeover: on(plurx_core::store::keys::CLUSTER_SESSION_TAKEOVER_ENABLED).await,
        shared_subtitles: crate::subtitle_source::enabled(state.store.as_ref()).await,
        replica_reads: plurx_core::store::stored_switch(
            state
                .applied
                .setting(plurx_core::store::keys::BOUNDED_REPLICA_READS)
                .await
                .ok()
                .flatten()
                .as_deref(),
            state.catalogue.bounded_reads_default(),
        ),
        clock_enforced: state.cluster.clock().is_enforced(),
        live_tv,
    }
}

fn feature_facts(
    state: &crate::state::AppState,
    toggles: &FeatureToggles,
    feature: Feature,
) -> FeatureFacts {
    let setting = match feature {
        Feature::RemotePlacement => FeatureSetting::toggle(toggles.remote_placement),
        // Takeover moves a session onto a remote worker, so it needs both.
        Feature::SessionTakeover => {
            FeatureSetting::toggle(toggles.session_takeover && toggles.remote_placement)
        }
        Feature::SharedSubtitles => FeatureSetting::toggle(toggles.shared_subtitles),
        Feature::ReplicaReads => FeatureSetting::toggle(toggles.replica_reads),
        Feature::ClockGuard => FeatureSetting {
            enabled: toggles.clock_enforced,
            ..FeatureSetting::enforced()
        },
        Feature::LivetvOwnership => {
            FeatureSetting::toggle(toggles.live_tv.is_some_and(|(enabled, _, _)| enabled))
        }
        _ => FeatureSetting::always(),
    };
    let applicable = match feature {
        // Adaptive placement and its worker grants run only where the
        // resource ledger exists.
        Feature::RemotePlacement => cfg!(target_os = "linux") && state.resource_runtime.is_some(),
        // Only a replicated reader has a local replica to read.
        Feature::ReplicaReads => state.catalogue.bounded_read_counts().is_some(),
        // One node owns the tuner; on the others there is nothing to show.
        Feature::LivetvOwnership => toggles.live_tv.is_some_and(|(_, owner, _)| owner),
        _ => true,
    };
    let observed = match (feature, toggles.live_tv) {
        (Feature::LivetvOwnership, Some((_, _, true))) => Some(Observed::Working),
        // The owner that has not proved its device cannot start a tuner.
        (Feature::LivetvOwnership, Some((_, _, false))) => Some(Observed::CannotAdmit),
        _ => None,
    };
    FeatureFacts {
        setting,
        applicable,
        observed,
    }
}

/// This node's answer for itself.
pub(crate) async fn local_features(state: &crate::state::AppState) -> LocalClusterFeatures {
    let now = unix_now();
    let toggles = feature_toggles(state).await;
    local_features_from(
        &RECORDER,
        now,
        state.node_id.clone(),
        local_admission(state)
            .map(|admission| admission.with_refusals(ADMISSION_WINDOW.summary(now))),
        |feature| feature_facts(state, &toggles, feature),
    )
}

fn local_features_from(
    recorder: &Recorder,
    now_unix: i64,
    node_id: String,
    admission: Option<NodeAdmission>,
    facts: impl Fn(Feature) -> FeatureFacts,
) -> LocalClusterFeatures {
    let can_admit = admission
        .as_ref()
        .is_none_or(|admission| admission.can_admit);
    let features = Feature::ALL
        .into_iter()
        .map(|feature| {
            let FeatureFacts {
                setting,
                applicable,
                observed,
            } = facts(feature);
            let counters = recorder.cell(now_unix, feature);
            let mut state = derive_state(feature, &setting, applicable, &counters.outcomes_window);
            // A node that cannot admit refuses every gated attempt, and peers
            // stop offering it work, so its counters may stay empty: its own
            // verdict is the evidence.
            if feature.admission_gated() && !can_admit && applicable && setting.enabled {
                state = cell_state::CANNOT_ADMIT;
            }
            let live = applicable && setting.enabled;
            match observed.filter(|_| live) {
                Some(Observed::Working) => state = cell_state::WORKING,
                Some(Observed::CannotAdmit) => state = cell_state::CANNOT_ADMIT,
                None => {}
            }
            let ready = live
                && (!feature.admission_gated() || can_admit)
                && observed != Some(Observed::CannotAdmit);
            LocalFeature {
                id: feature.id().to_owned(),
                cell: FeatureCell {
                    node_id: node_id.clone(),
                    state: state.to_owned(),
                    ready,
                    outcomes: counters.outcomes,
                    outcomes_window: counters.outcomes_window,
                    last_success_unix: counters.last_success_unix,
                    last_refusal_unix: counters.last_refusal_unix,
                    recent_refusals: counters.recent_refusals,
                },
                setting,
            }
        })
        .collect();
    LocalClusterFeatures {
        node: FeatureNode {
            name: node_id.clone(),
            node_id,
            reachable: true,
            admission,
        },
        features,
    }
}

/// Feature ids this node reports in `cannot_admit`, for the rollout
/// verdict's `cluster_feature_refusing` warning.
pub(crate) fn refusing_features(local: &LocalClusterFeatures) -> Vec<String> {
    local
        .features
        .iter()
        .filter(|feature| feature.cell.state == cell_state::CANNOT_ADMIT)
        .map(|feature| feature.id.clone())
        .collect()
}

/// One node's answer, or that it did not answer.
pub(crate) enum NodeReport {
    Answered(LocalClusterFeatures),
    Unreachable { node_id: String, name: String },
}

/// Merge node answers into the endpoint's shape: rows in registry order,
/// then any id a newer peer reports that this build does not know; one cell
/// per reachable node. A reachable node that does not report a feature gets
/// a `not_reporting` cell; an unreachable node gets none.
pub(crate) fn assemble(now_unix: i64, reports: Vec<NodeReport>) -> ClusterFeatures {
    let mut nodes = Vec::with_capacity(reports.len());
    let mut rows: Vec<FeatureRow> = Feature::ALL
        .iter()
        .map(|feature| FeatureRow {
            id: feature.id().to_owned(),
            setting: FeatureSetting::always(),
            nodes: Vec::new(),
        })
        .collect();
    let mut setting_known = vec![false; rows.len()];
    let mut answered = Vec::new();
    for report in reports {
        match report {
            NodeReport::Answered(local) => {
                nodes.push(local.node.clone());
                answered.push(local);
            }
            NodeReport::Unreachable { node_id, name } => nodes.push(FeatureNode {
                node_id,
                name,
                reachable: false,
                admission: None,
            }),
        }
    }
    for local in &answered {
        for feature in &local.features {
            let index = match rows.iter().position(|row| row.id == feature.id) {
                Some(index) => index,
                None => {
                    rows.push(FeatureRow {
                        id: feature.id.clone(),
                        setting: feature.setting.clone(),
                        nodes: Vec::new(),
                    });
                    setting_known.push(true);
                    rows.len() - 1
                }
            };
            // The first answering node's setting stands for the cluster
            // (the setting is replicated; every node reads the same one).
            if !setting_known[index] {
                rows[index].setting = feature.setting.clone();
                setting_known[index] = true;
            }
            rows[index].nodes.push(feature.cell.clone());
        }
    }
    for row in &mut rows {
        for local in &answered {
            if !row
                .nodes
                .iter()
                .any(|cell| cell.node_id == local.node.node_id)
            {
                row.nodes.push(FeatureCell {
                    node_id: local.node.node_id.clone(),
                    state: cell_state::NOT_REPORTING.to_owned(),
                    ready: false,
                    outcomes: BTreeMap::new(),
                    outcomes_window: BTreeMap::new(),
                    last_success_unix: None,
                    last_refusal_unix: None,
                    recent_refusals: Vec::new(),
                });
            }
        }
    }
    ClusterFeatures {
        generated_unix: now_unix,
        window_seconds: WINDOW_SECONDS,
        nodes,
        features: rows,
    }
}

#[cfg(test)]
#[path = "cluster_features_tests.rs"]
mod tests;
