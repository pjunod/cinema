//! Private media-capability directory and diagnostics-only placement offers.
//!
//! P4 observes and ranks; it deliberately does not forward or start playback.
//! Snapshot polling never touches source paths, and offer fan-out only asks a
//! node to inspect replicated facts, recent readability, and its local cache.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{stream, StreamExt};
use plurx_core::cluster::membership::ActivityPeer;
#[cfg(test)]
use plurx_core::cluster::membership::MembershipManager;
use plurx_core::domain::MediaFile;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;

use crate::cluster::{Admission, Purpose};
use crate::http::peer_transport::{deadline_after, PeerAuthMode, PeerTransport};
use crate::state::AppState;

pub(crate) const SNAPSHOT_PATH: &str = "/internal/v1/media/snapshot";
pub(crate) const QUALITY_CANDIDATES_V2_PATH: &str = "/internal/v2/media/quality-candidates";
pub(crate) const QUALITY_CANDIDATES_PATH: &str = "/internal/v1/media/quality-candidates";
pub(crate) const QUALITY_CATALOG_DEADLINE: Duration =
    plurx_core::cluster::timing::pool::QUALITY_CATALOG_DEADLINE;
pub(crate) const OFFERS_PATH: &str = "/internal/v1/media/offers";
/// Protocol 14 seals a VOD copy's issued layout and soundtrack identities
/// in the strict worker contract before publishing the session (P62 S3).
/// Protocol 13 adds the split-copy offer contract (`OFFER_SPLIT_COPY`): an
/// offer for a predicted split copy names its audio-free video, so placement
/// and cache reuse no longer depend on the selected soundtrack (P62 S2).
/// Protocol 12 added `split_audio` to the strict SessionRequest.
/// Protocol 11 adds the server-selected F+ curve digest to strict SessionRequest.
/// Protocol 10 retains the original descriptive catalog query in the strict
/// CandidateCatalogContext. Protocol 9 added resolved audio facts. Exact-version
/// placement excludes older workers, so rolling upgrades retain an eligible
/// owner in each cohort and drain old ingress/sessions before the last old node.
pub(crate) const PROTOCOL_VERSION: i64 = 16;
/// The offer contract of every placement except a predicted split copy.
pub(crate) const OFFER_MUXED: &str = "hls-mpegts-v1";
/// A predicted split copy: one shared video-only rendition, with every
/// soundtrack beside it. The offer carries no audio selection.
pub(crate) const OFFER_SPLIT_COPY: &str = "hls-split-fmp4-v1";
pub(crate) const SNAPSHOT_INTERVAL: Duration = plurx_core::cluster::timing::pool::SNAPSHOT_INTERVAL;
pub(crate) const SNAPSHOT_DEADLINE: Duration = plurx_core::cluster::timing::pool::SNAPSHOT_DEADLINE;
pub(crate) const SNAPSHOT_EXPIRY: Duration = plurx_core::cluster::timing::pool::SNAPSHOT_EXPIRY;
pub(crate) const OFFER_DEADLINE: Duration = plurx_core::cluster::timing::pool::OFFER_DEADLINE;
const MAX_SNAPSHOT_BYTES: usize = 64 * 1024;
const MAX_OFFER_BYTES: usize = 64 * 1024;
pub(crate) const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_PEERS: usize = 64;
const MAX_CATALOGUE_SNAPSHOTS: usize = 64;
const MAX_CAPABILITIES: usize = 16;
const MAX_CAPABILITY_BYTES: usize = 64;
const MAX_TRACK_INDEX: i64 = 1_024;
const MAX_START_MILLIS: i64 = 366 * 24 * 60 * 60 * 1_000;
const ROOT_REFRESH_INTERVAL: Duration = plurx_core::cluster::timing::pool::ROOT_REFRESH_INTERVAL;
const ROOT_READABILITY_TTL: Duration = plurx_core::cluster::timing::pool::ROOT_READABILITY_TTL;
const ROOT_PROBE_COLLECTION_DEADLINE: Duration =
    plurx_core::cluster::timing::pool::ROOT_PROBE_COLLECTION_DEADLINE;
const MAX_LIBRARY_ROOTS: usize = 64;
// One complete timed-out predecessor generation cannot prevent the current
// configured generation from being observed. The process ceiling remains
// hard; exhaustion fails source evidence closed.
const MAX_ROOT_PROBE_CHILDREN: usize = MAX_LIBRARY_ROOTS * 2;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PressureBand {
    #[default]
    Idle,
    Moderate,
    High,
    Unavailable,
}

impl PressureBand {
    fn preference(self) -> u8 {
        match self {
            Self::Unavailable => 0,
            Self::High => 1,
            Self::Moderate => 2,
            Self::Idle => 3,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct EncoderOfferCapability {
    pub family: String,
    pub max_target_height: i64,
    pub decoders: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ToneMapOfferCapability {
    pub pipeline: String,
}

/// Recent observations, never capacity certificates. No sample is unknown,
/// and each fixed 30-second window expires without background probing.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct MediaIoObservation {
    pub storage_read_micros: Option<u64>,
    pub delivered_bytes_per_second: Option<u64>,
    pub peer_bytes_per_second: Option<u64>,
}
struct IoWindow {
    started: std::time::Instant,
    reads: u64,
    read_micros: u64,
    delivered: u64,
    peer: u64,
}
impl Default for IoWindow {
    fn default() -> Self {
        Self {
            started: std::time::Instant::now(),
            reads: 0,
            read_micros: 0,
            delivered: 0,
            peer: 0,
        }
    }
}
static MEDIA_IO: std::sync::LazyLock<Mutex<IoWindow>> =
    std::sync::LazyLock::new(|| Mutex::new(IoWindow::default()));
pub(crate) fn observe_media_io(delivered: u64, peer: u64, storage_read: Option<Duration>) {
    let mut window = MEDIA_IO
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if window.started.elapsed() >= Duration::from_secs(30) {
        *window = IoWindow::default();
    }
    window.delivered = window.delivered.saturating_add(delivered);
    window.peer = window.peer.saturating_add(peer);
    if let Some(elapsed) = storage_read {
        window.reads = window.reads.saturating_add(1);
        window.read_micros = window
            .read_micros
            .saturating_add(elapsed.as_micros().min(u64::MAX as u128) as u64);
    }
}
fn media_io_observation() -> MediaIoObservation {
    let window = MEDIA_IO
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let elapsed = window.started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    if elapsed >= 30_000 {
        return MediaIoObservation::default();
    }
    let rate = |bytes: u64| {
        (elapsed >= 1500 && bytes > 0).then(|| bytes.saturating_mul(1000) / elapsed.max(1))
    };
    MediaIoObservation {
        storage_read_micros: (window.reads > 0).then(|| window.read_micros / window.reads.max(1)),
        delivered_bytes_per_second: rate(window.delivered),
        peer_bytes_per_second: rate(window.peer),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct MediaNodeSnapshot {
    #[serde(default)]
    pub retained_output_receipts: bool,
    #[serde(default)]
    pub remote_processed_upgrades: bool,
    /// This node answers an authenticated PREPARE of a pending VOD successor
    /// by sealing its first-preparation output capture. A peer that predates
    /// capture (absent field, read as false) primes a full uncaptured
    /// attachment instead, which the origin's durable re-check then refuses.
    #[serde(default)]
    pub prepared_output_capture: bool,
    pub node_id: String,
    pub observed_at_unix_ms: i64,
    pub build: String,
    pub protocol_version: i64,
    pub encoders: Vec<EncoderOfferCapability>,
    pub tone_map: Vec<ToneMapOfferCapability>,
    pub hardware_slots_used: u32,
    pub hardware_slots_max: u32,
    pub software_threads_used: u32,
    pub software_threads_max: u32,
    pub scratch_bytes_free: u64,
    pub scratch_pressure: PressureBand,
    pub source_io_pressure: PressureBand,
    pub egress_pressure: PressureBand,
    pub live_waiting: bool,
    pub background_active: bool,
    #[serde(default)]
    pub io: MediaIoObservation,
    #[serde(default)]
    pub live_tv_processing: bool,
    /// Durable resource admission; distinct from the removed protocol-4 relay.
    #[serde(default)]
    pub live_tv_resource_processing: bool,
}

/// Separate additive protocol: old workers return 404 rather than parsing a
/// changed legacy placement envelope. Catalog inspection never starts media.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QualityCatalogRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_claim: Option<plurx_core::playback::audio::AudioClaim>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_delivery: Option<plurx_core::playback::audio::AudioDelivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_contract: Option<(bool, bool, bool)>,
    pub file_id: i64,
    pub source_size: i64,
    pub source_mtime: i64,
    pub caps: plurx_core::playback::DeviceCaps,
    pub audio_index: Option<i64>,
    pub audio_offset_ms: i64,
    pub subtitle_burn: Option<i64>,
    pub presentation: crate::transcode::Presentation,
}

impl QualityCatalogRequest {
    pub(crate) fn validate(&self) -> Result<(), CatalogValidationError> {
        let failure = |clause: &str, observed, limit| CatalogValidationError {
            clause: clause.to_owned(),
            observed,
            limit,
        };
        if self
            .audio_claim
            .as_ref()
            .is_some_and(|claim| !claim.valid_snapshot())
        {
            return Err(failure("audio_claim", 1, 0));
        }
        if self
            .audio_delivery
            .as_ref()
            .is_some_and(|audio| !audio.valid_snapshot())
        {
            return Err(failure("audio_delivery", 1, 0));
        }
        if self
            .copy_contract
            .is_some_and(|(_, preserve, convert)| convert && !preserve)
        {
            return Err(failure("copy_contract", 1, 0));
        }
        if self.file_id <= 0 || self.source_size < 0 || self.source_mtime < 0 {
            return Err(failure("source_identity", 0, 1));
        }
        if self.caps.v != plurx_core::playback::DeviceCaps::VERSION {
            return Err(failure("caps_version", usize::from(self.caps.v), 2));
        }
        if self.caps.video.len() > plurx_core::playback::MAX_CLIENT_DECODER_ENTRIES {
            return Err(failure(
                "video_entries",
                self.caps.video.len(),
                plurx_core::playback::MAX_CLIENT_DECODER_ENTRIES,
            ));
        }
        if self.caps.validate_audio_sinks().is_err() {
            return Err(failure("audio_sinks", self.caps.audio_sinks.len(), 0));
        }
        if self
            .caps
            .validate_progressive_hevc_sample_entries()
            .is_err()
        {
            return Err(failure("progressive_hevc_sample_entries", 1, 0));
        }
        if !(-15_000..=15_000).contains(&self.audio_offset_ms) {
            return Err(failure(
                "audio_offset",
                self.audio_offset_ms.unsigned_abs() as usize,
                15_000,
            ));
        }
        if [self.audio_index, self.subtitle_burn]
            .into_iter()
            .flatten()
            .any(|index| !(0..=MAX_TRACK_INDEX).contains(&index))
        {
            return Err(failure("track_index", 1, MAX_TRACK_INDEX as usize));
        }
        Ok(())
    }

    pub(crate) fn is_valid(&self) -> bool {
        self.validate().is_ok()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkerQualityCandidate {
    pub node_id: String,
    pub candidate: plurx_core::playback::candidate::QualityCandidate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<PlanningBinding>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dispatch_supported: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct CatalogValidationError {
    pub clause: String,
    pub observed: usize,
    pub limit: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum CatalogCause {
    RequestInvalid(CatalogValidationError),
    LocalDeadline,
    PeerDeadline,
    PeerBusy,
    Transport,
    Maintenance,
    StaleSource,
    AuthorityRefused,
    SnapshotUnavailable,
    PeerProtocol,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanningBinding {
    pub generation: i64,
    pub source_digest: String,
}
impl PlanningBinding {
    pub(crate) fn from_snapshot(snapshot: &plurx_core::store::PlaybackPlanningSnapshot) -> Self {
        use sha2::{Digest, Sha256};
        let encoded = serde_json::to_vec(&(
            "plurx:planning-source-reorder:v1",
            &snapshot.file,
            &snapshot.probe_json,
            crate::transcode::TranscodeManager::vod_reorder_from_snapshot(snapshot),
        ))
        .expect("source snapshot serializes");
        Self {
            generation: snapshot.generation,
            source_digest: hex::encode(Sha256::digest(encoded)),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BudgetedCatalogRequest {
    pub expected_binding: Option<PlanningBinding>,
    pub budget_ms: u32,
    pub request: QualityCatalogRequest,
}

/// The viewer can leave while an attempt owns its claim. Serialize that
/// departure with releasing the claim so a detached owner may finish its
/// current attempt, but cannot start another one.
#[derive(Default)]
struct CreateOwnership {
    deadline: Option<tokio::time::Instant>,
    detached: bool,
}

#[derive(Clone)]
pub(crate) struct CreateStartupBudget {
    pub deadline: tokio::time::Instant,
    calls: std::sync::Arc<std::sync::atomic::AtomicU32>,
    local_resolver_calls: std::sync::Arc<std::sync::atomic::AtomicU32>,
    binding: std::sync::Arc<std::sync::Mutex<Option<PlanningBinding>>>,
    /// The ONE advisory-evidence deadline of this create attempt, minted on
    /// first use and shared by every later advisory read of the same attempt
    /// (a re-admission starts a fresh one, [`begin_create_readmission`]).
    advisory: std::sync::Arc<std::sync::Mutex<Option<tokio::time::Instant>>>,
    /// The create's source link identity, fenced once and reused by every
    /// pre-start advisory read that derives a candidate binding from it.
    source_link: std::sync::Arc<
        std::sync::Mutex<Option<crate::http::hls::link_receipts::SourceLinkIdentity>>,
    >,
    /// Where this create spent its time and its Store operations, phase by
    /// phase. Shared with the create worker, so marks it records land here.
    phases: std::sync::Arc<std::sync::Mutex<CreatePhaseLedger>>,
    /// Set once per attempt, when the create acquires its durable request
    /// claim: the instant its owned work must be finished by, inside the
    /// claim's window. Before it is set the create's work runs to `deadline`,
    /// the viewer's. A re-admission clears it with the claim it described.
    owner: std::sync::Arc<std::sync::Mutex<CreateOwnership>>,
    /// When the viewer's whole start runs out: what it said it had left as
    /// this create began, unclamped. `deadline` bounds this create's answer;
    /// this bounds the work an owner does for it.
    viewer_end: tokio::time::Instant,
    /// The create's plan (D3b): whether it was read from this node's view,
    /// whether a catalog then refuted it by quorum (`StaleSource`) before the
    /// claim, and whether the create has re-planned from Authority.
    plan: std::sync::Arc<CreatePlanFlags>,
    /// The create's own plan (D3d): what its local catalog answers from
    /// instead of reading the planning snapshot again.
    start_plan: std::sync::Arc<std::sync::Mutex<Option<crate::http::hls::start_plan::StartPlan>>>,
}

/// [`CreateStartupBudget::plan`].
#[derive(Default)]
struct CreatePlanFlags {
    from_view: std::sync::atomic::AtomicBool,
    refuted: std::sync::atomic::AtomicBool,
    replanned: std::sync::atomic::AtomicBool,
}

/// Keeps the viewer's end a finite instant whatever a client sends; the
/// claim's window bounds an owner long before this does.
const VIEWER_REMAINING_CEILING_MS: u64 =
    plurx_core::cluster::timing::pool::VIEWER_REMAINING_CEILING_MS;

/// The per-phase split of one create, logged on its read-budget line.
///
/// Each mark closes the interval since the previous one (or since
/// [`CreateStartupBudget::begin_phases`]) and records its elapsed time and
/// the request's Store operations in it. Logging only: nothing reads it to
/// decide anything.
#[derive(Default)]
struct CreatePhaseLedger {
    /// When the previous interval closed, and the request's operation
    /// counts (local, authority, write) at that moment.
    last: Option<(tokio::time::Instant, [u64; 3])>,
    rendered: String,
}

impl CreatePhaseLedger {
    fn mark(&mut self, name: &str, now: tokio::time::Instant, counts: [u64; 3]) {
        use std::fmt::Write as _;

        let Some((since, before)) = self.last.replace((now, counts)) else {
            return;
        };
        let delta = |index: usize| counts[index].saturating_sub(before[index]);
        if !self.rendered.is_empty() {
            self.rendered.push(',');
        }
        let _ = write!(
            self.rendered,
            "{name}:{}ms/{}a/{}l/{}w",
            now.saturating_duration_since(since).as_millis(),
            delta(1),
            delta(0),
            delta(2),
        );
    }
}

impl CreateStartupBudget {
    pub(crate) fn new(remaining_ms: u64) -> Self {
        let now = tokio::time::Instant::now();
        Self {
            deadline: now + Duration::from_millis(remaining_ms.min(10_000)),
            viewer_end: now + Duration::from_millis(remaining_ms.min(VIEWER_REMAINING_CEILING_MS)),
            calls: Default::default(),
            local_resolver_calls: Default::default(),
            binding: Default::default(),
            advisory: Default::default(),
            source_link: Default::default(),
            phases: Default::default(),
            owner: Default::default(),
            plan: Default::default(),
            start_plan: Default::default(),
        }
    }
    /// The bound this create's own work runs to: the viewer's allowance until
    /// it owns its request claim, the claim's window after.
    pub(crate) fn work_deadline(&self) -> tokio::time::Instant {
        self.owner_deadline().unwrap_or(self.deadline)
    }
    /// When the create's owned work must end, once it owns its claim.
    pub(crate) fn owner_deadline(&self) -> Option<tokio::time::Instant> {
        self.ownership().deadline
    }
    fn ownership(&self) -> std::sync::MutexGuard<'_, CreateOwnership> {
        self.owner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn detach_viewer(&self) -> Option<tokio::time::Instant> {
        let mut owner = self.ownership();
        owner.detached = true;
        owner.deadline
    }
    /// Mark this attempt the owner of its claim until `deadline`, unless it
    /// already is: the first claim of an attempt fixes its window.
    fn own_until(&self, deadline: tokio::time::Instant) {
        self.ownership().deadline.get_or_insert(deadline);
    }
    /// Forget everything one create attempt set for itself, so the next
    /// attempt of the same request runs exactly as a fresh arrival would:
    /// on the viewer's allowance until its own claim, with its own advisory
    /// window, plan and source link. The request's accounting (catalog calls
    /// and phases) and the viewer's clocks are kept: they describe the
    /// request, not the attempt.
    fn reset_attempt(&self) -> bool {
        use std::sync::atomic::Ordering;
        fn clear<T>(slot: &std::sync::Mutex<Option<T>>) {
            *slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
        {
            let mut owner = self.ownership();
            owner.deadline = None;
            if owner.detached {
                return false;
            }
        }
        clear(&self.advisory);
        clear(&self.binding);
        clear(&self.source_link);
        clear(&self.start_plan);
        self.plan.from_view.store(false, Ordering::Relaxed);
        self.plan.refuted.store(false, Ordering::Relaxed);
        self.plan.replanned.store(false, Ordering::Relaxed);
        true
    }
    /// How long an owner works for this create's viewer: until the viewer's
    /// whole remaining start has run out plus `repost` (the wait and round
    /// trip of the re-post that brings its last retry to the owner), never
    /// past `claim_limit`. Past it nobody can take the answer, so a producer
    /// spawned then would run for nobody; the viewer's own answer deadline is
    /// never later than its end, so it is inside this window too.
    pub(crate) fn owner_window(
        &self,
        claim_limit: tokio::time::Instant,
        repost: Duration,
    ) -> tokio::time::Instant {
        (self.viewer_end + repost)
            .max(self.deadline)
            .min(claim_limit)
    }
    /// What is left of the viewer's whole start now: what a shared create's
    /// receiver forwards to its Source, so both hops run on this one clock.
    pub(crate) fn viewer_remaining(&self) -> Duration {
        self.viewer_end
            .saturating_duration_since(tokio::time::Instant::now())
    }
    pub(crate) fn calls(&self) -> u32 {
        self.calls.load(std::sync::atomic::Ordering::Relaxed)
    }
    pub(crate) fn local_resolver_calls(&self) -> u32 {
        self.local_resolver_calls
            .load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Open the first phase: `counts` is the request's operation snapshot as
    /// the measured window starts.
    pub(crate) fn begin_phases(&self, counts: [u64; 3]) {
        self.phases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last = Some((tokio::time::Instant::now(), counts));
    }
    /// Close the current phase directly, for the caller that owns the
    /// budget rather than running inside its scope.
    pub(crate) fn mark_phase(&self, name: &str, counts: [u64; 3]) {
        self.phases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mark(name, tokio::time::Instant::now(), counts);
    }
    /// The phases recorded so far, as `name:ms/Na/Nl/Nw,…` (authority reads,
    /// local reads, writes).
    pub(crate) fn phases(&self) -> String {
        self.phases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .rendered
            .clone()
    }
    pub(crate) fn scope<T>(
        &self,
        future: impl std::future::Future<Output = T>,
    ) -> impl std::future::Future<Output = T> {
        CREATE_STARTUP_BUDGET.scope(self.clone(), Box::pin(future))
    }
}
/// A local worker is owned past HTTP cancellation, but its critical-path
/// Store reads and remaining startup allowance still belong to the create.
pub(crate) fn spawn_create_worker<T: Send + 'static>(
    future: impl std::future::Future<Output = T> + Send + 'static,
) -> tokio::task::JoinHandle<T> {
    let counts = plurx_core::store::current_http_store_operations().unwrap_or_default();
    // The worker outlives the attempt that spawned it, so it does not carry the
    // attempt's plan: its catalog calls read by quorum (D3 review N1).
    let budget = CREATE_STARTUP_BUDGET
        .try_with(|budget| {
            let mut budget = budget.clone();
            budget.start_plan = Default::default();
            budget
        })
        .ok();
    let future = Box::pin(future);
    tokio::spawn(async move {
        let work = plurx_core::store::scope_http_store_operations(counts, future);
        if let Some(budget) = budget {
            budget.scope(work).await
        } else {
            work.await
        }
    })
}

/// A create-pipeline root run at the base of its own worker task and owned
/// by the future that awaits it, exactly as if it were polled inline:
/// dropping this cancels the work, and a panic resumes in the awaiting future.
///
/// The VOD create pipeline's poll frames are deep. An unoptimized build needs
/// over 1 MiB of worker stack for them alone, so polling a pipeline root
/// beneath another pipeline's frames can exhaust Tokio's 2 MiB worker stack.
/// `Box::pin` moves future state to the heap but does not reduce poll depth.
/// Run each root here, as first-play runs its create under
/// [`spawn_create_worker`].
pub(crate) struct CancellingTask<T: Send + 'static> {
    task: Option<tokio::task::JoinHandle<T>>,
}

impl<T: Send + 'static> CancellingTask<T> {
    pub(crate) fn spawn(future: impl std::future::Future<Output = T> + Send + 'static) -> Self {
        Self {
            task: Some(spawn_create_worker(tracing::Instrument::in_current_span(
                future,
            ))),
        }
    }

    /// The work's answer. Cancel-safe: a wait dropped part-way leaves the
    /// work running for [`Self::cancel`] or this value's drop to end.
    pub(crate) async fn join(&mut self) -> T {
        let Some(task) = self.task.as_mut() else {
            unreachable!("a cancelling task is joined at most once")
        };
        let answer = task.await;
        self.task = None;
        resume_task_answer(answer)
    }

    /// End the work and wait until its future has been dropped, so every
    /// guard it held has settled before the caller releases its own.
    pub(crate) async fn cancel(mut self) {
        let Some(task) = self.task.take() else {
            return;
        };
        task.abort();
        if let Err(error) = task.await {
            if error.is_panic() {
                std::panic::resume_unwind(error.into_panic());
            }
        }
    }
}

fn resume_task_answer<T>(answer: Result<T, tokio::task::JoinError>) -> T {
    match answer {
        Ok(value) => value,
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        Err(_) => unreachable!("only its owner cancels a cancelling task"),
    }
}

impl<T: Send + 'static> Drop for CancellingTask<T> {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// The create task an HTTP request waits on.
///
/// Until the create owns its durable request claim it is that request, and
/// dropping this (the viewer went away, or its allowance ended) cancels it, as
/// the request future itself used to be cancelled. From the claim on it is the
/// claim's owner: dropping this leaves it running to activation or failure,
/// and only its owner deadline ends it, so a viewer that gave up mid-start
/// never reaps the session its retry is about to be handed.
pub(crate) struct OwnedCreate<T: Send + 'static> {
    budget: CreateStartupBudget,
    task: Option<tokio::task::JoinHandle<T>>,
}

impl<T: Send + 'static> OwnedCreate<T> {
    pub(crate) fn spawn(
        budget: &CreateStartupBudget,
        future: impl std::future::Future<Output = T> + Send + 'static,
    ) -> Self {
        Self {
            budget: budget.clone(),
            // The request's span goes with it, so the create's log lines
            // keep their request context after the viewer has gone.
            task: Some(tokio::spawn(tracing::Instrument::in_current_span(future))),
        }
    }

    /// The create's answer. Cancel-safe: a wait dropped part-way leaves the
    /// task to the rules above.
    pub(crate) async fn join(&mut self) -> Result<T, tokio::task::JoinError> {
        let Some(task) = self.task.as_mut() else {
            unreachable!("an owned create is joined at most once")
        };
        let answer = task.await;
        self.task = None;
        answer
    }
}

impl<T: Send + 'static> Drop for OwnedCreate<T> {
    fn drop(&mut self) {
        let Some(task) = self.task.take() else {
            return;
        };
        let (Some(deadline), Ok(runtime)) = (
            self.budget.detach_viewer(),
            tokio::runtime::Handle::try_current(),
        ) else {
            task.abort();
            return;
        };
        let abort = task.abort_handle();
        std::mem::drop(runtime.spawn(async move {
            // Aborting drops the create at its await point; its armed guards
            // then stop the worker and settle the claim, as for any failure.
            if tokio::time::timeout_at(deadline, task).await.is_err() {
                abort.abort();
            }
        }));
    }
}

/// Mark the running create as the owner of its durable request claim, with
/// its owned work bounded by `deadline`; a no-op outside a create. Every
/// create-stage deadline taken after this runs to it rather than to the
/// viewer's allowance. Production owns through [`own_create_for_viewer`];
/// the tests that pin the detached window set it directly.
#[cfg(test)]
pub(crate) fn own_create_until(deadline: tokio::time::Instant) {
    let _ = CREATE_STARTUP_BUDGET.try_with(|budget| {
        budget.own_until(deadline);
    });
}

/// Mark the running create as the owner of its durable request claim for as
/// long as its viewer can still take the answer
/// ([`CreateStartupBudget::owner_window`]), never past `claim_limit`; a no-op
/// outside a create.
pub(crate) fn own_create_for_viewer(claim_limit: tokio::time::Instant, repost: Duration) {
    let _ = CREATE_STARTUP_BUDGET.try_with(|budget| {
        budget.own_until(budget.owner_window(claim_limit, repost));
    });
}

/// Begin a re-admission of the running create: its previous attempt was
/// refused and its claim settled by that attempt's guards, so nothing it
/// set for itself may carry over. From here the create is again the viewer's
/// request, cancelled with it and bounded by its allowance, until the next
/// attempt claims. Refuse a new admission if the viewer already left while
/// the old claim was owned. Outside a budget scope there is no detached task.
pub(crate) fn begin_create_readmission() -> bool {
    CREATE_STARTUP_BUDGET
        .try_with(CreateStartupBudget::reset_attempt)
        .unwrap_or(true)
}

/// When the running create's owned work must end, if it owns its claim now;
/// `None` outside a create.
#[cfg(test)]
pub(crate) fn create_owner_deadline() -> Option<tokio::time::Instant> {
    CREATE_STARTUP_BUDGET
        .try_with(CreateStartupBudget::owner_deadline)
        .ok()
        .flatten()
}

/// Close the current create phase as `name`; a no-op outside a create.
///
/// The interval it closes carries the elapsed time and the Store operations
/// this request performed since the previous mark, and is printed on the
/// create's `create startup read budget finished` line.
pub(crate) fn mark_create_phase(name: &str) {
    let _ = CREATE_STARTUP_BUDGET.try_with(|budget| {
        let counts = plurx_core::store::current_http_store_operations()
            .map(|counts| counts.snapshot())
            .unwrap_or_default();
        budget.mark_phase(name, counts);
    });
}

pub(crate) fn create_stage_deadline(maximum: Duration) -> tokio::time::Instant {
    let deadline = deadline_after(maximum);
    CREATE_STARTUP_BUDGET
        .try_with(|budget| deadline.min(budget.work_deadline() - Duration::from_millis(250)))
        .unwrap_or(deadline)
}

/// The advisory share of a request that must answer by `deadline`: at most
/// `maximum`, and never more than half of what remains, so the work that has
/// to finish before the deadline (durable writes, dispatch, the answer)
/// always keeps the majority of it.
pub(crate) fn advisory_share(
    deadline: tokio::time::Instant,
    maximum: Duration,
) -> tokio::time::Instant {
    let now = tokio::time::Instant::now();
    now + maximum.min(deadline.saturating_duration_since(now) / 2)
}

/// The advisory-evidence deadline of the request this task serves.
///
/// Inside a create it is minted ONCE, on first use, as [`advisory_share`] of
/// the remaining startup budget, and every later advisory read of the same
/// create shares it: advisory reads taken one after another can no longer
/// each spend a fresh window and add up to the whole startup budget. Outside
/// a create the caller's request takes one `maximum` window per decision.
pub(crate) fn create_advisory_deadline(maximum: Duration) -> tokio::time::Instant {
    CREATE_STARTUP_BUDGET
        .try_with(|budget| {
            let deadline = advisory_share(budget.work_deadline(), maximum);
            *budget
                .advisory
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_or_insert(deadline)
        })
        .unwrap_or_else(|_| deadline_after(maximum))
}

/// The source link identity this create already fenced, if `matches` accepts
/// it. `None` outside a create.
pub(crate) fn create_source_link(
    matches: impl FnOnce(&crate::http::hls::link_receipts::SourceLinkIdentity) -> bool,
) -> Option<crate::http::hls::link_receipts::SourceLinkIdentity> {
    CREATE_STARTUP_BUDGET
        .try_with(|budget| {
            budget
                .source_link
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .filter(|identity| matches(identity))
                .cloned()
        })
        .ok()
        .flatten()
}

/// Remember the create's fenced source link identity; a no-op outside one.
pub(crate) fn remember_create_source_link(
    identity: &crate::http::hls::link_receipts::SourceLinkIdentity,
) {
    let _ = CREATE_STARTUP_BUDGET.try_with(|budget| {
        *budget
            .source_link
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(identity.clone());
    });
}

/// Remember the create's plan: the binding its catalog requests carry, and
/// whether it was read from this node's view (D3b). A no-op outside a create.
pub(crate) fn capture_create_plan(plan: &crate::http::hls::start_plan::StartPlan) -> CapturedPlan {
    use std::sync::atomic::Ordering;
    let held = CREATE_STARTUP_BUDGET.try_with(|budget| {
        *budget
            .binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(plan.binding.clone());
        *budget
            .start_plan
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(plan.clone());
        budget.plan.from_view.store(
            plan.source == plurx_core::store::ViewSource::View,
            Ordering::Relaxed,
        );
        budget.start_plan.clone()
    });
    CapturedPlan(held.ok())
}

/// The create attempt's hold on its captured plan: dropping it, when the
/// attempt ends or is cancelled, clears the plan, so a later catalog call in
/// the same scope reads by quorum instead of answering from a plan that
/// belongs to an attempt that is over.
#[must_use = "the plan is cleared when this is dropped"]
pub(crate) struct CapturedPlan(
    Option<std::sync::Arc<std::sync::Mutex<Option<crate::http::hls::start_plan::StartPlan>>>>,
);

impl Drop for CapturedPlan {
    fn drop(&mut self) {
        if let Some(held) = self.0.take() {
            *held
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
    }
}

/// The plan this create captured for `file_id`, when it is inside a create.
fn create_plan_for(file_id: i64) -> Option<crate::http::hls::start_plan::StartPlan> {
    CREATE_STARTUP_BUDGET
        .try_with(|budget| {
            budget
                .start_plan
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        })
        .ok()
        .flatten()
        .filter(|plan| plan.snapshot.file.id == file_id)
}

/// Whether the create's view plan was refuted by a catalog and is still
/// unclaimed and not yet re-planned: the attempt ends before it picks a
/// candidate, and [`take_create_replan`] acts on the same flag.
pub(crate) fn create_plan_refuted() -> bool {
    use std::sync::atomic::Ordering;
    CREATE_STARTUP_BUDGET
        .try_with(|budget| {
            budget.owner_deadline().is_none()
                && budget.plan.from_view.load(Ordering::Relaxed)
                && budget.plan.refuted.load(Ordering::Relaxed)
                && !budget.plan.replanned.load(Ordering::Relaxed)
        })
        .unwrap_or(false)
}

/// A catalog answered for this create: `StaleSource` from any node means a
/// quorum read holds another revision than the plan (D3b, review B1). Only
/// noted before the claim, while a re-plan costs nothing durable.
pub(crate) fn note_create_catalog(result: &QualityCatalogResult) {
    let _ = CREATE_STARTUP_BUDGET.try_with(|budget| {
        if budget.owner_deadline().is_none() && result.causes.contains(&CatalogCause::StaleSource) {
            budget
                .plan
                .refuted
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
}

/// Whether this create should plan again from Authority, once: its plan
/// came from the view, a catalog refuted it by quorum, no claim is held yet,
/// and it has not re-planned. Taking it marks the create re-planned.
pub(crate) fn take_create_replan() -> bool {
    use std::sync::atomic::Ordering;
    CREATE_STARTUP_BUDGET
        .try_with(|budget| {
            budget.owner_deadline().is_none()
                && budget.plan.from_view.load(Ordering::Relaxed)
                && budget.plan.refuted.swap(false, Ordering::Relaxed)
                && !budget.plan.replanned.swap(true, Ordering::Relaxed)
        })
        .unwrap_or(false)
}

/// Whether this create re-planned and must read its plan from Authority.
pub(crate) fn create_replanned() -> bool {
    CREATE_STARTUP_BUDGET
        .try_with(|budget| {
            budget
                .plan
                .replanned
                .load(std::sync::atomic::Ordering::Relaxed)
        })
        .unwrap_or(false)
}

tokio::task_local! { static CREATE_STARTUP_BUDGET: CreateStartupBudget; }

pub(crate) fn note_local_catalog_resolution() {
    let _ = CREATE_STARTUP_BUDGET.try_with(|budget| {
        budget
            .local_resolver_calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    });
}

/// Completion and bounded causes survive aggregation; empty rows alone are
/// never proof that discovery completed.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QualityCatalogResult {
    pub candidates: Vec<WorkerQualityCandidate>,
    pub authority_refused: bool,
    pub complete: bool,
    pub causes: Vec<CatalogCause>,
    /// Measurements from this node's completed resolver invocation. Worker
    /// responses and cached peer observations carry only catalog descriptions.
    #[serde(skip)]
    pub local_measurements: Option<LocalCatalogMeasurements>,
}

#[derive(Clone, Debug)]
pub(crate) struct LocalCatalogMeasurements {
    pub binding: PlanningBinding,
    pub outputs: Vec<crate::vodserve::retained::MeasuredCandidateOutput>,
    pub create_receipts: Option<CreateReceiptMeasurements>,
}

/// Discovery-time evidence eligible under the response's decoder snapshot.
/// Dispatch still chooses which audio byte identity and copy recipe to report.
#[derive(Clone, Debug)]
pub(crate) struct CreateReceiptMeasurements {
    pub audio_index: Option<i64>,
    pub audio_offset_ms: i64,
    pub subtitle_burn: Option<i64>,
    pub copy_contract: Option<(bool, bool, bool)>,
    pub copy_matches_default: bool,
    pub outputs: Vec<crate::vodserve::retained::CatalogMeasuredOutput>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct MediaOfferRequest {
    pub protocol_version: i64,
    pub request_fingerprint: String,
    pub file_id: i64,
    pub source_size: i64,
    pub source_mtime: i64,
    pub decoder: String,
    pub target_height: i64,
    pub start_millis: i64,
    pub audio_index: Option<i64>,
    pub subtitle_index: Option<i64>,
    pub hdr10: bool,
    pub output_contract: String,
    pub scratch_bytes_required: u64,
}

impl MediaOfferRequest {
    /// An offer for the presentation the ingress predicts. A split copy's
    /// offer drops the audio selection: its video is the same for every
    /// soundtrack, so every soundtrack must place and reuse the same way.
    pub(crate) fn new(
        file: &MediaFile,
        target_height: i64,
        start_millis: i64,
        audio_index: Option<i64>,
        subtitle_index: Option<i64>,
        hdr10: bool,
        split_copy: bool,
    ) -> Result<Self, &'static str> {
        let audio_index = if split_copy { None } else { audio_index };
        let decoder = decoder_contract(file).ok_or("unsupported_decoder")?;
        let scratch_bytes_required = scratch_estimate(file, target_height);
        let mut request = Self {
            protocol_version: PROTOCOL_VERSION,
            request_fingerprint: String::new(),
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            decoder: decoder.to_owned(),
            target_height,
            start_millis,
            audio_index,
            subtitle_index,
            hdr10,
            output_contract: if split_copy {
                OFFER_SPLIT_COPY
            } else {
                OFFER_MUXED
            }
            .to_owned(),
            scratch_bytes_required,
        };
        request.request_fingerprint = request.fingerprint();
        request
            .is_valid()
            .then_some(request)
            .ok_or("invalid_request")
    }

    pub(crate) fn is_valid(&self) -> bool {
        self.protocol_version == PROTOCOL_VERSION
            && self.file_id > 0
            && self.source_size >= 0
            && self.source_mtime >= 0
            && (crate::transcode::MIN_HEIGHT..=crate::transcode::MAX_HEIGHT)
                .contains(&self.target_height)
            && (0..=MAX_START_MILLIS).contains(&self.start_millis)
            && self
                .audio_index
                .is_none_or(|index| (0..=MAX_TRACK_INDEX).contains(&index))
            && self
                .subtitle_index
                .is_none_or(|index| (0..=MAX_TRACK_INDEX).contains(&index))
            && self.decoder.len() <= MAX_CAPABILITY_BYTES
            && !self.decoder.is_empty()
            && (self.output_contract == OFFER_MUXED
                || (self.output_contract == OFFER_SPLIT_COPY
                    && self.audio_index.is_none()
                    && self.subtitle_index.is_none()))
            && self.scratch_bytes_required > 0
            && self.request_fingerprint.len() == 64
            && self.request_fingerprint == self.fingerprint()
    }

    fn fingerprint(&self) -> String {
        let mut hasher = Sha256::new();
        for value in [
            self.protocol_version.to_string(),
            self.file_id.to_string(),
            self.source_size.to_string(),
            self.source_mtime.to_string(),
            self.decoder.clone(),
            self.target_height.to_string(),
            self.start_millis.to_string(),
            self.audio_index
                .map_or_else(String::new, |value| value.to_string()),
            self.subtitle_index
                .map_or_else(String::new, |value| value.to_string()),
            u8::from(self.hdr10).to_string(),
            self.output_contract.clone(),
            self.scratch_bytes_required.to_string(),
        ] {
            hasher.update(u64::try_from(value.len()).unwrap_or(u64::MAX).to_be_bytes());
            hasher.update(value.as_bytes());
        }
        hex::encode(hasher.finalize())
    }

    pub(crate) fn split_copy(&self) -> bool {
        self.output_contract == OFFER_SPLIT_COPY
    }

    /// The key rendezvous ranks peers by. A split copy is keyed on its video
    /// alone — source, decoder and contract — so viewers who start the same
    /// title at another position or in another language rank the same peers
    /// in the same order. Every other offer keeps its request fingerprint.
    pub(crate) fn placement_key(&self) -> String {
        if !self.split_copy() {
            return self.request_fingerprint.clone();
        }
        let mut hasher = Sha256::new();
        for value in [
            self.protocol_version.to_string(),
            self.file_id.to_string(),
            self.source_size.to_string(),
            self.source_mtime.to_string(),
            self.decoder.clone(),
            self.output_contract.clone(),
        ] {
            hasher.update(u64::try_from(value.len()).unwrap_or(u64::MAX).to_be_bytes());
            hasher.update(value.as_bytes());
        }
        hex::encode(hasher.finalize())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MediaDeliveryMethod {
    Transcode,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct MediaOffer {
    pub node_id: String,
    pub request_fingerprint: String,
    pub eligible: bool,
    pub refusal_code: Option<String>,
    pub cache_hit: bool,
    pub source_likely_readable: bool,
    pub scratch_bytes_required: u64,
    pub scratch_bytes_free: u64,
    pub source_io_pressure: PressureBand,
    pub egress_pressure: PressureBand,
    pub method: MediaDeliveryMethod,
    pub encoder: String,
    pub pipeline: String,
    pub free_hardware_slots: u32,
    pub free_software_threads: u32,
    pub recent_speed: Option<f64>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub(crate) struct PlacementDiagnostics {
    pub request_fingerprint: String,
    pub budget_ms: u64,
    pub selected_node_id: Option<String>,
    pub offers: Vec<MediaOffer>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct MediaDirectoryDiagnostics {
    pub protocol_version: i64,
    pub remote_placement_enabled: bool,
    pub remote_placement_rollout_ready: bool,
    pub remote_placement_ready: bool,
    pub session_takeover_enabled: bool,
    pub session_takeover_ready: bool,
    pub local_active_sessions: usize,
    pub snapshot_interval_seconds: u64,
    pub snapshot_expiry_seconds: u64,
    pub nodes: Vec<MediaNodeSnapshot>,
}

#[derive(Clone, Debug)]
struct CachedSnapshot {
    snapshot: MediaNodeSnapshot,
    expires_at: tokio::time::Instant,
}

/// Descriptions only: no execution context, token or admission proof is held.
struct CachedCatalogue {
    result: QualityCatalogResult,
    expires_at: tokio::time::Instant,
    inserted_at: tokio::time::Instant,
}

#[derive(Default)]
struct CatalogueSnapshots {
    entries: BTreeMap<[u8; 32], CachedCatalogue>,
}

impl CatalogueSnapshots {
    fn get(&mut self, key: &[u8; 32], now: tokio::time::Instant) -> Option<QualityCatalogResult> {
        self.entries.retain(|_, row| now < row.expires_at);
        self.entries.get(key).map(|row| row.result.clone())
    }

    fn insert(
        &mut self,
        key: [u8; 32],
        expires_at: tokio::time::Instant,
        binding: &PlanningBinding,
        result: &QualityCatalogResult,
        now: tokio::time::Instant,
    ) {
        // Never turn an incomplete/refused/legacy answer into a reusable fact.
        if now >= expires_at
            || !result.complete
            || result.authority_refused
            || !result.causes.is_empty()
            || result.candidates.len() > 32
            || result.candidates.iter().any(|row| {
                row.partial
                    || row.binding.as_ref() != Some(binding)
                    || !row.candidate.identity_matches()
            })
        {
            return;
        }
        if !serde_json::to_vec(result).is_ok_and(|bytes| bytes.len() <= MAX_OFFER_BYTES) {
            return;
        }
        self.entries.retain(|_, row| now < row.expires_at);
        if !self.entries.contains_key(&key) && self.entries.len() >= MAX_CATALOGUE_SNAPSHOTS {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, row)| row.inserted_at)
                .map(|(key, _)| *key)
                .expect("a full catalogue cache has an oldest entry");
            self.entries.remove(&oldest);
        }
        self.entries.insert(
            key,
            CachedCatalogue {
                result: result.clone(),
                expires_at,
                inserted_at: now,
            },
        );
    }
}

fn catalogue_transport_cause(
    error: crate::http::peer_transport::PeerTransportError,
) -> CatalogCause {
    use crate::http::peer_transport::PeerTransportError;
    match error {
        PeerTransportError::TimedOut => CatalogCause::PeerDeadline,
        PeerTransportError::InvalidResponse => CatalogCause::PeerProtocol,
        PeerTransportError::Unreachable => CatalogCause::Transport,
        PeerTransportError::LocalUnavailable => CatalogCause::SnapshotUnavailable,
        PeerTransportError::UnauthenticatedStatus(_) => CatalogCause::PeerProtocol,
        PeerTransportError::AuthenticationRefused(reason) => {
            use crate::cluster::calls::PeerAuthRefusal;
            match reason {
                PeerAuthRefusal::RateLimited | PeerAuthRefusal::ReplayCapacity => {
                    CatalogCause::PeerBusy
                }
                PeerAuthRefusal::AuthorityUnavailable => CatalogCause::SnapshotUnavailable,
                PeerAuthRefusal::InvalidProof | PeerAuthRefusal::Unclassified => {
                    CatalogCause::AuthorityRefused
                }
            }
        }
    }
}

/// Scope from the current roster and a still-fresh actual advertisement.
/// The selected owner reconstructs its exact recipe before execution.
fn catalogue_snapshot_scope(
    request: &QualityCatalogRequest,
    binding: &PlanningBinding,
    peer: &ActivityPeer,
    snapshot: &CachedSnapshot,
    now: tokio::time::Instant,
) -> Option<([u8; 32], tokio::time::Instant)> {
    if !peer.reachable
        || peer.http_base.is_none()
        || peer.node_id != snapshot.snapshot.node_id
        || snapshot.snapshot.protocol_version != PROTOCOL_VERSION
        || now >= snapshot.expires_at
    {
        return None;
    }
    let scope = serde_json::to_vec(&(
        request,
        binding,
        &peer.node_id,
        &peer.http_base,
        &snapshot.snapshot,
    ))
    .ok()?;
    Some((Sha256::digest(scope).into(), snapshot.expires_at))
}

#[derive(Clone, Copy, Debug)]
struct RootReadability {
    readable: bool,
    observed_at: tokio::time::Instant,
}

struct RootProbe {
    child: tokio::process::Child,
    kill_sent: bool,
    /// Keeps the probe listed with its priority class until it is reaped.
    _job: Option<crate::process_control::ChildJob>,
}

#[derive(Default)]
struct RootProbeRegistry {
    running: BTreeMap<PathBuf, RootProbe>,
    completed: Vec<(PathBuf, RootReadability)>,
}

#[derive(Clone)]
pub(crate) struct MediaPool {
    directory: crate::cluster::Directory,
    transport: PeerTransport,
    snapshots: Arc<RwLock<BTreeMap<String, CachedSnapshot>>>,
    catalogues: Arc<Mutex<CatalogueSnapshots>>,
    root_readability: Arc<RwLock<BTreeMap<PathBuf, RootReadability>>>,
    root_probes: Arc<Mutex<RootProbeRegistry>>,
    root_probe_launcher: Arc<tokio::sync::Semaphore>,
    /// Peer answers a test queues in place of the transport's (one entry per
    /// catalog fan-out), so a create can be driven end to end against a peer
    /// that refutes its plan.
    #[cfg(test)]
    injected_peer_answers:
        Arc<std::sync::Mutex<std::collections::VecDeque<Vec<QualityCatalogResult>>>>,
}

impl MediaPool {
    #[cfg(test)]
    pub(crate) fn inject_peer_answers_for_test(&self, answers: Vec<QualityCatalogResult>) {
        self.injected_peer_answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(answers);
    }

    #[cfg(test)]
    pub(crate) fn injected_peer_answers_left_for_test(&self) -> usize {
        self.injected_peer_answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    pub(crate) async fn retained_output_receiver(&self, node_id: &str) -> bool {
        let now = tokio::time::Instant::now();
        self.snapshots
            .read()
            .await
            .get(node_id)
            .is_some_and(|cached| {
                now <= cached.expires_at
                    && cached.snapshot.protocol_version == PROTOCOL_VERSION
                    && cached.snapshot.retained_output_receipts
            })
    }

    pub(crate) async fn remote_processed_upgrade_receiver(&self, node_id: &str) -> bool {
        let now = tokio::time::Instant::now();
        self.snapshots
            .read()
            .await
            .get(node_id)
            .is_some_and(|cached| {
                now <= cached.expires_at
                    && cached.snapshot.protocol_version == PROTOCOL_VERSION
                    && cached.snapshot.remote_processed_upgrades
            })
    }

    /// A remote successor owner seals first-preparation output capture only
    /// when its fresh, same-protocol advertisement says so — the same
    /// negotiation as [`Self::retained_output_receiver`], and a capture
    /// receiver is necessarily also a retained-output receiver.
    pub(crate) async fn prepared_output_capture_receiver(&self, node_id: &str) -> bool {
        let now = tokio::time::Instant::now();
        self.snapshots
            .read()
            .await
            .get(node_id)
            .is_some_and(|cached| {
                now <= cached.expires_at
                    && cached.snapshot.protocol_version == PROTOCOL_VERSION
                    && cached.snapshot.retained_output_receipts
                    && cached.snapshot.prepared_output_capture
            })
    }

    /// Every peer this ingress holds a fresh advertisement for, with the
    /// reason it could answer no offer (`None` = eligible owner). A peer
    /// absent here has no fresh, exact-protocol snapshot.
    pub(crate) async fn placement_owner_reasons(&self) -> BTreeMap<String, Option<&'static str>> {
        let now = tokio::time::Instant::now();
        self.snapshots
            .read()
            .await
            .iter()
            .filter(|(_, cached)| now <= cached.expires_at)
            .map(|(node_id, cached)| (node_id.clone(), placement_refusal(&cached.snapshot)))
            .collect()
    }

    /// Cache one peer advertisement as the poll loop would.
    #[cfg(test)]
    pub(crate) async fn cache_snapshot_for_test(&self, snapshot: MediaNodeSnapshot) {
        self.snapshots.write().await.insert(
            snapshot.node_id.clone(),
            CachedSnapshot {
                snapshot,
                expires_at: tokio::time::Instant::now() + SNAPSHOT_EXPIRY,
            },
        );
    }
    pub(crate) fn new(transport: PeerTransport, directory: crate::cluster::Directory) -> Arc<Self> {
        Arc::new(Self {
            transport,
            directory,
            snapshots: Arc::new(RwLock::new(BTreeMap::new())),
            catalogues: Arc::new(Mutex::new(CatalogueSnapshots::default())),
            root_readability: Arc::new(RwLock::new(BTreeMap::new())),
            root_probes: Arc::new(Mutex::new(RootProbeRegistry::default())),
            root_probe_launcher: Arc::new(tokio::sync::Semaphore::new(1)),
            #[cfg(test)]
            injected_peer_answers: Default::default(),
        })
    }

    /// Ready media targets, learners included (was `media_peers`).
    async fn media_workers(&self) -> Result<Vec<ActivityPeer>, crate::cluster::ClusterError> {
        Ok(self
            .directory
            .peers(Purpose::MediaWorkers)
            .await?
            .all()
            .to_vec())
    }

    pub(crate) async fn poll_loop(self: Arc<Self>) {
        let mut interval = tokio::time::interval(SNAPSHOT_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            if let Err(error) = self.poll_once().await {
                tracing::debug!(%error, "media snapshot poll unavailable");
            }
        }
    }

    /// Refresh root-scoped source facts independently of placement traffic.
    /// Offers only read this memory; they never wake every candidate NAS.
    pub(crate) async fn root_readability_loop(
        self: Arc<Self>,
        store: Arc<dyn plurx_core::store::Store>,
    ) {
        let mut interval = tokio::time::interval(ROOT_REFRESH_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            self.refresh_root_readability(store.as_ref()).await;
        }
    }

    async fn refresh_root_readability(&self, store: &dyn plurx_core::store::Store) {
        let peers = match tokio::time::timeout(ROOT_PROBE_COLLECTION_DEADLINE, self.media_workers())
            .await
        {
            Ok(Ok(peers)) => peers,
            Ok(Err(error)) => {
                tracing::debug!(%error, "media root probe membership unavailable");
                return;
            }
            Err(_) => {
                tracing::debug!("media root probe membership timed out");
                return;
            }
        };
        if !has_reachable_media_peer(&peers) {
            self.root_readability.write().await.clear();
            return;
        }
        let libraries = match tokio::time::timeout(
            ROOT_PROBE_COLLECTION_DEADLINE,
            store.list_libraries(),
        )
        .await
        {
            Ok(Ok(libraries)) => libraries,
            Ok(Err(error)) => {
                tracing::debug!(%error, "media root readability inventory unavailable");
                return;
            }
            Err(_) => {
                tracing::debug!("media root readability inventory timed out");
                return;
            }
        };
        let roots =
            bounded_command_safe_roots(libraries.into_iter().flat_map(|library| library.paths));
        self.root_readability
            .write()
            .await
            .retain(|root, _| roots.contains(root));
        // The common budget includes synchronous child launch. A slow or
        // saturated process table cannot extend source admission past the
        // same deadline merely by making spawn calls expensive.
        let deadline = deadline_after(ROOT_PROBE_COLLECTION_DEADLINE);
        let mut outcomes = self.reap_root_probes();
        self.start_root_probes(&roots, deadline).await;
        outcomes.extend(self.reap_root_probes_until(&roots, deadline));
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                // Fence every still-tracked observation before inspecting
                // child status. A successful exit noticed after the deadline
                // is therefore permanently negative.
                self.signal_timed_out_root_probes(&roots);
                break;
            }
            outcomes.extend(self.reap_root_probes_until(&roots, deadline));
            if !self.has_running_root_probe(&roots) {
                break;
            }
            tokio::time::sleep_until((now + Duration::from_millis(20)).min(deadline)).await;
        }
        // Mark deadline expiry before the final reap. A process that completed
        // after the deadline but before this observation can only publish a
        // failed fact, never a fresh positive one.
        self.signal_timed_out_root_probes(&roots);
        outcomes.extend(self.reap_root_probes());
        let mut readability = self.root_readability.write().await;
        for (root, fact) in outcomes {
            if roots.contains(&root) {
                readability.insert(root, fact);
            }
        }
    }

    async fn start_root_probes(&self, roots: &BTreeSet<PathBuf>, deadline: tokio::time::Instant) {
        if tokio::time::Instant::now() >= deadline {
            return;
        }
        let Ok(permit) = Arc::clone(&self.root_probe_launcher).try_acquire_owned() else {
            // A previous process-table call is still outstanding. Do not
            // queue another blocking launcher behind it.
            return;
        };
        let roots = roots.clone();
        let registry = Arc::clone(&self.root_probes);
        let runtime = tokio::runtime::Handle::current();
        let launcher = tokio::task::spawn_blocking(move || {
            let _runtime = runtime.enter();
            for root in roots {
                if tokio::time::Instant::now() >= deadline {
                    break;
                }
                let can_start = {
                    let registry = registry
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    !registry.running.contains_key(&root)
                        && root_probe_capacity_remaining(registry.running.len()) > 0
                };
                if !can_start {
                    continue;
                }
                match spawn_library_root_probe(&root) {
                    Ok((mut child, job)) => {
                        let mut registry = registry
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        // Check while holding the publication lock. Otherwise
                        // this thread can be preempted after an earlier clock
                        // sample and insert a positive-capable child after the
                        // refresher has already performed its final fence.
                        let late = tokio::time::Instant::now() >= deadline;
                        if late {
                            let _ = child.start_kill();
                        }
                        registry.running.insert(
                            root,
                            RootProbe {
                                child,
                                kill_sent: late,
                                _job: Some(job),
                            },
                        );
                    }
                    Err(error) => {
                        tracing::debug!(%error, path = %root.display(), "could not start media root probe");
                        registry
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .completed
                            .push((
                                root,
                                RootReadability {
                                    readable: false,
                                    observed_at: tokio::time::Instant::now(),
                                },
                            ));
                    }
                }
            }
            drop(permit);
        });
        // Dropping the join wait at the common deadline does not cancel a
        // possibly blocked OS spawn. Its owned permit remains held until it
        // returns, which preserves the hard single-flight guarantee.
        let _ = tokio::time::timeout_at(deadline, launcher).await;
    }

    fn reap_root_probes(&self) -> Vec<(PathBuf, RootReadability)> {
        self.reap_root_probes_with_deadline(None)
    }

    fn reap_root_probes_until(
        &self,
        roots: &BTreeSet<PathBuf>,
        deadline: tokio::time::Instant,
    ) -> Vec<(PathBuf, RootReadability)> {
        self.reap_root_probes_with_deadline(Some((roots, deadline)))
    }

    fn reap_root_probes_with_deadline(
        &self,
        deadline: Option<(&BTreeSet<PathBuf>, tokio::time::Instant)>,
    ) -> Vec<(PathBuf, RootReadability)> {
        let mut registry = self
            .root_probes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut outcomes = std::mem::take(&mut registry.completed);
        let completed = registry
            .running
            .iter_mut()
            .filter_map(|(root, probe)| {
                if deadline.is_some_and(|(roots, deadline)| {
                    roots.contains(root) && tokio::time::Instant::now() >= deadline
                }) && !probe.kill_sent
                {
                    let _ = probe.child.start_kill();
                    probe.kill_sent = true;
                }
                match probe.child.try_wait() {
                    Ok(Some(status)) => {
                        // The status read itself can cross the deadline or be
                        // preempted. Inspect the clock again before permitting
                        // a positive fact, rather than trusting the time at the
                        // beginning of a potentially 128-child sweep.
                        if deadline.is_some_and(|(roots, deadline)| {
                            roots.contains(root) && tokio::time::Instant::now() >= deadline
                        }) {
                            probe.kill_sent = true;
                        }
                        // Once the common deadline fired this observation is
                        // permanently failed, even if the process happened to
                        // finish successfully before the later reap. A delayed
                        // success must never acquire a fresh TTL.
                        Some((root.clone(), status.success() && !probe.kill_sent))
                    }
                    Ok(None) => None,
                    Err(error) => {
                        tracing::debug!(%error, path = %root.display(), "could not reap media root probe");
                        if !probe.kill_sent {
                            let _ = probe.child.start_kill();
                            probe.kill_sent = true;
                        }
                        None
                    }
                }
            })
            .collect::<Vec<_>>();
        for (root, _) in &completed {
            registry.running.remove(root);
        }
        let observed_at = tokio::time::Instant::now();
        outcomes.extend(completed.into_iter().map(|(root, readable)| {
            (
                root,
                RootReadability {
                    readable,
                    observed_at,
                },
            )
        }));
        outcomes
    }

    fn has_running_root_probe(&self, roots: &BTreeSet<PathBuf>) -> bool {
        self.root_probes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .running
            .iter()
            .any(|(root, probe)| roots.contains(root) && !probe.kill_sent)
    }

    fn signal_timed_out_root_probes(&self, roots: &BTreeSet<PathBuf>) {
        let mut registry = self
            .root_probes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (root, probe) in &mut registry.running {
            if roots.contains(root) && !probe.kill_sent {
                let _ = probe.child.start_kill();
                probe.kill_sent = true;
            }
        }
    }

    async fn root_likely_readable(&self, path: &Path) -> bool {
        let now = tokio::time::Instant::now();
        let path = command_safe_path(path);
        self.root_readability
            .read()
            .await
            .iter()
            .filter(|(root, _)| path.starts_with(root))
            .max_by_key(|(root, _)| root.components().count())
            .is_some_and(|(_, fact)| {
                fact.readable && now.duration_since(fact.observed_at) <= ROOT_READABILITY_TTL
            })
    }

    async fn poll_once(&self) -> Result<(), crate::cluster::ClusterError> {
        let peers = self
            .media_workers()
            .await?
            .into_iter()
            .filter(|peer| peer.reachable && peer.http_base.is_some())
            .take(MAX_PEERS)
            .collect::<Vec<_>>();
        if peers.is_empty() {
            self.expire().await;
            return Ok(());
        }
        let deadline = deadline_after(SNAPSHOT_DEADLINE);
        let transport = self.transport.clone();
        let outcomes = stream::iter(peers.into_iter().map(|peer| {
            let transport = transport.clone();
            async move {
                let node_id = peer.node_id.clone();
                let snapshot = fetch_snapshot(&transport, peer, deadline).await;
                (node_id, snapshot)
            }
        }))
        // Start every bounded peer immediately under the one shared deadline.
        // Eight blackholed peers must not prevent a healthy ninth from ever
        // getting a request.
        .buffer_unordered(snapshot_fanout_concurrency())
        .collect::<Vec<_>>()
        .await;
        let now = tokio::time::Instant::now();
        let mut snapshots = self.snapshots.write().await;
        snapshots.retain(|_, cached| now <= cached.expires_at);
        for (node_id, snapshot) in outcomes {
            if let Some(snapshot) = snapshot {
                snapshots.insert(node_id, snapshot);
            }
        }
        Ok(())
    }

    async fn expire(&self) {
        let now = tokio::time::Instant::now();
        self.snapshots
            .write()
            .await
            .retain(|_, cached| now <= cached.expires_at);
    }

    /// Observed capacity ranks candidates; the selected worker still reserves
    /// the actual delivery plan atomically before starting its encoder.
    pub(crate) async fn live_tv_worker(&self, state: &AppState) -> String {
        if !self.remote_placement_ready(state, None).await {
            return state.node_id.clone();
        }
        let voters = match self.directory.peers(Purpose::Voters).await {
            Ok(peers) => peers
                .all()
                .iter()
                .filter(|p| p.reachable)
                .map(|p| p.node_id.clone())
                .collect::<BTreeSet<_>>(),
            Err(_) => return state.node_id.clone(),
        };
        self.expire().await;
        let mut nodes = vec![local_snapshot(state).await];
        nodes.extend(
            self.snapshots
                .read()
                .await
                .values()
                .map(|e| e.snapshot.clone()),
        );
        select_live_tv_worker(nodes, &voters, &state.node_id)
    }

    pub(crate) async fn diagnostics(&self, state: &AppState) -> MediaDirectoryDiagnostics {
        self.expire().await;
        let mut nodes = vec![local_snapshot(state).await];
        nodes.extend(
            self.snapshots
                .read()
                .await
                .values()
                .map(|cached| cached.snapshot.clone()),
        );
        nodes.sort_by(|left, right| left.node_id.cmp(&right.node_id));
        let remote_placement_enabled = state
            .applied
            .setting(plurx_core::store::keys::CLUSTER_MEDIA_POOL_ENABLED)
            .await
            .ok()
            .flatten()
            .as_deref()
            == Some("1");
        let remote_placement_rollout_ready = self.remote_rollout_ready().await;
        let remote_placement_ready = remote_placement_enabled;
        let session_takeover_enabled = state
            .applied
            .setting(plurx_core::store::keys::CLUSTER_SESSION_TAKEOVER_ENABLED)
            .await
            .ok()
            .flatten()
            .as_deref()
            == Some("1");
        MediaDirectoryDiagnostics {
            protocol_version: PROTOCOL_VERSION,
            remote_placement_enabled,
            remote_placement_rollout_ready,
            remote_placement_ready,
            session_takeover_enabled,
            session_takeover_ready: session_takeover_enabled && remote_placement_ready,
            local_active_sessions: state.transcode.active_sessions().await,
            snapshot_interval_seconds: SNAPSHOT_INTERVAL.as_secs(),
            snapshot_expiry_seconds: SNAPSHOT_EXPIRY.as_secs(),
            nodes,
        }
    }

    /// The saved operator preference controls placement. Compatibility and
    /// capacity are evaluated for each candidate, independently of other peers.
    ///
    /// Quorum, not the applied view (E1b, contract §6.3): this read admits a
    /// forwarded start on the worker and chooses the ingress placement before
    /// either allocates, so it precedes a reservation in the same operation.
    ///
    /// A create answers it from its plan (D3b, contract §12-1): the binding
    /// covers [`plurx_core::store::keys::CLUSTER_MEDIA_POOL_ENABLED`] since
    /// D3t, so the value is the one the whole start was planned at; a changed
    /// switch reaches a start in flight at most one plan late. `None` (the
    /// Live TV worker choice) reads it by quorum, as before.
    pub(crate) async fn remote_placement_ready(
        &self,
        state: &AppState,
        plan: Option<&crate::http::hls::start_plan::StartPlan>,
    ) -> bool {
        if let Some(plan) = plan {
            return plan.setting(plurx_core::store::keys::CLUSTER_MEDIA_POOL_ENABLED) == Some("1");
        }
        state
            .store
            .get_setting(plurx_core::store::keys::CLUSTER_MEDIA_POOL_ENABLED)
            .await
            .ok()
            .flatten()
            .as_deref()
            == Some("1")
    }

    /// Advisory observation of uniform protocol publication. It never controls
    /// preference persistence, placement, or session takeover.
    ///
    /// The question is whether every committed VOTER is visible in the peer
    /// directory, which is not the same as whether the local node is one.
    /// `activity_peers` returns the other voters — it excludes this node and
    /// filters to voters — so the voters this node can see number
    /// `peers.len()` plus itself only when it is a voter. Comparing against
    /// `peers.len() + 1` unconditionally made the predicate `n != n + 1` on a
    /// learner, so it was structurally false there and no learner could ever
    /// accept a delegated session or place one.
    pub(crate) async fn remote_rollout_ready(&self) -> bool {
        let deadline = deadline_after(SNAPSHOT_DEADLINE);
        let directory = tokio::time::timeout_at(deadline, self.directory.voters()).await;
        let Ok(Ok(voters)) = directory else {
            return false;
        };
        if !voters.is_clustered() {
            return false;
        }
        self.expire().await;
        let snapshots = self.snapshots.read().await;
        rollout_ready(
            &voters,
            std::ops::Deref::deref(&snapshots),
            tokio::time::Instant::now(),
        )
    }

    async fn catalogue_observation<F>(
        &self,
        scope: Option<([u8; 32], tokio::time::Instant)>,
        binding: Option<&PlanningBinding>,
        observed_at: tokio::time::Instant,
        fetch: F,
    ) -> QualityCatalogResult
    where
        F: std::future::Future<Output = QualityCatalogResult>,
    {
        if let (Some((key, _)), Some(_)) = (scope, binding) {
            let cached = self
                .catalogues
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&key, observed_at);
            if let Some(result) = cached {
                return result;
            }
        }
        let result = fetch.await;
        if let (Some((key, snapshot_expiry)), Some(binding)) = (scope, binding) {
            self.catalogues
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    key,
                    snapshot_expiry.min(observed_at + SNAPSHOT_INTERVAL),
                    binding,
                    &result,
                    tokio::time::Instant::now(),
                );
        }
        result
    }

    /// Local and remote catalogs share one deadline. Missing/old/busy workers
    /// contribute no evidence; a successful worker stays explicitly attached
    /// to its exact recipe so placement cannot spend another worker's proof.
    pub(crate) async fn quality_candidates(
        &self,
        state: &AppState,
        request: QualityCatalogRequest,
    ) -> Vec<WorkerQualityCandidate> {
        self.quality_catalog(state, request).await.candidates
    }

    pub(crate) async fn quality_catalog(
        &self,
        state: &AppState,
        request: QualityCatalogRequest,
    ) -> QualityCatalogResult {
        let result = self.quality_catalog_answer(state, request).await;
        #[cfg(test)]
        crate::transcode::TranscodeManager::note_catalog_result(&result);
        note_create_catalog(&result);
        result
    }

    /// Speculative detail planning may use the local snapshot but may not
    /// probe the media or ask a peer to run its interactive catalogue.
    pub(crate) async fn stored_quality_catalog(
        &self,
        state: &AppState,
        request: &QualityCatalogRequest,
    ) -> QualityCatalogResult {
        let plan = create_plan_for(request.file_id);
        let result = local_quality_catalog(
            state,
            request,
            create_stage_deadline(QUALITY_CATALOG_DEADLINE),
            CatalogSource::Stored(plan.as_ref()),
        )
        .await;
        note_create_catalog(&result);
        result
    }

    async fn quality_catalog_answer(
        &self,
        state: &AppState,
        request: QualityCatalogRequest,
    ) -> QualityCatalogResult {
        let started = tokio::time::Instant::now();
        let deadline = CREATE_STARTUP_BUDGET
            .try_with(|budget| {
                let count = budget
                    .calls
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1;
                tracing::info!(
                    file_id = request.file_id,
                    catalog_call = count,
                    "create catalog accounting"
                );
                deadline_after(QUALITY_CATALOG_DEADLINE)
                    .min(budget.work_deadline() - Duration::from_millis(500))
            })
            .unwrap_or_else(|_| deadline_after(QUALITY_CATALOG_DEADLINE));
        if let Err(error) = request.validate() {
            tracing::warn!(
                file_id = request.file_id,
                video_entries = request.caps.video.len(),
                clause = error.clause,
                observed = error.observed,
                limit = error.limit,
                elapsed_ms = started.elapsed().as_millis(),
                "quality catalog request_invalid before discovery"
            );
            return QualityCatalogResult::unavailable(CatalogCause::RequestInvalid(error));
        }
        let expected_binding = CREATE_STARTUP_BUDGET
            .try_with(|budget| {
                budget
                    .binding
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            })
            .ok()
            .flatten();
        // The create's local catalog answers from the create's own plan
        // (D3d): its planning inputs were read once, behind the view's
        // floors, and the binding every peer is sent is that plan's. The
        // quorum read this arm used to make is the peers' now: each checks
        // the binding against its own view and Authority once, and answers
        // `StaleSource` when it differs (which re-plans the create).
        let plan = create_plan_for(request.file_id);
        let source = match plan.as_ref() {
            Some(plan) => CatalogSource::Plan(plan),
            None => CatalogSource::Quorum(expected_binding.as_ref()),
        };
        let local = local_quality_catalog(state, &request, deadline, source);
        let remote = async {
            #[cfg(test)]
            if let Some(answers) = self
                .injected_peer_answers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pop_front()
            {
                return answers;
            }
            let peers = match tokio::time::timeout_at(deadline, self.media_workers()).await {
                Ok(Ok(peers)) => peers,
                _ => return vec![QualityCatalogResult::unavailable(CatalogCause::Transport)],
            };
            let results = stream::iter(
                peers
                    .into_iter()
                    .filter(|peer| {
                        peer.reachable && peer.http_base.is_some() && peer.node_id != state.node_id
                    })
                    .take(MAX_PEERS)
                    .map(|peer| {
                        let request = request.clone();
                        let expected_binding = expected_binding.clone();
                        async move {
                            let Some(base) = peer.http_base.as_deref() else {
                                return QualityCatalogResult::unavailable(CatalogCause::Transport);
                            };
                            let observed_at = tokio::time::Instant::now();
                            if observed_at >= deadline {
                                return QualityCatalogResult::unavailable(
                                    CatalogCause::PeerDeadline,
                                );
                            }
                            let scope = {
                                let snapshots = self.snapshots.read().await;
                                expected_binding.as_ref().and_then(|binding| {
                                    snapshots.get(&peer.node_id).and_then(|snapshot| {
                                        catalogue_snapshot_scope(
                                            &request,
                                            binding,
                                            &peer,
                                            snapshot,
                                            observed_at,
                                        )
                                    })
                                })
                            };
                            let fetch = async {
                                // Clock independent duration: subtract both transit reserves before
                                // signing, and never restart the parent deadline on fallback.
                                let budget_ms = deadline
                                    .saturating_duration_since(tokio::time::Instant::now())
                                    .saturating_sub(Duration::from_millis(500))
                                    .as_millis()
                                    .min(1500)
                                    as u32;
                                if budget_ms == 0 {
                                    return QualityCatalogResult::unavailable(
                                        CatalogCause::PeerDeadline,
                                    );
                                }
                                let Ok(body) = serde_json::to_vec(&BudgetedCatalogRequest {
                                    budget_ms,
                                    request: request.clone(),
                                    expected_binding: expected_binding.clone(),
                                }) else {
                                    return QualityCatalogResult::unavailable(
                                        CatalogCause::PeerProtocol,
                                    );
                                };
                                if body.len() > MAX_REQUEST_BYTES {
                                    return QualityCatalogResult::unavailable(
                                        CatalogCause::PeerProtocol,
                                    );
                                }
                                let response = self
                                    .transport
                                    .request(
                                        &peer.node_id,
                                        base,
                                        reqwest::Method::POST,
                                        QUALITY_CANDIDATES_V2_PATH,
                                        body,
                                        deadline,
                                        MAX_OFFER_BYTES,
                                        PeerAuthMode::ExactRequest,
                                    )
                                    .await;
                                let mut response = match response {
                                    Ok(response) => response,
                                    Err(error) => {
                                        return QualityCatalogResult::unavailable(
                                            catalogue_transport_cause(error),
                                        )
                                    }
                                };
                                let legacy = response.status == reqwest::StatusCode::NOT_FOUND;
                                if legacy {
                                    let Ok(body) = serde_json::to_vec(&request) else {
                                        return QualityCatalogResult::unavailable(
                                            CatalogCause::PeerProtocol,
                                        );
                                    };
                                    if body.len() > MAX_REQUEST_BYTES {
                                        return QualityCatalogResult::unavailable(
                                            CatalogCause::PeerProtocol,
                                        );
                                    }
                                    response = match self
                                        .transport
                                        .request(
                                            &peer.node_id,
                                            base,
                                            reqwest::Method::POST,
                                            QUALITY_CANDIDATES_PATH,
                                            body,
                                            deadline,
                                            MAX_OFFER_BYTES,
                                            PeerAuthMode::ExactRequest,
                                        )
                                        .await
                                    {
                                        Ok(response) => response,
                                        Err(error) => {
                                            return QualityCatalogResult::unavailable(
                                                catalogue_transport_cause(error),
                                            )
                                        }
                                    };
                                }
                                if !response.status.is_success() {
                                    let cause = match response.status.as_u16() {
                                        429 => CatalogCause::PeerBusy,
                                        504 => CatalogCause::PeerDeadline,
                                        400 => CatalogCause::PeerProtocol,
                                        _ => {
                                            if serde_json::from_slice::<serde_json::Value>(
                                                &response.body,
                                            )
                                            .ok()
                                            .is_some_and(|value| {
                                                value.get("code").and_then(|code| code.as_str())
                                                    == Some("serving_fenced")
                                            }) {
                                                CatalogCause::AuthorityRefused
                                            } else {
                                                CatalogCause::Transport
                                            }
                                        }
                                    };
                                    return QualityCatalogResult::unavailable(cause);
                                }
                                let outcome = if legacy {
                                    serde_json::from_slice::<Vec<WorkerQualityCandidate>>(
                                        &response.body,
                                    )
                                    .map(|candidates| {
                                        QualityCatalogResult {
                                            candidates,
                                            complete: false,
                                            causes: vec![CatalogCause::PeerProtocol],
                                            authority_refused: false,
                                            local_measurements: None,
                                        }
                                    })
                                } else {
                                    serde_json::from_slice::<QualityCatalogResult>(&response.body)
                                };
                                let Ok(outcome) = outcome else {
                                    return QualityCatalogResult::unavailable(
                                        CatalogCause::PeerProtocol,
                                    );
                                };
                                if outcome.candidates.len() > 32
                                    || outcome.causes.len() > 16
                                    || outcome.candidates.iter().any(|entry| {
                                        entry.node_id != peer.node_id
                                            || !entry.candidate.identity_matches()
                                            || !(1..=16_384).contains(&entry.candidate.width)
                                            || !(1..=16_384).contains(&entry.candidate.height)
                                            || entry.binding.as_ref().is_some_and(|binding| {
                                                binding.generation < 0
                                                    || binding.source_digest.len() != 64
                                            })
                                    })
                                {
                                    return QualityCatalogResult::unavailable(
                                        CatalogCause::PeerProtocol,
                                    );
                                }
                                outcome
                            };
                            self.catalogue_observation(
                                scope,
                                expected_binding.as_ref(),
                                observed_at,
                                fetch,
                            )
                            .await
                        }
                    }),
            )
            .buffer_unordered(8)
            .collect::<Vec<_>>()
            .await;
            results
        };
        let (mut result, remote) = tokio::join!(local, remote);
        for mut outcome in remote {
            result.complete &= outcome.complete;
            result.authority_refused |= outcome.authority_refused;
            // A peer's description cannot restore this process's one-shot
            // executable or exact parent credit. Ingress decides support.
            for entry in &mut outcome.candidates {
                if entry.candidate.processed_dv {
                    entry.dispatch_supported = false;
                    entry.candidate.sustainable = false;
                    entry.candidate.complete_cache = false;
                }
            }
            result.candidates.extend(outcome.candidates);
            for cause in outcome.causes {
                if result.causes.len() < 16 && !result.causes.contains(&cause) {
                    result.causes.push(cause);
                }
            }
        }
        tracing::info!(file_id = request.file_id, video_entries = request.caps.video.len(),
            candidate_count = result.candidates.len(), complete = result.complete, causes = ?result.causes,
            elapsed_ms = started.elapsed().as_millis(), "quality catalog discovery finished");
        result
    }

    pub(crate) async fn offers(
        &self,
        state: &AppState,
        request: MediaOfferRequest,
    ) -> PlacementDiagnostics {
        let deadline = deadline_after(OFFER_DEADLINE);
        if !request.is_valid() {
            return PlacementDiagnostics {
                request_fingerprint: request.request_fingerprint,
                budget_ms: u64::try_from(OFFER_DEADLINE.as_millis()).unwrap_or(u64::MAX),
                selected_node_id: None,
                offers: Vec::new(),
            };
        }
        self.expire().await;
        let snapshots = self
            .snapshots
            .read()
            .await
            .values()
            .map(|cached| (cached.snapshot.node_id.clone(), cached.snapshot.clone()))
            .collect::<HashMap<_, _>>();
        let (mut offers, local_snapshot) = match tokio::time::timeout_at(deadline, async {
            tokio::join!(local_offer(state, &request), local_snapshot(state))
        })
        .await
        {
            Ok((offer, snapshot)) => (vec![offer], Some(snapshot)),
            Err(_) => (Vec::new(), None),
        };
        let peers = tokio::time::timeout_at(deadline, self.media_workers())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
            .into_iter()
            .filter(|peer| {
                peer.reachable
                    && peer.http_base.is_some()
                    && snapshots
                        .get(&peer.node_id)
                        .is_some_and(|snapshot| snapshot_can_answer(snapshot, &request))
            })
            .take(MAX_PEERS)
            .collect::<Vec<_>>();
        if !peers.is_empty() && tokio::time::Instant::now() < deadline {
            let body = serde_json::to_vec(&request).unwrap_or_default();
            let transport = self.transport.clone();
            let remote = stream::iter(peers.into_iter().map(|peer| {
                let transport = transport.clone();
                let body = body.clone();
                let fingerprint = request.request_fingerprint.clone();
                let scratch_bytes_required = request.scratch_bytes_required;
                async move {
                    fetch_offer(
                        &transport,
                        peer,
                        body,
                        &fingerprint,
                        scratch_bytes_required,
                        deadline,
                    )
                    .await
                }
            }))
            .buffer_unordered(MAX_PEERS)
            .filter_map(|offer| async move { offer })
            .collect::<Vec<_>>();
            let remote = tokio::time::timeout_at(deadline, remote)
                .await
                .unwrap_or_default();
            offers.extend(remote);
        }
        let mut ranking_snapshots = snapshots;
        if let Some(local_snapshot) = local_snapshot {
            ranking_snapshots.insert(state.node_id.clone(), local_snapshot);
        }
        rank_offers(
            &mut offers,
            &ranking_snapshots,
            &request.placement_key(),
            &state.node_id,
        );
        let selected_node_id = offers
            .first()
            .filter(|offer| offer.eligible)
            .map(|offer| offer.node_id.clone());
        PlacementDiagnostics {
            request_fingerprint: request.request_fingerprint,
            budget_ms: u64::try_from(OFFER_DEADLINE.as_millis()).unwrap_or(u64::MAX),
            selected_node_id,
            offers,
        }
    }
}

fn select_live_tv_worker(
    nodes: Vec<MediaNodeSnapshot>,
    voters: &BTreeSet<String>,
    local_node_id: &str,
) -> String {
    nodes
        .into_iter()
        .filter(|n| {
            (n.node_id == local_node_id || voters.contains(&n.node_id))
                && n.live_tv_resource_processing
        })
        .max_by_key(|n| {
            (
                n.hardware_slots_max.saturating_sub(n.hardware_slots_used),
                n.software_threads_max
                    .saturating_sub(n.software_threads_used),
                n.scratch_pressure.preference(),
                n.egress_pressure.preference(),
                n.node_id == local_node_id,
            )
        })
        .map_or_else(|| local_node_id.to_owned(), |n| n.node_id)
}

/// The advisory rollout answer for one voter snapshot: clustered, more than
/// one voter, and every voter visible on the current protocol.
fn rollout_ready(
    voters: &crate::cluster::Voters,
    snapshots: &BTreeMap<String, CachedSnapshot>,
    now: tokio::time::Instant,
) -> bool {
    voters.is_clustered()
        && voters.voter_count() > 1
        && remote_directory_ready(voters, snapshots, now)
}

fn remote_directory_ready(
    voters: &crate::cluster::Voters,
    snapshots: &BTreeMap<String, CachedSnapshot>,
    now: tokio::time::Instant,
) -> bool {
    voters.complete().unwrap_or(false)
        && voters.peers().all().iter().all(|peer| {
            peer.reachable
                && peer.http_base.is_some()
                && snapshots.get(&peer.node_id).is_some_and(|cached| {
                    cached.snapshot.protocol_version == PROTOCOL_VERSION && now <= cached.expires_at
                })
        })
}

async fn fetch_snapshot(
    transport: &PeerTransport,
    peer: ActivityPeer,
    deadline: tokio::time::Instant,
) -> Option<CachedSnapshot> {
    let base = peer.http_base.as_deref()?;
    let response = transport
        .request(
            &peer.node_id,
            base,
            reqwest::Method::GET,
            SNAPSHOT_PATH,
            Vec::new(),
            deadline,
            MAX_SNAPSHOT_BYTES,
            PeerAuthMode::ExactRequest,
        )
        .await
        .ok()?;
    let snapshot = response
        .status
        .is_success()
        .then(|| serde_json::from_slice(&response.body).ok())
        .flatten()?;
    accepted_snapshot(snapshot, &peer.node_id)
}

fn command_safe_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    }
}

fn bounded_command_safe_roots(roots: impl IntoIterator<Item = PathBuf>) -> BTreeSet<PathBuf> {
    roots
        .into_iter()
        // Preserve the scanner's supported cwd-relative semantics while
        // turning expression-like values such as `-delete` into absolute
        // command data rather than `find` grammar.
        .map(|root| command_safe_path(&root))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .take(MAX_LIBRARY_ROOTS)
        .collect()
}

/// Spawn one tracked root probe. `-H` follows a command-line symlink root, so
/// success means the target directory was actually enumerated rather than
/// merely observing the symlink object. Callers retain the child until
/// `try_wait` confirms exit: SIGKILL cannot immediately release a process in
/// uninterruptible filesystem I/O, and dropping/resubmitting it would turn a
/// hard mount into unbounded PID growth.
fn spawn_library_root_probe(
    root: &Path,
) -> std::io::Result<(tokio::process::Child, crate::process_control::ChildJob)> {
    debug_assert!(root.is_absolute());
    // Appending `.` forces directory traversal. A dangling symlink or a link
    // to a regular file fails instead of being mistaken for an empty readable
    // directory by `find -H`.
    let directory = root.join(".");
    let mut command = tokio::process::Command::new("/usr/bin/find");
    command
        .arg("-H")
        .arg(directory)
        .args(["-mindepth", "1", "-maxdepth", "1", "-print", "-quit"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let manifest = plurx_core::process::source_lifetime::prepare_stdio(
        &mut command,
        plurx_core::process::source_lifetime::StdioFacts::NULL,
    )?;
    let work = crate::process_control::ChildWork::background("library root reachability probe");
    plurx_core::process::source_lifetime::metadata_only_spawn(|| {
        plurx_core::process::source_lifetime::with_descriptors(manifest, || {
            crate::process_control::spawn_job_owned(&mut command, work)
        })
    })
}

async fn fetch_offer(
    transport: &PeerTransport,
    peer: ActivityPeer,
    body: Vec<u8>,
    fingerprint: &str,
    scratch_bytes_required: u64,
    deadline: tokio::time::Instant,
) -> Option<MediaOffer> {
    let base = peer.http_base.as_deref()?;
    let response = transport
        .request(
            &peer.node_id,
            base,
            reqwest::Method::POST,
            OFFERS_PATH,
            body,
            deadline,
            MAX_OFFER_BYTES,
            PeerAuthMode::ExactRequest,
        )
        .await
        .ok()?;
    if !response.status.is_success() {
        return None;
    }
    let offer = serde_json::from_slice::<MediaOffer>(&response.body).ok()?;
    offer_is_bounded(&offer, &peer.node_id, fingerprint, scratch_bytes_required).then_some(offer)
}

pub(crate) async fn local_snapshot(state: &AppState) -> MediaNodeSnapshot {
    let runtime = state.transcode.media_node_runtime().await;
    let scratch_pressure =
        capacity_pressure(runtime.scratch_bytes_free, runtime.scratch_target_bytes);
    let workload_pressure = count_pressure(runtime.active_sessions, runtime.session_pressure_limit);
    MediaNodeSnapshot {
        retained_output_receipts: true,
        remote_processed_upgrades: true,
        prepared_output_capture: true,
        node_id: state.node_id.clone(),
        observed_at_unix_ms: unix_ms(),
        build: crate::version::BUILD.to_owned(),
        protocol_version: PROTOCOL_VERSION,
        encoders: runtime
            .encoder_families
            .into_iter()
            .map(|family| EncoderOfferCapability {
                family,
                max_target_height: runtime.max_target_height,
                decoders: runtime.decoders.clone(),
            })
            .collect(),
        tone_map: runtime
            .tone_map_pipelines
            .into_iter()
            .map(|pipeline| ToneMapOfferCapability { pipeline })
            .collect(),
        hardware_slots_used: bounded_u32(runtime.hardware_slots_used),
        hardware_slots_max: bounded_u32(runtime.hardware_slots_max),
        software_threads_used: bounded_u32(runtime.software_threads_used),
        software_threads_max: bounded_u32(runtime.software_threads_max),
        scratch_bytes_free: runtime.scratch_bytes_free,
        scratch_pressure,
        source_io_pressure: workload_pressure,
        egress_pressure: workload_pressure,
        live_waiting: runtime.live_waiting,
        background_active: runtime.background_active,
        io: media_io_observation(),
        // Older owners must not dispatch their removed relay endpoint here.
        live_tv_processing: false,
        live_tv_resource_processing: state.cluster.ready()
            && state.cluster.role().admission != Admission::Maintenance,
    }
}

impl QualityCatalogResult {
    pub(crate) fn unavailable(cause: CatalogCause) -> Self {
        Self {
            candidates: Vec::new(),
            authority_refused: cause == CatalogCause::AuthorityRefused,
            complete: false,
            causes: vec![cause],
            local_measurements: None,
        }
    }
}

/// Where a node's catalog gets the planning snapshot it describes.
#[derive(Clone, Copy)]
pub(crate) enum CatalogSource<'a> {
    /// A quorum read of the snapshot, compared with `expected` when one is
    /// given: the prepared successor's lookup, the legacy v1 route, a peer
    /// sent no binding.
    Quorum(Option<&'a PlanningBinding>),
    /// The create's own plan (D3d): no read.
    Plan(&'a crate::http::hls::start_plan::StartPlan),
    /// The local plan or a local catalogue snapshot, using stored facts only.
    Stored(Option<&'a crate::http::hls::start_plan::StartPlan>),
    /// A peer's request at the ingress's binding (D3d): this node's view,
    /// then Authority once, `StaleSource` when Authority differs.
    PeerView(&'a PlanningBinding),
}

pub(crate) async fn local_quality_catalog(
    state: &AppState,
    request: &QualityCatalogRequest,
    deadline: tokio::time::Instant,
    source: CatalogSource<'_>,
) -> QualityCatalogResult {
    if deadline <= tokio::time::Instant::now() {
        return QualityCatalogResult::unavailable(CatalogCause::LocalDeadline);
    }
    if let Err(error) = request.validate() {
        return QualityCatalogResult::unavailable(CatalogCause::RequestInvalid(error));
    }
    if state.cluster.role().admission == Admission::Maintenance {
        return QualityCatalogResult::unavailable(CatalogCause::Maintenance);
    }
    let progress = std::sync::Mutex::new(Vec::new());
    let complete_descriptions = std::sync::Mutex::new(Vec::new());
    let binding = std::sync::Mutex::new(None);
    let work = async {
        if !state.cluster.admitting_new_media().await {
            return Err(CatalogCause::AuthorityRefused);
        }
        let quorum_snapshot;
        let peer_plan;
        let (snapshot, plan_binding): (&plurx_core::store::PlaybackPlanningSnapshot, _) =
            match source {
                CatalogSource::Plan(plan) | CatalogSource::Stored(Some(plan)) => {
                    (&*plan.snapshot, Some(plan.binding.clone()))
                }
                CatalogSource::PeerView(expected) => {
                    peer_plan = crate::http::hls::start_plan::peer_catalog_plan(
                        &state.applied,
                        request.file_id,
                        expected,
                    )
                    .await?;
                    (&*peer_plan.snapshot, Some(peer_plan.binding.clone()))
                }
                CatalogSource::Quorum(_) | CatalogSource::Stored(None) => {
                    quorum_snapshot = state
                        .store
                        .playback_planning_snapshot(
                            request.file_id,
                            &crate::transcode::QUALITY_PLANNING_KEYS,
                        )
                        .await
                        .map_err(|_| CatalogCause::SnapshotUnavailable)?
                        .ok_or(CatalogCause::StaleSource)?;
                    (&quorum_snapshot, None)
                }
            };
        if snapshot.file.size != request.source_size || snapshot.file.mtime != request.source_mtime
        {
            return Err(CatalogCause::StaleSource);
        }
        let this_binding = plan_binding.unwrap_or_else(|| PlanningBinding::from_snapshot(snapshot));
        if let CatalogSource::Quorum(Some(expected)) = source {
            if *expected != this_binding {
                return Err(CatalogCause::StaleSource);
            }
        }
        *binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(this_binding);
        // These known descriptions have their own completed construction.
        // An unrelated ordinary planner timeout cannot erase an explicit ID
        // before its subsequent admitted qualification can start.
        let described = state
            .transcode
            .processed_quality_descriptions(snapshot, request);
        *complete_descriptions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            described.iter().map(|row| row.id).collect::<Vec<_>>();
        progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(described);
        state.transcode.before_quality_catalog_ordinary().await;
        let receipt_caps = matches!(source, CatalogSource::Plan(_))
            .then(|| {
                crate::playback_control::DecoderCapsSnapshot::from_device_caps(&request.caps, 1)
                    .ok()
            })
            .flatten()
            .map(|caps| caps.device_caps());
        let resolved = state
            .transcode
            .quality_catalog_from_snapshot_with_probe_policy(
                snapshot,
                &request.caps,
                request.audio_index,
                request.audio_offset_ms,
                request.subtitle_burn,
                request.presentation,
                request.copy_contract,
                request.audio_delivery.as_ref(),
                request.audio_claim.as_ref(),
                Some(&progress),
                None,
                !matches!(source, CatalogSource::Stored(_)),
                receipt_caps.as_ref(),
            )
            .await;
        Ok(resolved)
    };
    // A deadline can leave usable catalog rows in progress. Receipts require
    // a completed local observation, so partial rows carry no measurements.
    let (outputs, causes) = match tokio::time::timeout_at(deadline, work).await {
        Ok(Ok(resolved)) => (Some(resolved), Vec::new()),
        Ok(Err(cause)) => (None, vec![cause]),
        Err(_) => (None, vec![CatalogCause::LocalDeadline]),
    };
    let complete = outputs.is_some();
    let binding = binding
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let complete_descriptions = complete_descriptions
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let candidates = progress
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .into_iter()
        .take(32)
        .map(|candidate| {
            let partial = !complete && !complete_descriptions.contains(&candidate.id);
            WorkerQualityCandidate {
                node_id: state.node_id.clone(),
                candidate,
                binding: binding.clone(),
                partial,
                dispatch_supported: true,
            }
        })
        .collect();
    QualityCatalogResult {
        candidates,
        authority_refused: causes.contains(&CatalogCause::AuthorityRefused),
        complete,
        causes,
        local_measurements: binding.zip(outputs).map(|(binding, resolved)| {
            LocalCatalogMeasurements {
                binding,
                outputs: resolved.measured_candidate_outputs,
                create_receipts: resolved.create_receipts,
            }
        }),
    }
}

/// Reuse the ordinary eligible-source catalog rather than deriving ownership
/// from a retained artifact. Missing current authority is a conservative cache
/// miss; the reserved preparation may still produce normally.
pub(crate) async fn prepared_vod_owner(
    state: &AppState,
    remote: &crate::media_sessions::RemoteStartRequest,
    deadline: tokio::time::Instant,
) -> Option<WorkerQualityCandidate> {
    let (Some(id), Some(catalog)) = (remote.candidate_id, remote.candidate_catalog.as_ref()) else {
        return None;
    };
    let request = &remote.request;
    let mut query = QualityCatalogRequest {
        file_id: request.file_id,
        source_size: remote.source_size,
        source_mtime: remote.source_mtime,
        caps: catalog.caps.clone(),
        audio_index: request.audio_index,
        audio_offset_ms: request.audio_offset_ms,
        audio_claim: request.audio_claim.clone(),
        audio_delivery: request.audio_delivery.clone(),
        subtitle_burn: request.subtitle_burn,
        presentation: request.presentation,
        copy_contract: match request.kind {
            crate::transcode::SessionKind::Copy {
                aac,
                preserve_dolby_vision,
                convert_dolby_vision,
                ..
            } => Some((aac, preserve_dolby_vision, convert_dolby_vision)),
            crate::transcode::SessionKind::Transcode { .. } => None,
        },
    };
    if let Some(decoder) = remote.decoder_caps.as_ref() {
        query.caps.video = decoder.device_caps().video;
    }
    // `deadline` is the whole prime's (up to 45 s): it must also cover the
    // attachment this lookup only advises. The lookup itself is the same
    // eligible-source catalog an ordinary create bounds as one 2 s stage, so
    // it gets that stage's bound; a miss is the conservative cache miss above
    // and leaves the rest of the prime budget to the attachment.
    let deadline = deadline.min(create_stage_deadline(QUALITY_CATALOG_DEADLINE));
    let result = local_quality_catalog(
        state,
        &query,
        deadline,
        CatalogSource::Quorum(Some(&catalog.binding)),
    )
    .await;
    if result.causes.contains(&CatalogCause::LocalDeadline) {
        // The successor then encodes instead of reusing a complete cache.
        tracing::debug!(
            candidate = ?id,
            "prepared-owner catalog ran out of time (create stage or prime budget); the successor encodes"
        );
    }
    if result.complete && !result.authority_refused {
        return result.candidates.into_iter().find(|entry| {
            entry.node_id == state.node_id
                && entry.candidate.id == id
                && entry.dispatch_supported
                && !entry.partial
                && entry.candidate.decoder_compatible
        });
    }
    None
}

pub(crate) async fn local_offer(state: &AppState, request: &MediaOfferRequest) -> MediaOffer {
    let base = || MediaOffer {
        node_id: state.node_id.clone(),
        request_fingerprint: request.request_fingerprint.clone(),
        eligible: false,
        refusal_code: None,
        cache_hit: false,
        source_likely_readable: false,
        scratch_bytes_required: request.scratch_bytes_required,
        scratch_bytes_free: 0,
        source_io_pressure: PressureBand::Idle,
        egress_pressure: PressureBand::Idle,
        method: MediaDeliveryMethod::Transcode,
        encoder: String::new(),
        pipeline: String::new(),
        free_hardware_slots: 0,
        free_software_threads: 0,
        recent_speed: None,
    };
    if !request.is_valid() {
        return MediaOffer {
            refusal_code: Some("invalid_request".to_owned()),
            ..base()
        };
    }
    if state.cluster.role().admission == Admission::Maintenance {
        return MediaOffer {
            refusal_code: Some("node_maintenance".to_owned()),
            ..base()
        };
    }
    if !state.cluster.admitting_new_media().await {
        return MediaOffer {
            refusal_code: Some("serving_fenced".to_owned()),
            ..base()
        };
    }
    let file = match state.store.get_file(request.file_id).await {
        Ok(Some(file)) => file,
        _ => {
            return MediaOffer {
                refusal_code: Some("file_missing".to_owned()),
                ..base()
            }
        }
    };
    if file.size != request.source_size || file.mtime != request.source_mtime {
        return MediaOffer {
            refusal_code: Some("stale_source".to_owned()),
            ..base()
        };
    }
    if scratch_estimate(&file, request.target_height) != request.scratch_bytes_required {
        return MediaOffer {
            refusal_code: Some("scratch_contract_changed".to_owned()),
            ..base()
        };
    }
    if file
        .duration_ms
        .is_some_and(|duration| request.start_millis > duration.max(0))
    {
        return MediaOffer {
            refusal_code: Some("start_out_of_range".to_owned()),
            ..base()
        };
    }
    if decoder_contract(&file) != Some(request.decoder.as_str()) {
        return MediaOffer {
            refusal_code: Some("decoder_contract_changed".to_owned()),
            ..base()
        };
    }
    if !requested_tracks_exist(&file, request.audio_index, request.subtitle_index) {
        return MediaOffer {
            refusal_code: Some("track_missing".to_owned()),
            ..base()
        };
    }
    let source_likely_readable = state.availability.recently_present(file.id)
        || state.media_pool.root_likely_readable(&file.path).await;
    match state
        .transcode
        .media_offer_probe(
            &file,
            request.target_height,
            request.start_millis as f64 / 1_000.0,
            request.audio_index,
            request.subtitle_index,
            request.hdr10,
        )
        .await
    {
        Ok(probe) => {
            let source_io_pressure =
                count_pressure(probe.active_sessions, probe.session_pressure_limit);
            let egress_pressure = source_io_pressure;
            let scratch_ok = probe.scratch_bytes_free >= request.scratch_bytes_required;
            // A split copy reuses its shared video, which the live-transcode
            // plan for one soundtrack cannot describe.
            let cache_hit = if request.split_copy() {
                state.transcode.vod_holds_split_video(&file).await
            } else {
                probe.cache_hit
            };
            let capability_ok = probe.decoder_supported
                && probe.target_supported
                && (request.output_contract == OFFER_MUXED || request.split_copy());
            let pressure_ok = !matches!(egress_pressure, PressureBand::Unavailable);
            // A held muxed output needs neither source nor scratch. A held
            // split video still needs both: its soundtracks are encoded here.
            let reuse_suffices = cache_hit && !request.split_copy();
            let eligible = capability_ok
                && pressure_ok
                && (reuse_suffices || (source_likely_readable && scratch_ok));
            let refusal_code = (!eligible).then(|| {
                if !capability_ok {
                    "incapable"
                } else if !pressure_ok {
                    "egress_saturated"
                } else if !source_likely_readable && !reuse_suffices {
                    "source_unverified"
                } else if !scratch_ok && !reuse_suffices {
                    "scratch_full"
                } else {
                    "temporarily_busy"
                }
                .to_owned()
            });
            MediaOffer {
                eligible,
                refusal_code,
                cache_hit,
                source_likely_readable,
                scratch_bytes_free: probe.scratch_bytes_free,
                source_io_pressure,
                egress_pressure,
                encoder: probe.encoder,
                pipeline: probe.pipeline,
                free_hardware_slots: bounded_u32(probe.free_hardware_slots),
                free_software_threads: bounded_u32(probe.free_software_threads),
                recent_speed: probe
                    .recent_speed
                    .filter(|speed| speed.is_finite() && *speed > 0.0),
                ..base()
            }
        }
        Err(code) => MediaOffer {
            refusal_code: Some(code.to_owned()),
            source_likely_readable,
            ..base()
        },
    }
}

fn has_reachable_media_peer(peers: &[ActivityPeer]) -> bool {
    peers
        .iter()
        .any(|peer| peer.reachable && peer.http_base.is_some())
}

const fn snapshot_fanout_concurrency() -> usize {
    MAX_PEERS
}

fn requested_tracks_exist(
    file: &MediaFile,
    audio_index: Option<i64>,
    subtitle_index: Option<i64>,
) -> bool {
    audio_index.is_none_or(|index| file.audio_streams.iter().any(|track| track.index == index))
        && subtitle_index.is_none_or(|index| {
            file.subtitle_streams
                .iter()
                .any(|track| track.index == index)
        })
}

/// The request-independent half of [`snapshot_can_answer`]: why this
/// advertisement could answer no offer at all, or `None` when it is an
/// eligible owner. The cluster panel shows it per node; placement itself
/// still evaluates each request.
pub(crate) fn placement_refusal(snapshot: &MediaNodeSnapshot) -> Option<&'static str> {
    if snapshot.protocol_version != PROTOCOL_VERSION {
        Some("protocol_mismatch")
    } else if snapshot.egress_pressure == PressureBand::Unavailable {
        Some("egress_unavailable")
    } else if snapshot.encoders.is_empty() {
        Some("no_encoder")
    } else {
        None
    }
}

fn snapshot_can_answer(snapshot: &MediaNodeSnapshot, request: &MediaOfferRequest) -> bool {
    placement_refusal(snapshot).is_none()
        && snapshot.encoders.iter().any(|capability| {
            capability.max_target_height >= request.target_height
                && capability
                    .decoders
                    .iter()
                    .any(|decoder| decoder == &request.decoder)
        })
        && (!request.hdr10 || !snapshot.tone_map.is_empty())
}

fn snapshot_is_bounded(snapshot: &MediaNodeSnapshot, expected_node_id: &str) -> bool {
    snapshot.node_id == expected_node_id
        && !snapshot.node_id.is_empty()
        && snapshot.node_id.len() <= 256
        && snapshot.build.len() <= 256
        && snapshot.protocol_version == PROTOCOL_VERSION
        && snapshot_remaining_ttl(snapshot.observed_at_unix_ms).is_some()
        && snapshot.encoders.len() <= MAX_CAPABILITIES
        && snapshot.tone_map.len() <= MAX_CAPABILITIES
        && snapshot.encoders.iter().all(|capability| {
            !capability.family.is_empty()
                && capability.family.len() <= MAX_CAPABILITY_BYTES
                && capability.max_target_height > 0
                && capability.decoders.len() <= MAX_CAPABILITIES
                && capability
                    .decoders
                    .iter()
                    .all(|decoder| !decoder.is_empty() && decoder.len() <= MAX_CAPABILITY_BYTES)
        })
        && snapshot.tone_map.iter().all(|capability| {
            !capability.pipeline.is_empty() && capability.pipeline.len() <= MAX_CAPABILITY_BYTES
        })
}

fn accepted_snapshot(
    snapshot: MediaNodeSnapshot,
    expected_node_id: &str,
) -> Option<CachedSnapshot> {
    if !snapshot_is_bounded(&snapshot, expected_node_id) {
        return None;
    }
    let remaining = snapshot_remaining_ttl(snapshot.observed_at_unix_ms)?;
    Some(CachedSnapshot {
        snapshot,
        expires_at: tokio::time::Instant::now() + remaining,
    })
}

fn snapshot_remaining_ttl(observed_at_unix_ms: i64) -> Option<Duration> {
    let budget_ms = u64::try_from(SNAPSHOT_EXPIRY.as_millis()).unwrap_or(u64::MAX);
    let age_ms = unix_ms().abs_diff(observed_at_unix_ms);
    budget_ms.checked_sub(age_ms).map(Duration::from_millis)
}

fn offer_is_bounded(
    offer: &MediaOffer,
    expected_node_id: &str,
    fingerprint: &str,
    scratch_bytes_required: u64,
) -> bool {
    offer.node_id == expected_node_id
        && offer.node_id.len() <= 256
        && offer.request_fingerprint == fingerprint
        && offer.request_fingerprint.len() == 64
        && offer.scratch_bytes_required == scratch_bytes_required
        && offer.eligible == offer.refusal_code.is_none()
        && offer
            .refusal_code
            .as_ref()
            .is_none_or(|value| value.len() <= 64)
        && offer.encoder.len() <= MAX_CAPABILITY_BYTES
        && offer.pipeline.len() <= MAX_CAPABILITY_BYTES
        && offer
            .recent_speed
            .is_none_or(|speed| speed.is_finite() && speed > 0.0)
}

fn rank_offers(
    offers: &mut [MediaOffer],
    snapshots: &HashMap<String, MediaNodeSnapshot>,
    fingerprint: &str,
    local_node_id: &str,
) {
    offers.sort_by(|left, right| {
        compare_offer(right, left, snapshots, fingerprint, local_node_id)
            .then_with(|| left.node_id.cmp(&right.node_id))
    });
}

fn compare_offer(
    left: &MediaOffer,
    right: &MediaOffer,
    snapshots: &HashMap<String, MediaNodeSnapshot>,
    fingerprint: &str,
    local_node_id: &str,
) -> Ordering {
    let left_snapshot = snapshots.get(&left.node_id);
    let right_snapshot = snapshots.get(&right.node_id);
    let left_can_start = can_start_now(left, left_snapshot);
    let right_can_start = can_start_now(right, right_snapshot);
    left.eligible
        .cmp(&right.eligible)
        .then_with(|| left.cache_hit.cmp(&right.cache_hit))
        .then_with(|| left_can_start.cmp(&right_can_start))
        .then_with(|| pressure_score(left).cmp(&pressure_score(right)))
        .then_with(|| {
            match (
                left_snapshot.and_then(|node| node.io.storage_read_micros),
                right_snapshot.and_then(|node| node.io.storage_read_micros),
            ) {
                (Some(left), Some(right)) => right.cmp(&left),
                (Some(_), None) => Ordering::Greater,
                (None, Some(_)) => Ordering::Less,
                (None, None) => Ordering::Equal,
            }
        })
        .then_with(|| compare_speed(left.recent_speed, right.recent_speed))
        .then_with(|| compare_spare(left, right, left_snapshot, right_snapshot))
        .then_with(|| {
            rendezvous(fingerprint, &left.node_id).cmp(&rendezvous(fingerprint, &right.node_id))
        })
        .then_with(|| (left.node_id == local_node_id).cmp(&(right.node_id == local_node_id)))
}

fn can_start_now(offer: &MediaOffer, snapshot: Option<&MediaNodeSnapshot>) -> bool {
    offer.cache_hit
        || (offer.free_hardware_slots > 0 || offer.free_software_threads > 0)
            && snapshot.is_none_or(|snapshot| !snapshot.background_active)
}

fn pressure_score(offer: &MediaOffer) -> (u8, u8, u8) {
    (
        capacity_pressure(offer.scratch_bytes_free, offer.scratch_bytes_required).preference(),
        offer.source_io_pressure.preference(),
        offer.egress_pressure.preference(),
    )
}

fn compare_speed(left: Option<f64>, right: Option<f64>) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => left.partial_cmp(&right).unwrap_or(Ordering::Equal),
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => Ordering::Equal,
    }
}

fn compare_spare(
    left: &MediaOffer,
    right: &MediaOffer,
    left_snapshot: Option<&MediaNodeSnapshot>,
    right_snapshot: Option<&MediaNodeSnapshot>,
) -> Ordering {
    let left_free = u64::from(left.free_hardware_slots) + u64::from(left.free_software_threads);
    let right_free = u64::from(right.free_hardware_slots) + u64::from(right.free_software_threads);
    let left_total = left_snapshot.map_or(left_free.max(1), |snapshot| {
        u64::from(snapshot.hardware_slots_max) + u64::from(snapshot.software_threads_max)
    });
    let right_total = right_snapshot.map_or(right_free.max(1), |snapshot| {
        u64::from(snapshot.hardware_slots_max) + u64::from(snapshot.software_threads_max)
    });
    left_free
        .saturating_mul(right_total.max(1))
        .cmp(&right_free.saturating_mul(left_total.max(1)))
}

fn rendezvous(fingerprint: &str, node_id: &str) -> u64 {
    let mut hasher = Sha256::new();
    hasher.update(fingerprint.as_bytes());
    hasher.update([0]);
    hasher.update(node_id.as_bytes());
    let digest = hasher.finalize();
    u64::from_be_bytes(
        digest[..8]
            .try_into()
            .expect("SHA-256 prefix is eight bytes"),
    )
}

pub(crate) fn decoder_contract(file: &MediaFile) -> Option<&'static str> {
    match file.video_codec.as_deref()? {
        "h264" | "avc" => Some("h264"),
        "hevc" | "h265" | "hevc10" => Some("hevc"),
        "vp8" => Some("vp8"),
        "vp9" => Some("vp9"),
        "av1" => Some("av1"),
        "mpeg4" => Some("mpeg4"),
        "mpeg2video" => Some("mpeg2video"),
        _ => None,
    }
}

fn scratch_estimate(file: &MediaFile, target_height: i64) -> u64 {
    const OVERHEAD: u64 = 64 * 1024 * 1024;
    let duration_ms = u64::try_from(file.duration_ms.unwrap_or_default().max(0)).unwrap_or(0);
    let peak_kbps = match target_height {
        height if height <= 480 => 2_000_u64,
        height if height <= 720 => 4_000,
        height if height <= 1080 => 8_000,
        _ => 20_000,
    };
    duration_ms
        .saturating_mul(peak_kbps)
        .saturating_div(8)
        .saturating_mul(2)
        .saturating_add(OVERHEAD)
}

fn capacity_pressure(free: u64, target: u64) -> PressureBand {
    if free == 0 {
        PressureBand::Unavailable
    } else if target > 0 && free < target {
        PressureBand::High
    } else if target > 0 && free < target.saturating_mul(2) {
        PressureBand::Moderate
    } else {
        PressureBand::Idle
    }
}

fn count_pressure(used: usize, limit: usize) -> PressureBand {
    if limit == 0 || used >= limit {
        PressureBand::Unavailable
    } else if used.saturating_mul(4) >= limit.saturating_mul(3) {
        PressureBand::High
    } else if used.saturating_mul(2) >= limit {
        PressureBand::Moderate
    } else {
        PressureBand::Idle
    }
}

fn bounded_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn root_probe_capacity_remaining(running: usize) -> usize {
    MAX_ROOT_PROBE_CHILDREN.saturating_sub(running)
}

fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use plurx_core::domain::{AudioStream, SubtitleStream};
    use tokio::sync::mpsc;

    fn catalogue_request() -> QualityCatalogRequest {
        QualityCatalogRequest {
            audio_claim: None,
            audio_delivery: None,
            copy_contract: None,
            file_id: 1,
            source_size: 10,
            source_mtime: 1,
            caps: serde_json::from_value(serde_json::json!({
                "v": 2, "video": [{"codec": "h264", "present": ["sdr"]}]
            }))
            .expect("bounded client caps"),
            audio_index: Some(1),
            audio_offset_ms: 0,
            subtitle_burn: None,
            presentation: crate::transcode::Presentation::Vod,
        }
    }

    fn catalogue_answer(binding: &PlanningBinding) -> QualityCatalogResult {
        use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
        let recipe_digest = [7; 32];
        QualityCatalogResult {
            complete: true,
            authority_refused: false,
            causes: Vec::new(),
            local_measurements: None,
            candidates: vec![WorkerQualityCandidate {
                node_id: "worker".into(),
                binding: Some(binding.clone()),
                partial: false,
                dispatch_supported: true,
                candidate: QualityCandidate {
                    id: CandidateId::for_recipe_digest(recipe_digest),
                    recipe_digest,
                    route: CandidateRoute::Remux,
                    planned_codec: None,
                    processed_dv: false,
                    normalized_geometry: true,
                    width: 1280,
                    height: 720,
                    target_height: 720,
                    average_bps: Some(1000),
                    peak_bps: None,
                    grade: plurx_core::transcode::OutputGrade::Sdr,
                    decoder_compatible: true,
                    complete_cache: false,
                    sustainable: true,
                },
            }],
        }
    }

    #[test]
    fn catalogue_snapshots_never_cross_request_source_endpoint_or_advertisement_scope() {
        let now = tokio::time::Instant::now();
        let request = catalogue_request();
        let binding = PlanningBinding {
            generation: 1,
            source_digest: "a".repeat(64),
        };
        let peer = ActivityPeer {
            node_id: "worker".into(),
            raft_id: 2,
            http_base: Some("http://worker:9080".into()),
            reachable: true,
        };
        let advertised = CachedSnapshot {
            snapshot: snapshot("worker", &["h264"], 1080),
            expires_at: now + SNAPSHOT_EXPIRY,
        };
        let scope = |query: &QualityCatalogRequest,
                     binding: &PlanningBinding,
                     peer: &ActivityPeer,
                     advertised: &CachedSnapshot| {
            catalogue_snapshot_scope(query, binding, peer, advertised, now).map(|s| s.0)
        };
        let original = scope(&request, &binding, &peer, &advertised).expect("current scope");
        let mut variants = Vec::new();
        let mut query = request.clone();
        query.source_mtime += 1;
        variants.push(query);
        let mut query = request.clone();
        query.audio_index = Some(2);
        variants.push(query);
        let mut query = request.clone();
        query.audio_offset_ms = 10;
        variants.push(query);
        let mut query = request.clone();
        query.subtitle_burn = Some(3);
        variants.push(query);
        let mut query = request.clone();
        query.copy_contract = Some((true, false, false));
        variants.push(query);
        for query in variants {
            assert_ne!(scope(&query, &binding, &peer, &advertised), Some(original));
        }
        let mut changed_binding = binding.clone();
        changed_binding.generation += 1;
        assert_ne!(
            scope(&request, &changed_binding, &peer, &advertised),
            Some(original)
        );
        let mut changed_binding = binding.clone();
        changed_binding.source_digest = "b".repeat(64);
        assert_ne!(
            scope(&request, &changed_binding, &peer, &advertised),
            Some(original)
        );
        let mut moved = peer.clone();
        moved.http_base = Some("http://replacement:9080".into());
        assert_ne!(
            scope(&request, &binding, &moved, &advertised),
            Some(original)
        );
        let mut replaced = advertised.clone();
        replaced.snapshot.build = "replacement".into();
        assert_ne!(scope(&request, &binding, &peer, &replaced), Some(original));
        moved.reachable = false;
        assert!(scope(&request, &binding, &moved, &advertised).is_none());
        replaced.snapshot.protocol_version -= 1;
        assert!(scope(&request, &binding, &peer, &replaced).is_none());
        assert!(catalogue_snapshot_scope(
            &request,
            &binding,
            &peer,
            &advertised,
            advertised.expires_at
        )
        .is_none());
    }

    #[test]
    fn catalogue_snapshots_refuse_partial_failed_unbound_and_changed_recipe_answers() {
        let now = tokio::time::Instant::now();
        let binding = PlanningBinding {
            generation: 1,
            source_digest: "a".repeat(64),
        };
        let good = catalogue_answer(&binding);
        let mut invalid = Vec::new();
        let mut row = good.clone();
        row.complete = false;
        invalid.push(row);
        let mut row = good.clone();
        row.authority_refused = true;
        invalid.push(row);
        let mut row = good.clone();
        row.causes.push(CatalogCause::StaleSource);
        invalid.push(row);
        let mut row = good.clone();
        row.candidates[0].partial = true;
        invalid.push(row);
        let mut row = good.clone();
        row.candidates[0].binding = None;
        invalid.push(row);
        let mut row = good.clone();
        row.candidates[0]
            .binding
            .as_mut()
            .expect("catalogue fixture carries its original planning binding")
            .generation += 1;
        invalid.push(row);
        let mut row = good.clone();
        row.candidates[0].candidate.recipe_digest = [8; 32];
        invalid.push(row);
        for answer in invalid {
            let mut held = CatalogueSnapshots::default();
            held.insert([1; 32], now + SNAPSHOT_INTERVAL, &binding, &answer, now);
            assert!(held.get(&[1; 32], now).is_none());
        }
        let mut held = CatalogueSnapshots::default();
        held.insert([1; 32], now + SNAPSHOT_INTERVAL, &binding, &good, now);
        let answer = held.get(&[1; 32], now).expect("complete bound description");
        assert_eq!(
            answer.candidates[0].candidate.id,
            good.candidates[0].candidate.id
        );
        assert_eq!(answer.candidates[0].binding, good.candidates[0].binding);
        assert!(held.get(&[1; 32], now + SNAPSHOT_INTERVAL).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn warm_catalogue_observations_skip_peer_work_and_expiry_reenters_it() {
        let pool = MediaPool::new(
            crate::cluster::test_calls(MembershipManager::unavailable()),
            crate::cluster::Directory::new(MembershipManager::unavailable()),
        );
        let binding = PlanningBinding {
            generation: 1,
            source_digest: "a".repeat(64),
        };
        let answer = catalogue_answer(&binding);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let started = tokio::time::Instant::now();
        let scope = Some(([1; 32], started + SNAPSHOT_EXPIRY));
        for expected_calls in [1, 1] {
            let observed = pool
                .catalogue_observation(scope, Some(&binding), started, async {
                    calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    answer.clone()
                })
                .await;
            assert_eq!(
                observed.candidates[0].candidate.id,
                answer.candidates[0].candidate.id
            );
            assert_eq!(
                calls.load(std::sync::atomic::Ordering::Relaxed),
                expected_calls
            );
        }
        tokio::time::advance(SNAPSHOT_INTERVAL).await;
        pool.catalogue_observation(scope, Some(&binding), tokio::time::Instant::now(), async {
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            answer.clone()
        })
        .await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 2);
        pool.catalogue_observation(None, Some(&binding), tokio::time::Instant::now(), async {
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            answer
        })
        .await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 3);
    }

    #[test]
    fn catalogue_snapshot_storage_stays_bounded_and_never_renews_on_read() {
        let now = tokio::time::Instant::now();
        let binding = PlanningBinding {
            generation: 1,
            source_digest: "a".repeat(64),
        };
        let good = catalogue_answer(&binding);
        let mut held = CatalogueSnapshots::default();
        for index in 0..=MAX_CATALOGUE_SNAPSHOTS {
            held.insert(
                [index as u8; 32],
                now + SNAPSHOT_INTERVAL,
                &binding,
                &good,
                now + Duration::from_millis(index as u64),
            );
            assert!(held.entries.len() <= MAX_CATALOGUE_SNAPSHOTS);
        }
        assert!(held.get(&[0; 32], now).is_none());
        let key = [MAX_CATALOGUE_SNAPSHOTS as u8; 32];
        assert!(held
            .get(&key, now + SNAPSHOT_INTERVAL - Duration::from_millis(1))
            .is_some());
        assert!(held.get(&key, now + SNAPSHOT_INTERVAL).is_none());
    }

    #[tokio::test]
    async fn retained_receipt_receiver_requires_fresh_actual_peer_advertisement() {
        let pool = MediaPool::new(
            crate::cluster::test_calls(MembershipManager::unavailable()),
            crate::cluster::Directory::new(MembershipManager::unavailable()),
        );
        assert!(!pool.retained_output_receiver("worker").await);
        assert!(!pool.remote_processed_upgrade_receiver("worker").await);
        let legacy = snapshot("worker", &["h264"], 1080);
        let mut wire = serde_json::to_value(&legacy).expect("snapshot");
        wire.as_object_mut()
            .expect("snapshot object")
            .remove("retained_output_receipts");
        wire.as_object_mut()
            .expect("snapshot object")
            .remove("remote_processed_upgrades");
        let restored: MediaNodeSnapshot = serde_json::from_value(wire).expect("old advertisement");
        assert!(!restored.retained_output_receipts);
        let now = tokio::time::Instant::now();
        pool.snapshots.write().await.insert(
            "worker".to_owned(),
            CachedSnapshot {
                snapshot: restored,
                expires_at: now + Duration::from_secs(15),
            },
        );
        assert!(!pool.retained_output_receiver("worker").await);
        assert!(!pool.remote_processed_upgrade_receiver("worker").await);
        {
            let mut snapshots = pool.snapshots.write().await;
            let cached = snapshots.get_mut("worker").expect("cached peer");
            cached.snapshot.retained_output_receipts = true;
            cached.snapshot.remote_processed_upgrades = true;
        }
        assert!(pool.retained_output_receiver("worker").await);
        assert!(pool.remote_processed_upgrade_receiver("worker").await);
        pool.snapshots
            .write()
            .await
            .get_mut("worker")
            .expect("cached peer")
            .expires_at = now - Duration::from_secs(1);
        assert!(!pool.retained_output_receiver("worker").await);
        assert!(!pool.remote_processed_upgrade_receiver("worker").await);
        let mut snapshots = pool.snapshots.write().await;
        let cached = snapshots.get_mut("worker").expect("cached peer");
        cached.expires_at = now + Duration::from_secs(15);
        cached.snapshot.protocol_version = PROTOCOL_VERSION - 1;
        drop(snapshots);
        assert!(!pool.retained_output_receiver("worker").await);
        assert!(!pool.remote_processed_upgrade_receiver("worker").await);
    }

    fn snapshot(node: &str, decoders: &[&str], max_height: i64) -> MediaNodeSnapshot {
        MediaNodeSnapshot {
            retained_output_receipts: false,
            remote_processed_upgrades: false,
            prepared_output_capture: false,
            node_id: node.to_owned(),
            observed_at_unix_ms: unix_ms(),
            build: "test".to_owned(),
            protocol_version: PROTOCOL_VERSION,
            encoders: vec![EncoderOfferCapability {
                family: "software".to_owned(),
                max_target_height: max_height,
                decoders: decoders.iter().map(|value| (*value).to_owned()).collect(),
            }],
            tone_map: Vec::new(),
            hardware_slots_used: 0,
            hardware_slots_max: 0,
            software_threads_used: 0,
            software_threads_max: 4,
            scratch_bytes_free: 1_000,
            scratch_pressure: PressureBand::Idle,
            source_io_pressure: PressureBand::Idle,
            egress_pressure: PressureBand::Idle,
            live_waiting: false,
            background_active: false,
            io: MediaIoObservation::default(),
            live_tv_processing: false,
            live_tv_resource_processing: true,
        }
    }

    #[test]
    fn catalog_validation_retains_video_count_clause() {
        let caps = serde_json::from_value(serde_json::json!({
            "v": 2, "video": (0..65).map(|_| serde_json::json!({"codec": "h264", "present": ["sdr"]})).collect::<Vec<_>>()
        })).expect("valid decoder rows");
        let request = QualityCatalogRequest {
            audio_claim: None,
            audio_delivery: None,
            copy_contract: None,
            file_id: 1,
            source_size: 10,
            source_mtime: 1,
            caps,
            audio_index: Some(1),
            audio_offset_ms: 0,
            subtitle_burn: None,
            presentation: crate::transcode::Presentation::Vod,
        };
        assert_eq!(
            request.validate(),
            Err(CatalogValidationError {
                clause: "video_entries".to_owned(),
                observed: 65,
                limit: 64,
            })
        );
    }

    #[tokio::test(start_paused = true)]
    async fn create_phase_marks_split_time_and_operations_between_marks() {
        let budget = CreateStartupBudget::new(10_000);
        // Before the window opens a mark has no interval to close.
        budget.mark_phase("early", [9, 9, 9]);
        assert_eq!(budget.phases(), "");
        // Counts are (local, authority, write); the rendering is authority
        // first, as the log line names them.
        budget.begin_phases([1, 2, 0]);
        tokio::time::advance(Duration::from_millis(12)).await;
        budget.mark_phase("lookup", [1, 3, 0]);
        let worker = budget.clone();
        tokio::time::advance(Duration::from_millis(30)).await;
        // A clone, as the create worker holds, records into the same ledger,
        // and a mark taken inside the budget's scope does too.
        budget
            .scope(async {
                worker.mark_phase("worker", [2, 5, 1]);
                mark_create_phase("scoped");
            })
            .await;
        assert_eq!(
            budget.phases(),
            "lookup:12ms/1a/0l/0w,worker:30ms/2a/1l/1w,scoped:0ms/0a/0l/0w"
        );
        // Outside any create the free function is a no-op.
        mark_create_phase("outside");
        assert!(!budget.phases().contains("outside"));
    }

    #[tokio::test]
    async fn startup_remaining_allowance_is_capped_and_keeps_one_deadline() {
        let before = tokio::time::Instant::now();
        let bounded = CreateStartupBudget::new(u64::MAX);
        assert!(bounded.deadline <= before + Duration::from_millis(10_001));
        let short = CreateStartupBudget::new(25);
        let deadline = short.deadline;
        short
            .scope(async {
                assert_eq!(
                    CREATE_STARTUP_BUDGET.with(|budget| budget.deadline),
                    deadline
                );
                tokio::time::sleep(Duration::from_millis(2)).await;
                assert_eq!(
                    CREATE_STARTUP_BUDGET.with(|budget| budget.deadline),
                    deadline
                );
            })
            .await;
        assert!(short.deadline < bounded.deadline);
    }

    /// Raised when the future it lives in is dropped before it finishes.
    struct DroppedBeforeDone(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl Drop for DroppedBeforeDone {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// D2 item 3: a create that does not yet own its request claim is the
    /// viewer's request and goes when the viewer goes; one that owns it runs
    /// on to its answer, so the activation its retry will be handed is
    /// published rather than reaped.
    #[tokio::test]
    async fn an_owned_create_outlives_its_viewer_and_an_unowned_one_does_not() {
        for owned in [false, true] {
            let budget = CreateStartupBudget::new(10_000);
            let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (claimed, claim) = tokio::sync::oneshot::channel::<()>();
            let (release, released) = tokio::sync::oneshot::channel::<()>();
            let create = OwnedCreate::spawn(&budget, {
                let dropped = std::sync::Arc::clone(&dropped);
                let finished = std::sync::Arc::clone(&finished);
                budget.scope(async move {
                    let mark = DroppedBeforeDone(dropped);
                    if owned {
                        own_create_until(tokio::time::Instant::now() + Duration::from_secs(30));
                    }
                    let _ = claimed.send(());
                    let _ = released.await;
                    finished.store(true, std::sync::atomic::Ordering::SeqCst);
                    std::mem::forget(mark);
                })
            });
            claim.await.expect("the create reached its claim");
            assert_eq!(budget.owner_deadline().is_some(), owned);
            // The viewer goes away (disconnect, or its allowance ended).
            drop(create);
            let _ = release.send(());
            for _ in 0..50 {
                if finished.load(std::sync::atomic::Ordering::SeqCst)
                    || dropped.load(std::sync::atomic::Ordering::SeqCst)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert_eq!(
                finished.load(std::sync::atomic::Ordering::SeqCst),
                owned,
                "owned={owned}: only the claim's owner runs to its answer"
            );
            assert_eq!(
                dropped.load(std::sync::atomic::Ordering::SeqCst),
                !owned,
                "owned={owned}: an unowned create is cancelled with its viewer"
            );
        }
    }

    /// Review 1, S2: an owner works for as long as its viewer can still take
    /// the answer (the viewer's whole remaining start plus one re-post), not
    /// to the end of the claim's window, so a start the viewer abandoned does
    /// not go on to spawn a producer nobody attaches.
    #[tokio::test(start_paused = true)]
    async fn an_owner_works_for_its_viewers_remaining_start_and_one_repost() {
        let repost = Duration::from_secs(2);
        let began = tokio::time::Instant::now();
        let claim_limit = began + Duration::from_secs(55);
        for (remaining_ms, expected) in [
            // The web's 20 s start: its last re-post lands by 22 s.
            (20_000, Duration::from_secs(22)),
            // Less than one create's own answer window.
            (3_000, Duration::from_secs(5)),
            // A client with a minute left is bounded by the claim.
            (120_000, Duration::from_secs(55)),
        ] {
            let budget = CreateStartupBudget::new(remaining_ms);
            assert_eq!(
                budget.owner_window(claim_limit, repost) - began,
                expected,
                "remaining {remaining_ms} ms"
            );
            budget
                .scope(async { own_create_for_viewer(claim_limit, repost) })
                .await;
            assert_eq!(
                budget.owner_deadline().map(|deadline| deadline - began),
                Some(expected),
                "remaining {remaining_ms} ms: the owner deadline is that window"
            );
            assert!(budget.owner_deadline() >= Some(budget.deadline));
        }
    }

    /// The detached window is bounded: an owner still working at its owner
    /// deadline is dropped there, and its armed guards clean up as for any
    /// failure.
    #[tokio::test]
    async fn an_owned_create_ends_at_its_owner_deadline() {
        let budget = CreateStartupBudget::new(10_000);
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (claimed, claim) = tokio::sync::oneshot::channel::<()>();
        let create = OwnedCreate::spawn(&budget, {
            let dropped = std::sync::Arc::clone(&dropped);
            budget.scope(async move {
                let _mark = DroppedBeforeDone(dropped);
                own_create_until(tokio::time::Instant::now() + Duration::from_millis(30));
                let _ = claimed.send(());
                std::future::pending::<()>().await;
            })
        });
        claim.await.expect("the create reached its claim");
        drop(create);
        tokio::time::sleep(Duration::from_millis(15)).await;
        assert!(
            !dropped.load(std::sync::atomic::Ordering::SeqCst),
            "inside its window the owner keeps working"
        );
        for _ in 0..100 {
            if dropped.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            dropped.load(std::sync::atomic::Ordering::SeqCst),
            "past its window the owner is abandoned"
        );
    }

    /// Once the create owns its claim, a stage deadline taken after that runs
    /// to the claim's window, not to the viewer's allowance: a slow placement
    /// is the owner's to finish, and the viewer is answered `startup_timeout`
    /// on its own clock meanwhile.
    #[tokio::test]
    async fn stage_deadlines_follow_the_claim_once_the_create_owns_it() {
        let budget = CreateStartupBudget::new(1_000);
        let viewer = budget.deadline;
        budget
            .scope(async {
                let before = create_stage_deadline(Duration::from_secs(50));
                assert_eq!(before, viewer - Duration::from_millis(250));
                let owner = tokio::time::Instant::now() + Duration::from_secs(55);
                own_create_until(owner);
                let after = create_stage_deadline(Duration::from_secs(50));
                assert!(
                    after > viewer,
                    "the owned stage outlives the viewer's allowance"
                );
                assert!(after <= owner - Duration::from_millis(250));
            })
            .await;
    }

    #[test]
    fn quality_catalog_requires_bounded_source_tracks_and_current_caps() {
        let mut request = QualityCatalogRequest {
            audio_claim: None,
            audio_delivery: None,
            copy_contract: None,
            file_id: 1,
            source_size: 10,
            source_mtime: 1,
            caps: plurx_core::playback::DeviceCaps {
                v: 2,
                ..Default::default()
            },
            audio_index: Some(0),
            audio_offset_ms: 15_000,
            subtitle_burn: None,
            presentation: crate::transcode::Presentation::Vod,
        };
        assert!(request.is_valid());
        request.audio_offset_ms = 15_001;
        assert!(!request.is_valid());
        request.audio_offset_ms = 0;
        request.subtitle_burn = Some(-1);
        assert!(!request.is_valid());
        request.subtitle_burn = None;
        request.caps.v = 1;
        assert!(!request.is_valid());
        request.caps.v = 2;
        request.source_size = -1;
        assert!(!request.is_valid());
    }

    fn offer(node: &str) -> MediaOffer {
        MediaOffer {
            node_id: node.to_owned(),
            request_fingerprint: "a".repeat(64),
            eligible: true,
            refusal_code: None,
            cache_hit: false,
            source_likely_readable: true,
            scratch_bytes_required: 100,
            scratch_bytes_free: 1_000,
            source_io_pressure: PressureBand::Idle,
            egress_pressure: PressureBand::Idle,
            method: MediaDeliveryMethod::Transcode,
            encoder: "software".to_owned(),
            pipeline: "cpu".to_owned(),
            free_hardware_slots: 0,
            free_software_threads: 4,
            recent_speed: Some(2.0),
        }
    }

    fn media_file_with_tracks() -> MediaFile {
        MediaFile {
            downloaded_subtitles: Vec::new(),
            id: 1,
            item_id: 1,
            path: PathBuf::from("/media/movie.mkv"),
            size: 1,
            mtime: 1,
            duration_ms: Some(1_000),
            container: Some("mkv".to_owned()),
            video_codec: Some("h264".to_owned()),
            video_codec_tag: None,
            field_order: None,
            video_profile: None,
            width: Some(1920),
            height: Some(1080),
            bit_depth: Some(8),
            hdr: None,
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            bitrate: None,
            audio_streams: vec![AudioStream {
                index: 4,
                ..AudioStream::default()
            }],
            subtitle_streams: vec![SubtitleStream {
                index: 7,
                ..SubtitleStream::default()
            }],
            scanned_at: 1,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: Default::default(),
        }
    }

    /// The P49 canary: a split copy of one title placed by its selected
    /// soundtrack (audio 0 on one node, audio 1 on another) packaged the same
    /// audio-free video twice. A split copy offer names only its video.
    #[test]
    fn split_copy_offer_places_every_soundtrack_and_start_by_its_video() {
        let file = media_file_with_tracks();
        let split = |audio, start| {
            MediaOfferRequest::new(&file, 1080, start, audio, None, false, true)
                .expect("split offer")
        };
        let first = split(Some(4), 0);
        assert_eq!(first.output_contract, OFFER_SPLIT_COPY);
        assert_eq!(
            first.audio_index, None,
            "the soundtrack is not part of the offer"
        );
        assert!(first.is_valid());
        assert_eq!(
            first.request_fingerprint,
            split(Some(9), 0).request_fingerprint
        );
        assert_eq!(
            first.request_fingerprint,
            split(None, 0).request_fingerprint
        );
        // Another start position is another request, but the same placement.
        let later = split(Some(4), 600);
        assert_ne!(first.request_fingerprint, later.request_fingerprint);
        assert_eq!(first.placement_key(), later.placement_key());

        let muxed = |audio| {
            MediaOfferRequest::new(&file, 1080, 0, audio, None, false, false).expect("muxed offer")
        };
        assert_eq!(muxed(Some(4)).output_contract, OFFER_MUXED);
        assert_ne!(
            muxed(Some(4)).request_fingerprint,
            muxed(None).request_fingerprint,
            "a muxed transcode still differs per soundtrack"
        );
        assert_eq!(
            muxed(Some(4)).placement_key(),
            muxed(Some(4)).request_fingerprint
        );
        assert_ne!(muxed(None).placement_key(), first.placement_key());

        // A forged split offer that names a soundtrack or a burn is refused.
        let mut forged = first.clone();
        forged.audio_index = Some(4);
        forged.request_fingerprint = forged.fingerprint();
        assert!(!forged.is_valid());
        let mut forged = first.clone();
        forged.subtitle_index = Some(7);
        forged.request_fingerprint = forged.fingerprint();
        assert!(!forged.is_valid());
        let mut unknown = first;
        unknown.output_contract = "hls-split-fmp4-v2".to_owned();
        unknown.request_fingerprint = unknown.fingerprint();
        assert!(!unknown.is_valid());

        // Rendezvous over the placement key orders peers identically for
        // every soundtrack of the split copy.
        let nodes = ["peer-a", "peer-b", "peer-c", "peer-d"];
        let order = |key: &str| {
            let mut offers: Vec<_> = nodes.iter().map(|node| offer(node)).collect();
            rank_offers(&mut offers, &HashMap::new(), key, "elsewhere");
            offers
                .into_iter()
                .map(|offer| offer.node_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            order(&split(Some(4), 0).placement_key()),
            order(&split(Some(9), 1_000).placement_key())
        );
    }

    #[test]
    fn snapshot_bounds_reject_wrong_identity_and_protocol() {
        let accepted = snapshot("peer-a", &["hevc"], 1080);
        assert!(snapshot_is_bounded(&accepted, "peer-a"));
        assert!(!snapshot_is_bounded(&accepted, "peer-b"));

        let mut incompatible = accepted;
        incompatible.protocol_version = PROTOCOL_VERSION.saturating_add(1);
        assert!(!snapshot_is_bounded(&incompatible, "peer-a"));
    }

    /// The rollout answer as behaviour, on the facts one voter snapshot
    /// carries: not clustered, a single voter, a voter invisible, and the
    /// local node a voter or a learner.
    #[test]
    fn advisory_rollout_observation_counts_this_node_only_when_it_votes() {
        let now = tokio::time::Instant::now();
        let peer = |node: &str| ActivityPeer {
            node_id: node.to_owned(),
            raft_id: 2,
            http_base: Some(format!("http://{node}:8080")),
            reachable: true,
        };
        let snapshots = ["peer-a", "peer-b"]
            .into_iter()
            .map(|node| {
                (
                    node.to_owned(),
                    CachedSnapshot {
                        snapshot: snapshot(node, &["h264"], 1080),
                        expires_at: now + Duration::from_secs(1),
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        let ready = |peers: &[&str], count, local| {
            rollout_ready(
                &crate::cluster::Voters::for_test(
                    peers.iter().map(|node| peer(node)).collect(),
                    count,
                    local,
                ),
                &snapshots,
                now,
            )
        };
        assert!(!ready(&[], 1, None), "not clustered");
        assert!(!ready(&[], 1, Some(true)), "a single voter");
        assert!(ready(&["peer-a"], 2, Some(true)), "a voter sees the other");
        assert!(!ready(&["peer-a"], 3, Some(true)), "a voter is invisible");
        assert!(
            ready(&["peer-a", "peer-b"], 2, Some(false)),
            "a learner sees both"
        );
        assert!(!ready(&["peer-a"], 2, Some(false)), "a learner misses one");
    }

    #[test]
    fn advisory_rollout_observation_reports_every_voter_on_the_current_protocol() {
        let now = tokio::time::Instant::now();
        let peers = vec![ActivityPeer {
            node_id: "peer-a".to_owned(),
            raft_id: 2,
            http_base: Some("http://peer-a:8080".to_owned()),
            reachable: true,
        }];
        let mut snapshots = BTreeMap::from([(
            "peer-a".to_owned(),
            CachedSnapshot {
                snapshot: snapshot("peer-a", &["h264"], 1080),
                expires_at: now + Duration::from_secs(1),
            },
        )]);
        let directory = |voter_count, local_is_voter| {
            crate::cluster::Voters::for_test(peers.clone(), voter_count, Some(local_is_voter))
        };
        assert!(remote_directory_ready(&directory(2, true), &snapshots, now));
        assert!(!remote_directory_ready(
            &directory(3, true),
            &snapshots,
            now
        ));

        // The same directory read from a LEARNER. `activity_peers` never
        // returns the local node and never returns a learner, so every voter a
        // learner can see is already in `peers` and there is no self to add.
        // Counting itself as a voter made the predicate `n != n + 1` there, so
        // it was unsatisfiable for any roster size. A learner that can see the
        // one voter passes the arithmetic (`remote_rollout_ready` separately
        // refuses a single-voter cluster); one that is missing a voter fails.
        assert!(remote_directory_ready(
            &directory(1, false),
            &snapshots,
            now
        ));
        assert!(!remote_directory_ready(
            &directory(2, false),
            &snapshots,
            now
        ));

        snapshots
            .get_mut("peer-a")
            .expect("peer snapshot")
            .snapshot
            .protocol_version = PROTOCOL_VERSION - 1;
        assert!(!remote_directory_ready(
            &directory(2, true),
            &snapshots,
            now
        ));
        assert!(!remote_directory_ready(
            &directory(1, false),
            &snapshots,
            now
        ));
    }

    #[test]
    fn verified_cache_beats_source_and_pressure() {
        let mut cached = offer("cache");
        cached.cache_hit = true;
        cached.source_likely_readable = false;
        cached.source_io_pressure = PressureBand::High;
        let idle = offer("idle");
        let mut offers = vec![idle, cached];
        rank_offers(&mut offers, &HashMap::new(), &"a".repeat(64), "idle");
        assert_eq!(offers[0].node_id, "cache");
    }

    #[test]
    fn hard_refusals_and_saturated_egress_never_win() {
        let healthy = offer("healthy");
        let mut stale = offer("stale");
        stale.eligible = false;
        stale.refusal_code = Some("stale_source".to_owned());
        stale.cache_hit = true;
        let mut saturated = offer("saturated");
        saturated.eligible = false;
        saturated.egress_pressure = PressureBand::Unavailable;
        let mut offers = vec![saturated, stale, healthy];
        rank_offers(&mut offers, &HashMap::new(), &"a".repeat(64), "healthy");
        assert_eq!(offers[0].node_id, "healthy");
    }

    #[test]
    fn heterogeneous_idle_nodes_are_shortlisted_only_when_capable() {
        let request = MediaOfferRequest {
            protocol_version: PROTOCOL_VERSION,
            request_fingerprint: "a".repeat(64),
            file_id: 1,
            source_size: 1,
            source_mtime: 1,
            decoder: "hevc".to_owned(),
            target_height: 1080,
            start_millis: 0,
            audio_index: None,
            subtitle_index: None,
            hdr10: false,
            output_contract: "hls-mpegts-v1".to_owned(),
            scratch_bytes_required: 1,
        };
        assert!(snapshot_can_answer(
            &snapshot("capable", &["hevc"], 1080),
            &request
        ));
        assert!(!snapshot_can_answer(
            &snapshot("wrong-codec", &["h264"], 2160),
            &request
        ));
        assert!(!snapshot_can_answer(
            &snapshot("too-small", &["hevc"], 720),
            &request
        ));
    }

    #[test]
    fn scratch_full_stale_source_and_saturated_egress_cannot_outrank_healthy() {
        let healthy = offer("healthy");
        let mut scratch_full = offer("scratch-full");
        scratch_full.eligible = false;
        scratch_full.refusal_code = Some("scratch_full".to_owned());
        scratch_full.scratch_bytes_free = 0;
        scratch_full.recent_speed = Some(100.0);
        let mut stale = offer("stale");
        stale.eligible = false;
        stale.refusal_code = Some("stale_source".to_owned());
        stale.free_hardware_slots = 100;
        let mut saturated = offer("saturated");
        saturated.eligible = false;
        saturated.refusal_code = Some("egress_saturated".to_owned());
        saturated.egress_pressure = PressureBand::Unavailable;
        saturated.cache_hit = true;
        let mut offers = vec![scratch_full, stale, saturated, healthy];
        rank_offers(&mut offers, &HashMap::new(), &"a".repeat(64), "healthy");
        assert_eq!(offers[0].node_id, "healthy");
    }

    #[test]
    fn requested_tracks_must_exist_in_the_exact_file_snapshot() {
        let file = media_file_with_tracks();
        assert!(requested_tracks_exist(&file, Some(4), Some(7)));
        assert!(!requested_tracks_exist(&file, Some(3), Some(7)));
        assert!(!requested_tracks_exist(&file, Some(4), Some(6)));
    }

    #[test]
    fn root_probes_require_a_reachable_remote_media_consumer() {
        assert!(!has_reachable_media_peer(&[]));
        assert!(!has_reachable_media_peer(&[ActivityPeer {
            node_id: "offline".to_owned(),
            raft_id: 2,
            http_base: Some("http://offline:32400".to_owned()),
            reachable: false,
        }]));
        assert!(has_reachable_media_peer(&[ActivityPeer {
            node_id: "peer".to_owned(),
            raft_id: 2,
            http_base: Some("http://peer:32400".to_owned()),
            reachable: true,
        }]));
    }

    #[test]
    fn root_probe_command_makes_relative_paths_safe_and_keeps_a_hard_bound() {
        let roots = bounded_command_safe_roots([
            PathBuf::from("-delete"),
            PathBuf::from("relative/library"),
            PathBuf::from("/media/library"),
        ]);
        assert_eq!(roots.len(), 3);
        assert!(roots.iter().all(|root| root.is_absolute()));
        assert!(roots.contains(&PathBuf::from("/media/library")));

        let bounded = bounded_command_safe_roots(
            (0..=MAX_LIBRARY_ROOTS).map(|index| PathBuf::from(format!("/media/{index}"))),
        );
        assert_eq!(bounded.len(), MAX_LIBRARY_ROOTS);
    }

    #[test]
    fn one_timed_out_generation_leaves_room_for_one_current_generation() {
        assert_eq!(
            root_probe_capacity_remaining(MAX_LIBRARY_ROOTS),
            MAX_LIBRARY_ROOTS
        );
        assert_eq!(root_probe_capacity_remaining(MAX_ROOT_PROBE_CHILDREN), 0);
        assert_eq!(
            root_probe_capacity_remaining(MAX_ROOT_PROBE_CHILDREN.saturating_add(1)),
            0
        );
    }

    #[tokio::test]
    async fn deadline_fencing_retains_children_and_rejects_delayed_success() {
        let pool = MediaPool::new(
            crate::cluster::test_calls(MembershipManager::unavailable()),
            crate::cluster::Directory::new(MembershipManager::unavailable()),
        );
        let running_root = PathBuf::from("/media/running");
        let running_child = tokio::process::Command::new("sh")
            .arg("-c")
            .arg("sleep 30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn retained root probe");
        pool.root_probes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .running
            .insert(
                running_root.clone(),
                RootProbe {
                    child: running_child,
                    kill_sent: false,
                    _job: None,
                },
            );
        pool.signal_timed_out_root_probes(&BTreeSet::from([running_root.clone()]));
        let mut retained = pool
            .root_probes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .running
            .remove(&running_root)
            .expect("timed-out child remains tracked until reap");
        assert!(retained.kill_sent);
        retained
            .child
            .wait()
            .await
            .expect("reap retained root probe");

        let completed_root = PathBuf::from("/media/completed-after-deadline");
        let mut completed_child = tokio::process::Command::new("sh")
            .arg("-c")
            .arg("exit 0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn completed root probe");
        loop {
            if completed_child
                .try_wait()
                .expect("observe completed root probe")
                .is_some()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        pool.root_probes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .running
            .insert(
                completed_root.clone(),
                RootProbe {
                    child: completed_child,
                    kill_sent: false,
                    _job: None,
                },
            );
        let outcomes = pool.reap_root_probes_until(
            &BTreeSet::from([completed_root.clone()]),
            tokio::time::Instant::now(),
        );
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].0, completed_root);
        assert!(!outcomes[0].1.readable);
    }

    #[tokio::test]
    async fn blackholed_first_eight_peers_do_not_starve_the_ninth() {
        let (started_tx, mut started_rx) = mpsc::unbounded_channel();
        let fanout = stream::iter((0..9).map(move |index| {
            let started_tx = started_tx.clone();
            async move {
                if index < 8 {
                    std::future::pending::<()>().await;
                }
                let _ = started_tx.send(index);
            }
        }))
        .buffer_unordered(snapshot_fanout_concurrency())
        .collect::<Vec<_>>();
        let task = tokio::spawn(fanout);
        assert_eq!(
            tokio::time::timeout(Duration::from_millis(100), started_rx.recv())
                .await
                .expect("ninth peer starts without waiting for the first eight")
                .expect("fanout sender remains open"),
            8
        );
        task.abort();
    }

    #[test]
    fn a_busy_tuner_owner_uses_a_free_processor_despite_an_incompatible_peer() {
        let mut busy = snapshot("owner", &["h264"], 1080);
        busy.hardware_slots_max = 1;
        busy.hardware_slots_used = 1;
        busy.software_threads_max = 4;
        busy.software_threads_used = 4;
        let mut free = snapshot("free", &["h264"], 1080);
        free.hardware_slots_max = 1;
        free.hardware_slots_used = 0;
        free.io = MediaIoObservation::default();
        let mut old = free.clone();
        old.node_id = "old".into();
        old.live_tv_processing = true;
        old.live_tv_resource_processing = false;
        old.hardware_slots_max = 100;
        let mut learner = free.clone();
        learner.node_id = "learner".into();
        learner.hardware_slots_max = 100;
        let voters = BTreeSet::from(["free".into(), "old".into()]);
        assert_eq!(
            select_live_tv_worker(vec![busy, free, old, learner], &voters, "owner"),
            "free"
        );
    }

    #[test]
    fn recent_storage_latency_ranks_workers_without_refusing_missing_samples() {
        let mut slow = snapshot("slow", &["h264"], 1080);
        slow.io.storage_read_micros = Some(50_000);
        let mut fast = snapshot("fast", &["h264"], 1080);
        fast.io.storage_read_micros = Some(1000);
        let snapshots = HashMap::from([("slow".into(), slow), ("fast".into(), fast)]);
        let mut candidates = vec![offer("slow"), offer("fast")];
        rank_offers(&mut candidates, &snapshots, "request", "slow");
        assert_eq!(candidates[0].node_id, "fast");
        let unknown = offer("unknown");
        assert!(unknown.eligible);
        assert!(offer_is_bounded(
            &unknown,
            "unknown",
            &"a".repeat(64),
            unknown.scratch_bytes_required
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn snapshots_expire_after_fifteen_seconds() {
        let pool = MediaPool::new(
            crate::cluster::test_calls(MembershipManager::unavailable()),
            crate::cluster::Directory::new(MembershipManager::unavailable()),
        );
        pool.snapshots.write().await.insert(
            "peer".to_owned(),
            CachedSnapshot {
                snapshot: MediaNodeSnapshot {
                    retained_output_receipts: false,
                    remote_processed_upgrades: false,
                    prepared_output_capture: false,
                    node_id: "peer".to_owned(),
                    observed_at_unix_ms: 1,
                    build: "test".to_owned(),
                    protocol_version: PROTOCOL_VERSION,
                    encoders: Vec::new(),
                    tone_map: Vec::new(),
                    hardware_slots_used: 0,
                    hardware_slots_max: 0,
                    software_threads_used: 0,
                    software_threads_max: 0,
                    scratch_bytes_free: 0,
                    scratch_pressure: PressureBand::Unavailable,
                    source_io_pressure: PressureBand::Unavailable,
                    egress_pressure: PressureBand::Unavailable,
                    live_waiting: false,
                    background_active: false,
                    io: MediaIoObservation::default(),
                    live_tv_processing: false,
                    live_tv_resource_processing: true,
                },
                expires_at: tokio::time::Instant::now() + SNAPSHOT_EXPIRY,
            },
        );
        tokio::time::advance(SNAPSHOT_EXPIRY + Duration::from_millis(1)).await;
        pool.expire().await;
        assert!(pool.snapshots.read().await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn receipt_cannot_restart_an_old_snapshots_full_ttl() {
        let pool = MediaPool::new(
            crate::cluster::test_calls(MembershipManager::unavailable()),
            crate::cluster::Directory::new(MembershipManager::unavailable()),
        );
        let mut old = snapshot("peer", &["h264"], 1080);
        old.observed_at_unix_ms = unix_ms() - 10_000;
        let cached = accepted_snapshot(old, "peer").expect("ten-second-old snapshot remains fresh");
        pool.snapshots
            .write()
            .await
            .insert("peer".to_owned(), cached);

        tokio::time::advance(Duration::from_millis(5_100)).await;
        pool.expire().await;
        assert!(pool.snapshots.read().await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn root_readability_is_specific_and_age_bounded() {
        let pool = MediaPool::new(
            crate::cluster::test_calls(MembershipManager::unavailable()),
            crate::cluster::Directory::new(MembershipManager::unavailable()),
        );
        let observed_at = tokio::time::Instant::now();
        pool.root_readability.write().await.extend([
            (
                PathBuf::from("/media"),
                RootReadability {
                    readable: true,
                    observed_at,
                },
            ),
            (
                PathBuf::from("/media/offline"),
                RootReadability {
                    readable: false,
                    observed_at,
                },
            ),
        ]);

        assert!(
            pool.root_likely_readable(Path::new("/media/movie.mkv"))
                .await
        );
        assert!(
            !pool
                .root_likely_readable(Path::new("/media/offline/movie.mkv"))
                .await
        );
        tokio::time::advance(ROOT_READABILITY_TTL + Duration::from_millis(1)).await;
        assert!(
            !pool
                .root_likely_readable(Path::new("/media/movie.mkv"))
                .await
        );
    }

    #[tokio::test(start_paused = true)]
    async fn common_offer_deadline_is_exact() {
        let started = tokio::time::Instant::now();
        let deadline = started + OFFER_DEADLINE;
        let fanout = stream::iter((0..MAX_PEERS).map(|_| async {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }))
        .buffer_unordered(MAX_PEERS)
        .collect::<Vec<_>>();
        let outcome = tokio::time::timeout_at(deadline, fanout).await;
        assert!(outcome.is_err());
        assert_eq!(started.elapsed(), OFFER_DEADLINE);
    }

    #[tokio::test]
    async fn a_single_node_poll_performs_no_peer_http_work() {
        let pool = MediaPool::new(
            crate::cluster::test_calls(MembershipManager::unavailable()),
            crate::cluster::Directory::new(MembershipManager::unavailable()),
        );
        pool.poll_once().await.expect("empty membership is a no-op");
        assert!(pool.snapshots.read().await.is_empty());
    }

    /// Sets its flag when the future holding it is dropped.
    struct DropFlag(Arc<std::sync::atomic::AtomicBool>);

    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn held_until_dropped() -> (
        Arc<std::sync::atomic::AtomicBool>,
        impl std::future::Future<Output = bool> + Send + 'static,
    ) {
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = DropFlag(Arc::clone(&dropped));
        (dropped, async move {
            let _flag = flag;
            std::future::pending::<()>().await;
            true
        })
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cancelling_task_answers_from_the_base_of_its_own_task() {
        tokio::spawn(async {
            let caller = tokio::task::id();
            let mut task = CancellingTask::spawn(async { tokio::task::id() });
            assert_ne!(task.join().await, caller);
        })
        .await
        .expect("caller task");
    }

    #[tokio::test]
    async fn cancelling_a_task_returns_only_after_its_future_is_dropped() {
        let (dropped, future) = held_until_dropped();
        let task = CancellingTask::spawn(future);
        tokio::task::yield_now().await;
        task.cancel().await;
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_join_abandoned_by_its_caller_leaves_cancel_to_the_owner() {
        let (dropped, future) = held_until_dropped();
        let mut task = CancellingTask::spawn(future);
        let abandoned = tokio::time::timeout(Duration::from_millis(10), task.join()).await;
        assert!(abandoned.is_err());
        assert!(!dropped.load(std::sync::atomic::Ordering::SeqCst));
        task.cancel().await;
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn dropping_a_cancelling_task_ends_its_work() {
        let (dropped, future) = held_until_dropped();
        std::mem::drop(CancellingTask::spawn(future));
        tokio::time::timeout(Duration::from_secs(5), async {
            while !dropped.load(std::sync::atomic::Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("a dropped cancelling task aborts its work");
    }

    #[tokio::test]
    #[should_panic(expected = "prime work failed")]
    async fn a_cancelling_task_panic_resumes_in_its_awaiting_future() {
        let mut task = CancellingTask::spawn(async {
            if std::hint::black_box(true) {
                panic!("prime work failed");
            }
        });
        task.join().await;
    }
}
