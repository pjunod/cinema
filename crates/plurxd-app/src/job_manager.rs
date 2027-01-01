//! Schedules and runs the daemon's background jobs.

#[path = "cache_preparation.rs"]
mod cache_preparation;
#[path = "dv_visits.rs"]
mod dv_visits;
#[path = "fragment_delivery.rs"]
mod fragment_delivery;
#[path = "state/identity_repair.rs"]
pub mod identity_repair;
#[path = "library_work.rs"]
mod library_work;
#[path = "maintenance_runs.rs"]
mod maintenance_runs;
pub use library_work::ScanAdmission;
use maintenance_runs::RunTrigger;
pub use maintenance_runs::{JobRun, MaintenanceJob, MaintenanceRuns, RunNowError, RunResult};
#[path = "subtitle_work.rs"]
mod subtitle_work;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
// Old paths (PLAN.md shims): these moved to crate::background_work; job_manager
// and its tests still name them here.
#[cfg(test)]
use crate::background_work::ANALYSIS_ATTESTATION_GENERATION;
pub(crate) use crate::background_work::{
    analysis_request_generation, box_background_work, wake_fragment_analysis,
};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

#[cfg(test)]
use plurx_core::cluster::coordination::LeaseClaim;
use plurx_core::cluster::coordination::{ClusterJobAuthority, StoreCoordinator};
#[cfg(test)]
use plurx_core::domain::ArtworkAttempt;
use plurx_core::domain::{
    BookMetadataPatch, BookMetadataSource, Item, ItemKind, Library, LibraryKind, MediaFile,
    MetadataPatch, NewPretranscodeJob, PlaybackEvent, PretranscodeRequirements,
};
use plurx_core::error::StoreError;
use plurx_core::metadata::book::BookEnrichReport;
use plurx_core::metadata::genres::GenreBackfillReport;
use plurx_core::metadata::local::LocalArtReport;
use plurx_core::metadata::{self, AniListClient, EnrichReport, TmdbClient};
use plurx_core::scan::{self, PlacedFile, ScanProgress, ScanReport, TargetError, TargetedScan};
use plurx_core::store::fragment_index_fresh::FreshIndexFile;
use plurx_core::store::{
    cluster_fragment_index_blob_sha256, cluster_fragment_index_generation_key,
    cluster_fragment_index_key, encode_cluster_fragment_index_blob, keys, AnalysisRequest,
    ArtworkRepairFence, ClusterFragmentIndexArtifact, DvConversionCandidate, DvConversionMode,
    DvConversionQueueBatch, DvConversionState, DvRecoveryGuardState, NewAnalysisRequest,
    NewClusterFragmentIndexJob, PublicationStore, QueueDvConversionOutcome, SeriesHintOutcome,
    Store, SubtitleSourceStamp, DV_CONVERSION_QUEUE_BATCH_MAX, DV_ORIGINAL_KEPT_ANYWAY,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::job_lease::{acquire_cluster_job, ActiveJobLease};
use crate::schedule::{due_jobs, DueJob, GlobalSchedule};
use crate::transcode::{PretranscodeProduceOutcome, TranscodeManager};

use crate::analysis_progress::{dv_title_stage, AnalysisProgressSink};
use crate::clock::clock_ms;
use crate::copy_analysis::{LeaseEvent, LeaseEventSink, LeaseHeartbeat};
use crate::dv_disk::FilmMoves;
#[cfg(test)]
use crate::playback_viewer_demand::PlaybackViewerDemand;
#[cfg(test)]
use crate::vodserve::enqueue_copy_preparation_for_object_with_viewer;
use dv_visits::{DvRow, CONVERSION_REST, LEFTOVER_REST};

pub fn catalogue_mutations() -> &'static tokio::sync::Notify {
    static NOTIFY: OnceLock<tokio::sync::Notify> = OnceLock::new();
    NOTIFY.get_or_init(tokio::sync::Notify::new)
}

/// Catalogue writers emit one cheap edge; the reconciler coalesces all edges
/// for 30 seconds and the durable per-channel timestamp enforces the 15-minute
/// floor across process restarts.
fn notify_catalogue_mutation() {
    catalogue_mutations().notify_one();
}

const FRAGMENT_INDEX_VALIDATION_PAGE: u32 = 64;
const FRAGMENT_INDEX_VALIDATION_INTERVAL: Duration = Duration::from_secs(30);
static FRAGMENT_INDEX_VALIDATED: AtomicU64 = AtomicU64::new(0);
static FRAGMENT_INDEX_REFUSED: AtomicU64 = AtomicU64::new(0);
static FRAGMENT_INDEX_GONE: AtomicU64 = AtomicU64::new(0);

/// `plurx_analysis_completed_total{node}`: fragment-index requests this node
/// executed that reached their target (settlement marks a request `ready`
/// only once the target holds the index, so a cross-node execution counts
/// when delivery has hydrated the requester). Read from the Store's attempt
/// rows, settled since this process first looked; refreshed by the queue
/// pass at most every 30 s, so a scrape reads an atomic.
static ANALYSIS_COMPLETED: AtomicI64 = AtomicI64::new(0);
static ANALYSIS_COMPLETED_READ_MS: AtomicI64 = AtomicI64::new(0);
static ANALYSIS_COMPLETED_SINCE_MS: OnceLock<i64> = OnceLock::new();

pub fn analysis_completed_prometheus(node_id: &str) -> String {
    format!(
        "# HELP plurx_analysis_completed_total Fragment-index requests this node executed that reached their target, since this process started.\n\
         # TYPE plurx_analysis_completed_total counter\n\
         plurx_analysis_completed_total{{node=\"{}\"}} {}\n",
        node_id
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n"),
        ANALYSIS_COMPLETED.load(Ordering::Relaxed)
    )
}

pub fn fragment_index_validation_prometheus() -> String {
    format!(
        "# HELP plurx_index_validation_backfill_total Legacy fragment-index validation attempts by result.\n\
         # TYPE plurx_index_validation_backfill_total counter\n\
         plurx_index_validation_backfill_total{{result=\"validated\"}} {}\n\
         plurx_index_validation_backfill_total{{result=\"refused\"}} {}\n\
         plurx_index_validation_backfill_total{{result=\"gone\"}} {}\n",
        FRAGMENT_INDEX_VALIDATED.load(Ordering::Relaxed),
        FRAGMENT_INDEX_REFUSED.load(Ordering::Relaxed),
        FRAGMENT_INDEX_GONE.load(Ordering::Relaxed),
    )
}

/// What one page of the first-frame luminance backfill did with its rows.
#[derive(Debug, Default)]
struct FrameBackfillTally {
    observed: usize,
    absent: usize,
    refused: usize,
    fenced: usize,
    changed: usize,
    gone: usize,
    ineligible: usize,
}

impl FrameBackfillTally {
    /// Reads ffprobe completed, whatever the frame carried.
    fn read(&self) -> usize {
        self.observed + self.absent + self.fenced
    }
}

/// The Activity purpose of the unsignalled-transfer re-probe's frame reads.
const UNSIGNALLED_TRANSFER_PURPOSE: &str =
    "catalogue HDR re-probe of titles whose stream left the transfer unsignalled";

/// Frame reads one tick of that walk may start: each opens and decodes media.
const UNSIGNALLED_TRANSFER_READS_PER_TICK: usize = 16;

/// The Activity purpose of the HDR10+ first-frame walk's frame reads.
const HDR10PLUS_FRAME_PURPOSE: &str = "catalogue HDR10+ re-probe of titles catalogued plain HDR10";

/// Frame reads one tick of that walk may start: each opens and decodes media.
const HDR10PLUS_FRAME_READS_PER_TICK: usize = 16;

/// The Activity purpose of the authored-HDR10+ walk's frame reads.
const HDR10PLUS_AUTHORED_PURPOSE: &str =
    "catalogue HDR10+ check of Dolby Vision titles with an HDR10 base";

/// Frame reads one tick of that walk may start: each opens and decodes media.
const HDR10PLUS_AUTHORED_READS_PER_TICK: usize = 16;

/// Candidate pages one tick of that walk reads past titles it cannot read.
const HDR10PLUS_AUTHORED_PAGES_PER_TICK: usize = 8;

/// How long this node leaves a title whose first frame it could not read.
const HDR10PLUS_AUTHORED_BACK_OFF: Duration = Duration::from_secs(3600);

/// A title version the authored-HDR10+ check holds back: its id and the
/// size and mtime it was read at, so a replaced file is read again at once.
type AuthoredVersion = (i64, i64, i64);

/// What the authored-HDR10+ walk remembers between ticks. Node-local and
/// advisory: the store's candidate query is the truth. It belongs to the job
/// manager whose catalogue the ids come from, never to the process.
#[derive(Default)]
struct Hdr10PlusAuthoredWalk {
    /// Where the next tick resumes listing candidates. A tick that reaches
    /// the end starts over from the first id.
    cursor: AtomicI64,
    /// Titles held back after a read that gave no answer, and until when.
    held: std::sync::Mutex<HashMap<AuthoredVersion, Instant>>,
}

impl Hdr10PlusAuthoredWalk {
    /// Hold a title back from the check on this node.
    fn back_off(&self, version: AuthoredVersion) {
        let mut held = self
            .held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        held.retain(|_, until| *until > now);
        held.insert(version, now + HDR10PLUS_AUTHORED_BACK_OFF);
    }

    fn backing_off(&self, version: AuthoredVersion) -> bool {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&version)
            .is_some_and(|until| *until > Instant::now())
    }
}

fn authored_version(candidate: &plurx_core::store::MissingVideoCodecTag) -> AuthoredVersion {
    (candidate.id, candidate.size, candidate.mtime)
}

/// The Activity purpose of the Dolby Vision packet-sample walk's reads.
const DV_PACKET_SAMPLE_PURPOSE: &str = "catalogue Dolby Vision re-probe of record-less HEVC titles";

/// Rows one tick of that walk may read: each opens and decodes a first frame
/// and, when it carries an RPU, a bounded 16-packet sample. It also bounds the
/// promotions a tick can hand the Dolby Vision title and levels passes.
const DV_PACKET_SAMPLE_READS_PER_TICK: usize = 16;

/// Where a first-frame walk's cursor ends after a page whose every attempted
/// read was refused.
///
/// One refusal is a statement about one file. Several with no read beside
/// them could be a statement about the reader, so ffprobe is asked its own
/// self-check. If it passes, the refusals are verdicts on those files — a
/// corrupt title, a truncated download — and the cursor moves past them, so
/// a library whose last rows are unreadable still completes its walk instead
/// of re-reading them every tick. If it fails, the problem is this node's,
/// and the cursor holds at the row before the first refusal, keeping every
/// advance the page earned on its own facts before it.
async fn settle_refused_page<G, GFut>(
    walk: &'static str,
    tally: &FrameBackfillTally,
    walked: i64,
    before_first_refusal: i64,
    self_check: G,
) -> i64
where
    G: FnOnce() -> GFut,
    GFut: std::future::Future<Output = bool>,
{
    if tally.refused <= 1 || tally.read() > 0 {
        return walked;
    }
    if self_check().await {
        tracing::warn!(
            walk,
            refused = tally.refused,
            "every frame read in this page was refused and ffprobe passes its self-check; \
             those files keep their stored facts and the walk moves past them"
        );
        walked
    } else {
        tracing::warn!(
            walk,
            refused = tally.refused,
            "every frame read in this page was refused and ffprobe fails its own self-check; \
             holding the cursor until it passes"
        );
        before_first_refusal
    }
}

fn stored_luminance(probe_json: &str) -> plurx_core::domain::ProbeResult {
    serde_json::from_str::<serde_json::Value>(probe_json)
        .ok()
        .map(|document| plurx_core::scan::probe::parse_probe_json(&document))
        .unwrap_or_default()
}

/// Status of the most recent (or in-flight) scan for one library.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ScanStatus {
    pub running: bool,
    /// Durable waiting state "queued", or active "scanning" / "enriching".
    pub phase: Option<String>,
    /// Live counters while running (sampled from the scan's atomics).
    pub progress: Option<ProgressSnapshot>,
    pub last_scan: Option<ScanReport>,
    pub last_enrich: Option<EnrichReport>,
    /// Home libraries only: the local-artwork pass (frame grabs, adopted
    /// sidecar images, inherited folder posters) that stands in for a provider.
    pub last_local_art: Option<LocalArtReport>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub error: Option<String>,
}

/// What one enrichment pass produced. Exactly the two status fields a scan
/// records, so the single enrichment path can hand them back to a caller that
/// keeps a `ScanStatus` (the full scan) and to one that does not (a targeted
/// scan, the retry sweep, a per-item refresh) without either learning which
/// kind of provider ran.
#[derive(Clone, Debug, Default, Serialize)]
pub struct EnrichOutcome {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enrich: Option<EnrichReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_art: Option<LocalArtReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub books: Option<BookEnrichReport>,
}

impl EnrichOutcome {
    /// Put a provider outage into the scan's own problems.
    ///
    /// The enrichment report lives only in this node's memory, and a finished
    /// library's status is read back from the durable work row, which keeps
    /// the `ScanReport` alone — so a pass with TMDB unreachable used to finish
    /// as a clean scan with zero problems (LAB2-EVIDENCE-2026-10-11 §5). The
    /// one line per unreachable provider host is the part an operator must
    /// see; per-title detail stays in the enrichment report and the log.
    fn report_provider_outage(&self, scan: &mut ScanReport) {
        for line in self.enrich.iter().flat_map(|r| &r.provider_unavailable) {
            scan.errors += 1;
            scan.add_problem(line.clone());
        }
    }
}

/// Point-in-time view of a running scan's counters.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct ProgressSnapshot {
    pub found: usize,
    pub processed: usize,
    pub changed: usize,
}

impl ProgressSnapshot {
    fn sample(p: &ScanProgress) -> Self {
        use std::sync::atomic::Ordering::Relaxed;
        ProgressSnapshot {
            found: p.found.load(Relaxed),
            processed: p.processed.load(Relaxed),
            changed: p.changed.load(Relaxed),
        }
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Runs library scans (and metadata enrichment) off the request path, one at a
/// time per library. In Phase 4 this becomes a leader-scheduled cluster
/// singleton (ARCHITECTURE §2.2); the API surface here stays the same.
/// What asked for a scan. It is a label on a counter, but the distinction is
/// the point of having the counter: "plurx scanned 400 times today" says
/// nothing, while "398 of them were scheduled and 2 were targeted" says the
/// fast path is not being used and something upstream is not calling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanTrigger {
    /// A person pressed a button, or created or edited a library.
    Manual,
    /// The reconcile interval came round (P5).
    Scheduled,
    /// Scan-at-startup, covering what landed while the server was off.
    Startup,
    /// Another application said "index exactly this path".
    Targeted,
}

impl ScanTrigger {
    pub fn label(self) -> &'static str {
        match self {
            ScanTrigger::Manual => "manual",
            ScanTrigger::Scheduled => "scheduled",
            ScanTrigger::Startup => "startup",
            ScanTrigger::Targeted => "targeted",
        }
    }
}

/// Counters for the integration, exposed on `/metrics`.
///
/// Deliberately counters and not gauges: the question these answer is "is
/// the other application actually talking to us, and has it stopped?", and
/// only a monotonic count can distinguish "never" from "not since the last
/// restart" once it is graphed.
#[derive(Default, Debug)]
pub struct IntegrationMetrics {
    manual: AtomicU64,
    scheduled: AtomicU64,
    startup: AtomicU64,
    targeted: AtomicU64,
    notify_received: AtomicU64,
}

impl IntegrationMetrics {
    fn count_scan(&self, trigger: ScanTrigger) {
        self.count_for(trigger).fetch_add(1, Ordering::Relaxed);
    }

    /// Every inbound scan request that reached the handler, counted before
    /// the path is resolved — a request rejected for a path-mapping mistake
    /// still proves the other application reached plurx, which is the first
    /// thing anyone debugging this needs to know.
    pub fn count_notification(&self) {
        self.notify_received.fetch_add(1, Ordering::Relaxed);
    }

    /// `(trigger label, count)` pairs, plus notifications received.
    ///
    /// Every trigger is listed even at zero. A counter that only appears
    /// once it fires cannot express "this has never happened", which is the
    /// single most useful thing `plurx_scan_total{trigger="targeted"}` has
    /// to say.
    pub fn snapshot(&self) -> (Vec<(&'static str, u64)>, u64) {
        let counts = [
            ScanTrigger::Manual,
            ScanTrigger::Scheduled,
            ScanTrigger::Startup,
            ScanTrigger::Targeted,
        ]
        .into_iter()
        .map(|t| (t.label(), self.count_for(t).load(Ordering::Relaxed)))
        .collect();
        (counts, self.notify_received.load(Ordering::Relaxed))
    }

    fn count_for(&self, trigger: ScanTrigger) -> &AtomicU64 {
        match trigger {
            ScanTrigger::Manual => &self.manual,
            ScanTrigger::Scheduled => &self.scheduled,
            ScanTrigger::Startup => &self.startup,
            ScanTrigger::Targeted => &self.targeted,
        }
    }
}

pub struct JobManager {
    pub copy_analysis: Arc<crate::copy_analysis::CopyAnalysisRegistry>,
    store: Arc<dyn Store>,
    /// This node's applied settings view, for the background lanes' idle
    /// looks at their switches and tunables (A4). Every read before a claim,
    /// a cancel or a publication stays on `store`.
    applied: plurx_core::store::AppliedView,
    /// Durable source continuation root. Standalone test managers omit it.
    source_checkpoint_dir: Option<PathBuf>,
    source_identity: std::sync::RwLock<Option<crate::source_custody::SourceIdentity>>,
    /// Bounded, node-local repair previews. A plan ID is a lookup handle, not
    /// authority; every status/apply request authenticates its original admin.
    pub identity_repairs: identity_repair::IdentityRepairCache,
    coordinator: StoreCoordinator,
    /// Live "may this node run leader-singleton work?" authority. Held rather
    /// than sampled once, because committed membership moves under a running
    /// daemon: a learner may be promoted, and a voter may be removed.
    job_authority: Arc<dyn ClusterJobAuthority>,
    /// Existing membership evidence for analysis reconciliation. Hydration
    /// separately owns bounded peer calls and the stamped directory.
    reconciliation: Option<crate::cluster::Jobs>,
    peer_calls: Option<crate::cluster::calls::PeerTransport>,
    directory: Option<crate::cluster::Directory>,
    artwork_dir: PathBuf,
    scan_prune_percent: u8,
    /// Test-only provider override so the targeted-scan seam can be exercised
    /// through the real job manager without reaching the public TMDB API.
    #[cfg(test)]
    tmdb_base: Option<(String, String)>,
    statuses: Mutex<HashMap<i64, ScanStatus>>,
    /// Live counters for in-flight scans, sampled by `all_statuses`.
    live: Mutex<HashMap<i64, Arc<ScanProgress>>>,
    /// Coalesced hint for the local title worker after a durable viewer admission.
    #[cfg(target_os = "linux")]
    pub title_viewer_wake: tokio::sync::Notify,
    /// Wake durable library consumers promptly after local admission.
    library_wake: tokio::sync::Notify,
    /// Local completion signals for HTTP requests waiting on a scan receipt.
    scan_waiters: std::sync::Mutex<HashMap<String, library_work::ScanWaiters>>,
    library_readiness: crate::background_jobs::LibraryReadiness,
    /// Shared with TranscodeManager when attached; standalone managers have
    /// no other encoder pool. Foreground subtitles reserve one CPU thread.
    subtitle_admissions: std::sync::Mutex<crate::admission::Admissions>,
    metrics: Arc<IntegrationMetrics>,
    /// A pre-transcode pass is running. Not a mutex, because the answer wanted
    /// is "is one going" rather than "wait for it": a second pass would fight
    /// the first for the same slots, and queuing one behind an encode that
    /// takes hours is worse than skipping it.
    producing: std::sync::atomic::AtomicBool,
    /// A fragment-indexing pass is running on this node. Same shape and same
    /// reason as `producing`: the question is "is one going", not "wait".
    indexing: std::sync::atomic::AtomicBool,
    /// Queue execution is independent of discovery cadence. This guard keeps
    /// minute scheduler ticks from stacking drain loops on the same node.
    cluster_index_working: std::sync::atomic::AtomicBool,
    cluster_analysis_working: std::sync::atomic::AtomicBool,
    #[cfg(unix)]
    split_truehd_working: std::sync::atomic::AtomicBool,
    playback_chapter_admissions: std::sync::Mutex<BTreeSet<(i64, i64, i64)>>,
    background_upkeep_running: std::sync::atomic::AtomicBool,
    /// Permanent-media conversion is a bounded queue, but one slow disc may
    /// outlive many scheduler ticks. Keep exactly one local drain loop.
    dv_disk_working: std::sync::atomic::AtomicBool,
    /// The filesystems, as this node mounts them, that refused an exclusive
    /// rename, and when. Losing this costs one new check for each.
    dv_disk_refusing: std::sync::Mutex<HashMap<u64, Instant>>,
    hdr10plus_authored: Hdr10PlusAuthoredWalk,
    /// By file, the folder and its filesystem in which an empty file made the
    /// moves of a film that is still waiting.
    dv_disk_moving: std::sync::Mutex<HashMap<i64, (PathBuf, u64)>>,
    dv_disk_visits: dv_visits::DvVisits,
    #[cfg(test)]
    dv_disk_tick_finished: tokio::sync::Notify,
    /// Boot-time availability of the two pinned destructive-media tools.
    dv_disk_capabilities: crate::dv_disk::DvDiskCapabilities,
    /// The peer activity inventory (shared with `AppState`'s client, so one
    /// fan-out serves both) that carries each worker's engine digest.
    peer_activity: Option<Arc<dyn crate::background_jobs::analysis_reconcile::PeerEngines>>,
    /// Where the retired-engine reconciler resumes, and when it last ran.
    analysis_reconcile_cursor: tokio::sync::Mutex<String>,
    last_analysis_reconcile_ms: AtomicI64,
    /// High-frequency worker progress is deliberately node-local. Replicating
    /// every fragment would turn one long media read into sustained Raft load;
    /// the bounded peer Activity snapshot carries these rows to an ingress.
    analysis_progress: std::sync::Mutex<HashMap<(String, String), AnalysisProgress>>,
    analysis_progress_epoch: AtomicU64,
    analysis_metrics: Arc<AnalysisRuntimeMetrics>,
    /// Every progress row as it stood when its pass ended, so a test can see
    /// what a real pass wrote onto the row it no longer has.
    #[cfg(test)]
    finished_analysis_rows: std::sync::Mutex<Vec<AnalysisProgress>>,
    /// Which title the pass is on, for the activity feed.
    ///
    /// The flag above answers "may another pass start"; this answers "what is
    /// using the GPU, and why", which is the question an admin looking at a
    /// busy ffmpeg actually has. Without it the producer holds an encoder for
    /// up to six hours with no entry in the activity feed, no session in the
    /// UI and nothing to stop — `ps auxwww` on the box was the only way to
    /// find out, which is not an acceptable answer for someone's own server.
    now_producing: Mutex<Option<ProducingNow>>,
    /// Set to ask the running pass to stop after the title it is on.
    stop_producing: std::sync::atomic::AtomicBool,
    /// The title the pass is working on right now, cancelled by Activity's
    /// Skip: that title is abandoned and cancelled in the queue, and the pass
    /// moves on to its next claim. A fresh token per claim, so a Skip can
    /// never reach past the title it was pressed against.
    producing_title: std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>,
    /// Jobs this node proved it cannot currently read. Claim filtering keeps
    /// the refusal local: a peer with the same absolute path mounted may take
    /// the row immediately, while this process avoids reclaiming and burning
    /// the shared retry budget every scheduler tick.
    pretranscode_refusals: Mutex<HashMap<String, i64>>,
    /// Content jobs this node cannot currently read. These exclusions remain
    /// node-local so another voter can claim the row immediately.
    fragment_index_refusals: Mutex<HashMap<String, i64>>,
    /// Where the searches for a build and for a subtitle job to ask for a
    /// reader with stand on each full disk.
    fragment_reader_search: crate::background_jobs::ReaderSearch,
    pub(crate) subtitle_reader_search: crate::background_jobs::ReaderSearch,
    /// Copy-video identities this executor found it cannot emit for another
    /// node's fragment-index request, with when it found that. The claim
    /// leaves other nodes' rows naming one of them alone, so an idle node
    /// does not claim, refuse and requeue the same row on every pass; they
    /// expire after [`ANALYSIS_EXECUTOR_REFUSAL_TTL_MS`], so a capability
    /// this node gains (a conversion setting turned on) is noticed.
    analysis_executor_refusals: std::sync::Mutex<HashMap<String, i64>>,
    /// Logical fragment keys whose identity failed a shared read (§5.6):
    /// until the mark expires that identity is built in a pass of its own,
    /// and so is a lead that carries one. Keyed by the logical key, so a new
    /// engine or a replaced source starts unmarked. Node-local: whether to
    /// share a read is this node's execution choice, not a fact about the job.
    shared_pass_marks: Mutex<HashMap<String, i64>>,
    /// Per-node maintenance cadence for node-local cache bytes. Candidate
    /// generation is cluster-singleton and cannot maintain every worker disk.
    last_pretranscode_cache_sweep_ms: AtomicI64,
    /// Stable local cursor for the content-addressed index cache. Without a
    /// cursor each bounded pass would revisit the same legitimate head page.
    fragment_index_sweep_cursor: Mutex<Option<String>>,
    /// The subtitle-source store's own sweep cursor: `f<id>` of the last
    /// directory examined, or empty once a walk has wrapped.
    subtitle_source_sweep_cursor: Mutex<Option<String>>,
    /// The subtitle sidecar sweep's cursor: the last file id examined.
    subtitle_sidecar_sweep_cursor: Mutex<Option<i64>>,
    /// Where the oversized-copy drain's bounded scan resumes: the last queued
    /// copy row id it examined, or `None` once a scan has reached the end.
    /// Without it, more fitting rows than one tick examines would hide every
    /// oversized row behind them forever.
    oversized_copy_drain_cursor: Mutex<Option<String>>,
    /// The same for queued encoded rows.
    oversized_encoded_drain_cursor: Mutex<Option<String>>,
    /// Process-local discovery count shown in the Developer backfill item.
    subtitle_backfill_enqueued_process: AtomicU64,
    /// A genre-backfill pass is running. Same reasoning as `producing`: the
    /// question is "may another one start", not "wait for this one" — two
    /// passes would read the same cursor, fetch the same titles and double
    /// the request count for nothing.
    backfilling_genres: std::sync::atomic::AtomicBool,
    /// One artwork-retry batch at a time. The scheduler spawns this job so it
    /// cannot block scans or disk cleanup; this flag is the corresponding
    /// single-flight guarantee when a slow provider outlives its interval.
    retrying_artwork: std::sync::atomic::AtomicBool,
    /// One title logo pass at a time, for the same reason.
    fetching_title_logos: std::sync::atomic::AtomicBool,
    /// Maintenance jobs this process is running now. A run record from this
    /// node that is not here was left by a process that stopped.
    maintenance_running: Arc<std::sync::Mutex<std::collections::HashSet<MaintenanceJob>>>,
    /// EPUB parsing uses `spawn_blocking`, which cannot be cancelled by the
    /// artwork lease. Keep timed-out reads single-flight until the blocking
    /// worker itself exits so a slow mount cannot accumulate detached reads.
    book_cover_workers: metadata::book::CoverMaterializationWorkers,
    /// What the last genre-backfill pass did. Server-wide rather than per
    /// library because the backfill is: it walks item ids, not libraries.
    /// Surfaced on the settings page, which is where an operator armed it.
    last_genre_backfill: Mutex<Option<GenreBackfillReport>>,
}

/// The title a producer pass is working on, and why it chose it.
#[derive(Clone, Debug, Serialize)]
pub struct ProducingNow {
    pub title: String,
    /// One of [`crate::produce::REASON_IN_PROGRESS`] and friends — the rail
    /// this candidate came off. "Why is it encoding *that*" is half the
    /// question, and the answer is never obvious from the filename.
    pub reason: String,
    /// 1-based position within this pass, and how many it means to attempt.
    pub index: usize,
    pub total: usize,
}

const MAX_ANALYSIS_PROGRESS: usize = 64;

#[derive(Clone, Debug, Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct AnalysisProgress {
    pub job_id: String,
    /// Explicit correlation; legacy job_id may be an artifact key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub durable_job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub durable_fence: Option<i64>,
    pub file_id: i64,
    pub item_id: i64,
    pub title: String,
    pub component: String,
    pub stage: String,
    pub bytes_read: u64,
    pub total_bytes: u64,
    pub media_ms_examined: i64,
    pub total_media_ms: i64,
    pub fragments_indexed: usize,
    /// PGS tracks the pass is also keeping for the subtitle-source store;
    /// zero when it is not riding along. Defaulted for a peer that predates
    /// the field.
    #[serde(default)]
    pub pgs_tracks: usize,
    /// Text tracks (including styled text) this subtitle-source pass maps.
    #[serde(default)]
    pub text_tracks: usize,
    /// Bytes the ride-along has written so far.
    #[serde(default)]
    pub pgs_bytes_written: u64,
    /// How many copy identities this row's pass builds from one read of the
    /// source; zero for a pass that builds one. A shared read occupies one
    /// background slot for several rows, and this is what says so.
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub shared_read_identities: usize,
    /// Whether this pass is also observing the file's copy index from the
    /// same read, and the rows it has observed so far. Absent for a pass that
    /// is not, and from a peer that predates the fields.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub copy_index_riding: bool,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub copy_index_rows: usize,
    /// Whether that observation was abandoned. The pass and its index go on;
    /// the title's copy index is then built on demand.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub copy_index_abandoned: bool,
    pub started_at_ms: i64,
    pub updated_at_ms: i64,
    pub elapsed_ms: i64,
    pub throughput_bps: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eta_ms: Option<i64>,
    #[serde(skip)]
    registry_epoch: u64,
    /// The first byte count this attempt reported, and when. A resumed
    /// whole-file attestation reports its resume offset first. An earlier
    /// attempt read those bytes, so this attempt's rate is measured from here.
    #[serde(skip)]
    rate_origin: Option<(u64, i64)>,
}

/// This attempt's read rate and the time left at that rate. The rate counts
/// only bytes read since `origin`. Before the first report, `origin` is
/// `(0, started_at_ms)`.
fn analysis_rate(
    bytes_read: u64,
    total_bytes: u64,
    origin: (u64, i64),
    now_ms: i64,
) -> (u64, Option<i64>) {
    let (origin_bytes, origin_ms) = origin;
    let rate_ms = u64::try_from(now_ms.saturating_sub(origin_ms)).unwrap_or(0);
    let throughput_bps = if rate_ms > 0 {
        bytes_read
            .saturating_sub(origin_bytes)
            .saturating_mul(1_000)
            .saturating_div(rate_ms)
    } else {
        0
    };
    let eta_ms = (bytes_read > 0 && total_bytes > bytes_read && throughput_bps > 0).then(|| {
        total_bytes
            .saturating_sub(bytes_read)
            .saturating_mul(1_000)
            .saturating_div(throughput_bps)
            .min(i64::MAX as u64) as i64
    });
    (throughput_bps, eta_ms)
}

/// An outcome that is the pass's, not the identity's: the child failed, the
/// pass ran out of budget, or something transient. A shared pass that ends
/// this way says nothing about what each identity would do alone.
fn failed_as_a_pass(outcome: &crate::fragindex::IndexOutcome) -> bool {
    use plurx_core::content_analysis::IndexFailureCode;
    matches!(outcome, crate::fragindex::IndexOutcome::Failed(failure)
    if failure.transient_allowlisted
        || matches!(
            failure.code,
            IndexFailureCode::IndexProcessFailed | IndexFailureCode::IndexBudgetExceeded
        ))
}

/// [`failed_as_a_pass`], less the transient: those retry on their own turn.
fn failed_as_a_shared_pass(outcome: &crate::fragindex::IndexOutcome) -> bool {
    failed_as_a_pass(outcome)
        && !matches!(outcome, crate::fragindex::IndexOutcome::Failed(failure) if failure.transient_allowlisted)
}

fn is_zero_usize(value: &usize) -> bool {
    *value == 0
}

#[cfg(any(test, feature = "test-support"))]
impl AnalysisProgress {
    pub fn test_row(job_id: &str, title: &str) -> Self {
        Self {
            job_id: job_id.to_owned(),
            durable_job_id: None,
            durable_fence: None,
            file_id: 1,
            item_id: 1,
            title: title.to_owned(),
            component: "fragment_index".to_owned(),
            stage: "fragment_index".to_owned(),
            bytes_read: 1,
            total_bytes: 2,
            media_ms_examined: 1,
            total_media_ms: 2,
            fragments_indexed: 1,
            pgs_tracks: 0,
            text_tracks: 0,
            pgs_bytes_written: 0,
            shared_read_identities: 0,
            copy_index_riding: false,
            copy_index_rows: 0,
            copy_index_abandoned: false,
            started_at_ms: 1,
            updated_at_ms: 1,
            elapsed_ms: 1,
            throughput_bps: 1,
            eta_ms: Some(1),
            registry_epoch: 0,
            rate_origin: None,
        }
    }
}

#[cfg(test)]
#[path = "state/analysis_rate_tests.rs"]
mod analysis_rate_tests;

const ANALYSIS_STAGES: [&str; 7] = [
    "probing",
    "fragment_index",
    "subtitle_source",
    "fingerprints",
    "marker_correlation",
    "persisting",
    "verifying",
];
const ANALYSIS_BYTES_BOUNDS: [u64; 8] = [
    1 << 20,
    8 << 20,
    32 << 20,
    128 << 20,
    512 << 20,
    1 << 30,
    4 << 30,
    16 << 30,
];
const ANALYSIS_SECONDS_BOUNDS: [u64; 8] = [1, 5, 15, 30, 60, 300, 900, 1_800];
const ANALYSIS_THROUGHPUT_BOUNDS: [u64; 8] = [
    128 << 10,
    512 << 10,
    1 << 20,
    4 << 20,
    16 << 20,
    64 << 20,
    256 << 20,
    1 << 30,
];

struct AnalysisHistogram {
    buckets: [AtomicU64; 9],
    count: AtomicU64,
    sum: AtomicU64,
}

impl Default for AnalysisHistogram {
    fn default() -> Self {
        Self {
            buckets: std::array::from_fn(|_| AtomicU64::new(0)),
            count: AtomicU64::new(0),
            sum: AtomicU64::new(0),
        }
    }
}

impl AnalysisHistogram {
    fn record(&self, value: u64, bounds: &[u64; 8]) {
        let slot = bounds
            .iter()
            .position(|bound| value <= *bound)
            .unwrap_or(bounds.len());
        self.buckets[slot].fetch_add(1, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
        self.sum.fetch_add(value, Ordering::Relaxed);
    }

    fn render(&self, out: &mut String, name: &str, help: &str, bounds: &[u64; 8]) {
        out.push_str(&format!("# HELP {name} {help}\n# TYPE {name} histogram\n"));
        let mut cumulative = 0;
        for (slot, bound) in bounds.iter().enumerate() {
            cumulative += self.buckets[slot].load(Ordering::Relaxed);
            out.push_str(&format!("{name}_bucket{{le=\"{bound}\"}} {cumulative}\n"));
        }
        cumulative += self.buckets[bounds.len()].load(Ordering::Relaxed);
        out.push_str(&format!(
            "{name}_bucket{{le=\"+Inf\"}} {cumulative}\n{name}_sum {}\n{name}_count {}\n",
            self.sum.load(Ordering::Relaxed),
            self.count.load(Ordering::Relaxed),
        ));
    }
}

const LEASE_EVENTS: [&str; 5] = [
    "renewed",
    "renew_failed",
    "lost",
    "expired",
    "outcome_write_lost",
];

#[derive(Default)]
pub struct AnalysisRuntimeMetrics {
    current_by_stage: [AtomicU64; ANALYSIS_STAGES.len()],
    bytes: AnalysisHistogram,
    media_seconds: AnalysisHistogram,
    wall_seconds: AnalysisHistogram,
    throughput: AnalysisHistogram,
    publications: [[AtomicU64; 2]; 2],
    correlations: [AtomicU64; 3],
    leases: [AtomicU64; LEASE_EVENTS.len()],
}

impl LeaseEventSink for AnalysisRuntimeMetrics {
    fn lease_event(&self, event: LeaseEvent) {
        let slot = match event {
            LeaseEvent::Renewed => 0,
            LeaseEvent::RenewFailed => 1,
            LeaseEvent::Lost => 2,
            LeaseEvent::Expired => 3,
            LeaseEvent::OutcomeWriteLost => 4,
        };
        self.leases[slot].fetch_add(1, Ordering::Relaxed);
    }
}

impl AnalysisRuntimeMetrics {
    fn stage_index(stage: &str) -> usize {
        let normalized = match stage {
            "source_probe" => "probing",
            "hashing" => "fingerprints",
            "staged" | "publishing" => "verifying",
            // A title job is source-probe lane work for its whole life.
            other if dv_title_stage::ALL.contains(&other) => "probing",
            other => other,
        };
        ANALYSIS_STAGES
            .iter()
            .position(|candidate| *candidate == normalized)
            .unwrap_or(ANALYSIS_STAGES.len() - 1)
    }

    fn start(&self, stage: &str) {
        self.current_by_stage[Self::stage_index(stage)].fetch_add(1, Ordering::Relaxed);
    }

    fn transition(&self, from: &str, to: &str) {
        let from = Self::stage_index(from);
        let to = Self::stage_index(to);
        if from != to {
            self.current_by_stage[from].fetch_sub(1, Ordering::Relaxed);
            self.current_by_stage[to].fetch_add(1, Ordering::Relaxed);
        }
    }

    fn finish(&self, progress: &AnalysisProgress) {
        self.current_by_stage[Self::stage_index(&progress.stage)].fetch_sub(1, Ordering::Relaxed);
        let wall_seconds = u64::try_from(clock_ms().saturating_sub(progress.started_at_ms))
            .unwrap_or_default()
            / 1_000;
        let media_seconds =
            u64::try_from(progress.media_ms_examined.max(0)).unwrap_or_default() / 1_000;
        let throughput = progress
            .bytes_read
            .checked_div(wall_seconds)
            .unwrap_or(progress.bytes_read);
        self.wall_seconds
            .record(wall_seconds, &ANALYSIS_SECONDS_BOUNDS);
        // A stage-only row (a Dolby Vision title job) measures no bytes or
        // media time; a zero sample would read as work that read nothing.
        if progress.total_bytes == 0 && progress.bytes_read == 0 {
            return;
        }
        self.bytes
            .record(progress.bytes_read, &ANALYSIS_BYTES_BOUNDS);
        self.media_seconds
            .record(media_seconds, &ANALYSIS_SECONDS_BOUNDS);
        self.throughput
            .record(throughput, &ANALYSIS_THROUGHPUT_BOUNDS);
    }

    fn discard(&self, progress: &AnalysisProgress) {
        self.current_by_stage[Self::stage_index(&progress.stage)].fetch_sub(1, Ordering::Relaxed);
    }

    fn publication(&self, component: &str, replacement: bool) {
        let component = usize::from(component == "skip_markers");
        self.publications[component][usize::from(replacement)].fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    fn lease_count(&self, event: LeaseEvent) -> u64 {
        let slot = match event {
            LeaseEvent::Renewed => 0,
            LeaseEvent::RenewFailed => 1,
            LeaseEvent::Lost => 2,
            LeaseEvent::Expired => 3,
            LeaseEvent::OutcomeWriteLost => 4,
        };
        self.leases[slot].load(Ordering::Relaxed)
    }

    pub fn prometheus(&self, owner_node: &str) -> String {
        let owner_node = owner_node
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
        let mut out = String::new();
        self.bytes.render(
            &mut out,
            "plurx_analysis_indexing_bytes",
            "Bytes read by completed analysis work.",
            &ANALYSIS_BYTES_BOUNDS,
        );
        self.media_seconds.render(
            &mut out,
            "plurx_analysis_media_seconds",
            "Media time examined by completed analysis work.",
            &ANALYSIS_SECONDS_BOUNDS,
        );
        self.wall_seconds.render(
            &mut out,
            "plurx_analysis_wall_seconds",
            "Wall time consumed by completed analysis work.",
            &ANALYSIS_SECONDS_BOUNDS,
        );
        self.throughput.render(
            &mut out,
            "plurx_analysis_throughput_bytes_per_second",
            "Read throughput of completed analysis work.",
            &ANALYSIS_THROUGHPUT_BOUNDS,
        );
        out.push_str(
            "# HELP plurx_analysis_current_jobs Current node-local analysis work by stage and owner.\n\
             # TYPE plurx_analysis_current_jobs gauge\n",
        );
        for (stage, value) in ANALYSIS_STAGES.iter().zip(&self.current_by_stage) {
            out.push_str(&format!(
                "plurx_analysis_current_jobs{{stage=\"{stage}\",owner_node=\"{owner_node}\"}} {}\n",
                value.load(Ordering::Relaxed)
            ));
        }
        out.push_str(
            "# HELP plurx_analysis_artifact_publications_total Validated analysis artifact publications and replacements.\n\
             # TYPE plurx_analysis_artifact_publications_total counter\n",
        );
        for (component_index, component) in ["fragment_index", "skip_markers"].iter().enumerate() {
            let version = if component_index == 0 {
                plurx_core::segplan::SEGPLAN_VERSION.to_string()
            } else {
                crate::chapter_markers::CHAPTER_ANNOTATION_VERSION.to_owned()
            };
            for (operation_index, operation) in ["publication", "replacement"].iter().enumerate() {
                out.push_str(&format!(
                    "plurx_analysis_artifact_publications_total{{component=\"{component}\",operation=\"{operation}\",version=\"{version}\"}} {}\n",
                    self.publications[component_index][operation_index].load(Ordering::Relaxed)
                ));
            }
        }
        out.push_str(
            "# HELP plurx_analysis_correlation_total Series marker-correlation outcomes.\n\
             # TYPE plurx_analysis_correlation_total counter\n",
        );
        for (outcome, value) in ["candidate", "accepted", "rejected_ambiguous"]
            .iter()
            .zip(&self.correlations)
        {
            out.push_str(&format!(
                "plurx_analysis_correlation_total{{outcome=\"{outcome}\"}} {}\n",
                value.load(Ordering::Relaxed)
            ));
        }
        out.push_str(
            "# HELP plurx_analysis_lease_total Analysis queue lease heartbeat and outcome-write events on this process since it started.\n\
             # TYPE plurx_analysis_lease_total counter\n",
        );
        for (event, value) in LEASE_EVENTS.iter().zip(&self.leases) {
            out.push_str(&format!(
                "plurx_analysis_lease_total{{event=\"{event}\"}} {}\n",
                value.load(Ordering::Relaxed)
            ));
        }
        out
    }
}

pub(crate) struct AnalysisProgressGuard {
    jobs: Arc<JobManager>,
    job_id: String,
    target_node_id: String,
    registry_epoch: u64,
}

impl AnalysisProgressGuard {
    pub(crate) fn stage(&self, stage: &str) {
        let mut rows = self
            .jobs
            .analysis_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(row) = rows.get_mut(&(self.job_id.clone(), self.target_node_id.clone())) {
            if row.registry_epoch == self.registry_epoch {
                self.jobs.analysis_metrics.transition(&row.stage, stage);
                row.stage = stage.into();
                row.updated_at_ms = clock_ms();
                row.elapsed_ms = row.updated_at_ms.saturating_sub(row.started_at_ms).max(0);
            }
        }
    }

    /// Mark the row as freshly observed without changing its stage: the
    /// owner is still running the stage it last reported. Readers drop a row
    /// whose `updated_at_ms` has gone stale.
    pub(crate) fn keep_fresh(&self) {
        let mut rows = self
            .jobs
            .analysis_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(row) = rows.get_mut(&(self.job_id.clone(), self.target_node_id.clone())) {
            if row.registry_epoch == self.registry_epoch {
                row.updated_at_ms = clock_ms();
                row.elapsed_ms = row.updated_at_ms.saturating_sub(row.started_at_ms).max(0);
            }
        }
    }

    fn attach_attempt(&self, token: &plurx_core::store::background_jobs::JobToken) {
        let mut rows = self
            .jobs
            .analysis_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(row) = rows.get_mut(&(self.job_id.clone(), self.target_node_id.clone())) {
            if row.registry_epoch == self.registry_epoch {
                row.durable_job_id = Some(token.job_id.clone());
                row.durable_fence = Some(token.fence);
            }
        }
    }
}

impl AnalysisProgressSink for AnalysisProgressGuard {
    fn stage(&self, stage: &str) {
        AnalysisProgressGuard::stage(self, stage);
    }

    fn keep_fresh(&self) {
        AnalysisProgressGuard::keep_fresh(self);
    }
}

impl Drop for AnalysisProgressGuard {
    fn drop(&mut self) {
        self.jobs
            .remove_analysis_progress(&self.job_id, &self.target_node_id, self.registry_epoch);
    }
}

/// Clears [`JobManager::backfilling_genres`] however the pass ends, panic
/// included. A flag left set by an early return is a job that never runs
/// again until the process restarts, and this one has no interval to make
/// that visible.
struct GenreBackfillGuard(Arc<JobManager>);

impl Drop for GenreBackfillGuard {
    fn drop(&mut self) {
        self.0.backfilling_genres.store(false, Ordering::Relaxed);
    }
}

/// Clears [`JobManager::retrying_artwork`] however a spawned retry pass ends.
struct ArtworkRetryGuard(Arc<JobManager>);

impl Drop for ArtworkRetryGuard {
    fn drop(&mut self) {
        self.0.retrying_artwork.store(false, Ordering::Relaxed);
    }
}

/// Clears [`JobManager::fetching_title_logos`] however the pass ends.
struct TitleLogoGuard(Arc<JobManager>);

impl Drop for TitleLogoGuard {
    fn drop(&mut self) {
        self.0.fetching_title_logos.store(false, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct ArtworkSweepResult {
    repaired: usize,
    #[cfg(test)]
    claimed_ids: Vec<i64>,
}

/// Ceiling on one indexing pass. Small so a backfill shares the node with
/// foreground playback instead of trying to drain the whole library at once.
const INDEX_MAX_PER_PASS: usize = 4;
/// Files one pass will even look at. Gone and non-copy-capable files cost no
/// attempt, so without this a library of them would be queried whole every
/// pass for the life of the server.
const INDEX_MAX_EXAMINED_PER_PASS: usize = 200;
/// Stop *starting* new files after this much wall time. A file already in
/// flight owns its independently bounded budget below.
const INDEX_WINDOW: std::time::Duration = std::time::Duration::from_secs(120);
/// Short files retain the original ceiling. Long remuxes need a duration-sized
/// allowance: indexing is a complete video-bitstream pass, and a measured
/// 14x Dolby Vision copy on media1 needs about nine minutes for a two-hour film.
const INDEX_FILE_BUDGET_FLOOR_SECS: u64 = 90;
const INDEX_FILE_BUDGET_CEILING_SECS: u64 = 30 * 60;
const INDEX_EXPECTED_MIN_SPEED: u64 = 8;
const INDEX_FILE_HEADROOM_SECS: u64 = 30;
/// The slowest whole-file read rate a first attempt plans for. A duration-only
/// budget assumes the read keeps up with eight times real time, which a
/// 50-90 Mb/s remux on a network mount does not: lab5 measured 33-40 MB/s and
/// killed every 70-80 GB remux it tried at 40-64%. 24 MiB/s leaves a margin
/// under the slowest disk rate measured there, so a healthy first read is not
/// cut off at the very end.
const INDEX_EXPECTED_MIN_READ_BYTES_PER_SEC: u64 = 24 * 1024 * 1024;
/// The slowest rate a by-size budget will plan for, however slow this node's
/// measured reads have been: below it the 6-hour ceiling governs anyway.
const INDEX_PLANNED_READ_FLOOR_BYTES_PER_SEC: u64 = 1024 * 1024;
/// The rate a first attempt plans its by-size budget for: the expected
/// minimum, or three quarters of what this node has measured if that is lower.
fn planned_index_read_rate() -> u64 {
    planned_index_read_rate_from(crate::fragindex::measured_index_read_rate())
}

fn planned_index_read_rate_from(measured: u64) -> u64 {
    if measured == 0 {
        return INDEX_EXPECTED_MIN_READ_BYTES_PER_SEC;
    }
    (measured / 4 * 3).clamp(
        INDEX_PLANNED_READ_FLOOR_BYTES_PER_SEC,
        INDEX_EXPECTED_MIN_READ_BYTES_PER_SEC,
    )
}
/// The ceiling a budget derived from the file's size or from a measured read
/// may reach. The 30-minute ceiling is a guess about time; these budgets are
/// derived from what the file and this node actually are, and both local and
/// queued passes yield to viewers, so a long one costs playback nothing.
const INDEX_MEASURED_BUDGET_CEILING_SECS: u64 = 6 * 60 * 60;

/// The wall-clock budget for one whole-file index read.
///
/// Three bounds, the largest wins: the film's length read at eight times real
/// time (capped at 30 minutes, as before); the file's size read at the slowest
/// rate a network mount is expected to sustain, or this node's measured rate
/// when that is slower (`planned_index_read_rate`); and, after an attempt that ran
/// out of budget, what that attempt measured. The last two are capped
/// separately and higher, because they are derived from this file and this
/// node rather than guessed.
fn index_file_budget(
    duration_ms: Option<i64>,
    size_bytes: i64,
    previous: Option<&plurx_core::segplan::FragmentIndexOutcome>,
) -> Duration {
    index_file_budget_at(duration_ms, size_bytes, previous, planned_index_read_rate())
}

fn index_file_budget_at(
    duration_ms: Option<i64>,
    size_bytes: i64,
    previous: Option<&plurx_core::segplan::FragmentIndexOutcome>,
    read_bytes_per_sec: u64,
) -> Duration {
    let film_secs = duration_ms
        .filter(|milliseconds| *milliseconds > 0)
        .map_or(0, |milliseconds| (milliseconds as u64).div_ceil(1_000));
    let estimated = film_secs
        .div_ceil(INDEX_EXPECTED_MIN_SPEED)
        .saturating_add(INDEX_FILE_HEADROOM_SECS)
        .clamp(INDEX_FILE_BUDGET_FLOOR_SECS, INDEX_FILE_BUDGET_CEILING_SECS);
    let by_size = u64::try_from(size_bytes.max(0))
        .unwrap_or(0)
        .div_ceil(read_bytes_per_sec.max(1))
        .saturating_add(INDEX_FILE_HEADROOM_SECS)
        .min(INDEX_MEASURED_BUDGET_CEILING_SECS);
    let measured = previous
        .filter(|outcome| {
            outcome.typed_code
                == Some(plurx_core::content_analysis::IndexFailureCode::IndexBudgetExceeded)
        })
        .and_then(|outcome| outcome.diagnostic.as_ref())
        .and_then(|diagnostic| measured_index_budget_secs(duration_ms, diagnostic))
        .unwrap_or(0);
    Duration::from_secs(estimated.max(by_size).max(measured))
}

/// What an attempt that ran out of budget measured: the time it would have
/// needed for the whole film at the rate it actually read, plus a quarter.
///
/// Budget failures report their elapsed time and the coverage they reached.
fn measured_index_budget_secs(
    duration_ms: Option<i64>,
    diagnostic: &plurx_core::content_analysis::IndexDiagnostic,
) -> Option<u64> {
    let elapsed = u128::from(diagnostic.elapsed_ms.filter(|value| *value > 0)?);
    let covered = u128::try_from(diagnostic.covered_ms.filter(|value| *value > 0)?).ok()?;
    let expected = diagnostic
        .expected_ms
        .or(duration_ms)
        .filter(|value| *value > 0)
        .and_then(|value| u128::try_from(value).ok())?;
    let needed_ms = elapsed
        .saturating_mul(expected.max(covered))
        .checked_div(covered)?
        .saturating_mul(5)
        / 4;
    let secs = u64::try_from(needed_ms.div_ceil(1_000)).unwrap_or(u64::MAX);
    Some(
        secs.saturating_add(INDEX_FILE_HEADROOM_SECS)
            .min(INDEX_MEASURED_BUDGET_CEILING_SECS),
    )
}

/// One file's discovery: what [`JobManager::discover_file_index_work`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileIndexDiscovery {
    /// Gone, or not copy-capable: costs no share of [`INDEX_MAX_PER_PASS`].
    NotCopyable,
    /// Copy-capable with every identity indexed. Counts toward
    /// [`INDEX_MAX_PER_PASS`] as it always has: the rate is the owner's
    /// call (docs/streaming/QUEUE-REPAIR-VERIFICATION-PROMPT.md §7).
    Indexed,
    /// It lacked its census or an identity, and the queue now holds a
    /// request for each; `new` of them were not already queued.
    Requested { new: usize },
    /// A read or a queue write failed. Counts toward the pass; the backlog
    /// walk looks again.
    Retry,
    /// The shared queue refused for capacity: end the pass.
    QueueFull,
}

/// The shared queue turned a background request away for capacity.
fn queue_refused(error: &plurx_core::error::StoreError) -> bool {
    use plurx_core::error::{AnalysisAdmissionRefusal, StoreError};
    matches!(
        error,
        StoreError::AnalysisAdmission(
            AnalysisAdmissionRefusal::QueueFull | AnalysisAdmissionRefusal::BacklogFull
        )
    )
}

/// One file for a discovery pass: its id, its path, and the fresh row to
/// settle once examined (`None` for a round-robin backlog entry).
type DiscoveryEntry = (i64, PathBuf, Option<FreshIndexFile>);

/// The discovery order: the files a scan published that discovery has not
/// examined since (any node's scan, oldest first), then `ordered` (the
/// round-robin backlog from the cursor). Only files a library still lists are
/// returned, each once; a fresh entry carries the row to settle, and the
/// backlog entries (`None`) are the only ones that advance the cursor. Fresh
/// rows no listing names come back separately.
fn fresh_first(
    ordered: Vec<(i64, PathBuf)>,
    fresh: &[FreshIndexFile],
) -> (Vec<DiscoveryEntry>, Vec<FreshIndexFile>) {
    let wanted: HashSet<i64> = fresh.iter().map(|row| row.file_id).collect();
    let mut found = HashMap::new();
    let mut backlog = Vec::new();
    for (file_id, path) in ordered {
        if wanted.contains(&file_id) {
            found.insert(file_id, path);
        } else {
            backlog.push((file_id, path, None));
        }
    }
    let mut paths = Vec::with_capacity(found.len() + backlog.len());
    let mut unlisted = Vec::new();
    for row in fresh {
        match found.remove(&row.file_id) {
            Some(path) => paths.push((row.file_id, path, Some(*row))),
            None => unlisted.push(*row),
        }
    }
    paths.extend(backlog);
    (paths, unlisted)
}

fn ordered_index_paths(mut paths: Vec<(i64, PathBuf)>, cursor: Option<i64>) -> Vec<(i64, PathBuf)> {
    paths.sort_unstable_by_key(|(file_id, _)| *file_id);
    let split = cursor.map_or(0, |cursor| {
        paths.partition_point(|(file_id, _)| *file_id <= cursor)
    });
    paths.rotate_left(split);
    paths
}

fn ordered_cluster_index_paths(
    paths: Vec<(i64, PathBuf)>,
    cursor: Option<i64>,
    node_id: &str,
) -> Vec<(i64, PathBuf)> {
    let mut paths = ordered_index_paths(paths, cursor);
    if cursor.is_none() && !paths.is_empty() {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for byte in node_id.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let offset = usize::try_from(hash % paths.len() as u64).unwrap_or(0);
        paths.rotate_left(offset);
    }
    paths
}

fn setting_enabled(value: Option<String>) -> bool {
    plurx_core::store::stored_switch(value.as_deref(), false)
}

/// The settings [`AnalysisRetryPolicy::from_settings`] reads.
const ANALYSIS_RETRY_KEYS: [&str; 4] = [
    keys::ANALYSIS_LEASE_SECS,
    keys::ANALYSIS_BACKOFF_BASE_SECS,
    keys::ANALYSIS_BACKOFF_MAX_SECS,
    keys::ANALYSIS_MAX_ATTEMPTS,
];

/// [`JobManager::analysis_retry_policy`] from the applied settings view, for
/// the copy-observation pass the fragments lane starts every tick (A4):
/// tunables (lease, renewal and backoff lengths), never a guard on a write.
/// Its own keys only, so a settings write elsewhere costs a keyed local read
/// and not a reload of the table.
async fn lane_analysis_retry_policy(
    applied: &plurx_core::store::AppliedView,
) -> AnalysisRetryPolicy {
    let settings = applied
        .setting_values(&ANALYSIS_RETRY_KEYS)
        .await
        .unwrap_or_default();
    AnalysisRetryPolicy::from_settings(&settings)
}

/// [`JobManager::subtitle_source_queue_enabled`] from the applied settings
/// view, for the subtitle lane's look between passes (A4). An unreadable
/// view closes the lane for the tick, as an unreadable Store did.
pub(crate) async fn lane_subtitle_source_queue_enabled(
    applied: &plurx_core::store::AppliedView,
) -> bool {
    applied
        .setting(keys::SUBTITLE_CLUSTER_SOURCES)
        .await
        .ok()
        .is_some_and(setting_enabled)
}

/// The preparation lanes the settings open (the speculative discovery
/// schedule and the `vod.output_preparation` Developer switch), from the
/// applied settings view, and whether the output switch was actually read.
/// A read error is not "off": the output lane stays closed for this tick
/// (nothing is claimed under a switch nobody read) and the caller must not
/// drain on it.
///
/// Both lanes' settings in one read of the view (A4): which lanes open is
/// decided again every tick, and nothing is claimed, cancelled or published
/// on this answer alone (the claim and the drain read the Store). An
/// unreadable view closes both lanes for the tick, as an unreadable cadence
/// read did.
async fn read_preparation_lanes(
    applied: &plurx_core::store::AppliedView,
) -> (crate::background_jobs::PreparationLanes, bool) {
    /// One warning per run of failures, debug for the rest of the run.
    static OUTPUT_SWITCH_UNREADABLE: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    let read = applied
        .setting_pair(keys::JOB_CACHE_PRODUCE_MINS, keys::VOD_OUTPUT_PREPARATION)
        .await;
    let speculative = read.as_ref().is_ok_and(|(minutes, _)| {
        minutes
            .as_deref()
            .and_then(|value| value.trim().parse::<i64>().ok())
            .unwrap_or(0)
            > 0
    });
    let (output, read) = match read.map(|(_, output)| output) {
        Ok(value) => {
            OUTPUT_SWITCH_UNREADABLE.store(false, Ordering::Relaxed);
            (
                crate::vodserve::OutputPreparation::parse(value.as_deref()),
                true,
            )
        }
        Err(error) => {
            if OUTPUT_SWITCH_UNREADABLE.swap(true, Ordering::Relaxed) {
                tracing::debug!(%error, "output preparation switch still unreadable; lane and drain skipped");
            } else {
                tracing::warn!(%error, "could not read the output preparation switch; its lane and drain are skipped until it reads");
            }
            (crate::vodserve::OutputPreparation::Off, false)
        }
    };
    (
        crate::background_jobs::PreparationLanes {
            speculative,
            output,
        },
        read,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AnalysisRetryPolicy {
    lease_ms: i64,
    backoff_base_ms: i64,
    backoff_max_ms: i64,
    max_attempts: u32,
}

/// What a shared read's pass has still to publish for the lead's siblings.
struct SiblingPublication<'a> {
    lead: &'a plurx_core::store::ClusterFragmentIndexJob,
    worker: &'a ClusterFragmentIndexWorker,
    admission: &'a crate::fragment_admission::FragmentAdmission,
    file: &'a MediaFile,
    attested: &'a crate::fragment_index_cluster::AttestedSource,
    node_id: &'a str,
    excluded: Vec<String>,
    built: std::collections::VecDeque<(
        String,
        plurx_core::transcode::CopyVideoOptions,
        crate::fragindex::IndexOutcome,
    )>,
}

/// A sibling claimed under a fence of its own, and the index built for it.
struct ClaimedSibling {
    job: plurx_core::store::ClusterFragmentIndexJob,
    active: crate::background_jobs::ActiveBackgroundJob,
    video: plurx_core::transcode::CopyVideoOptions,
    outcome: crate::fragindex::IndexOutcome,
}

#[derive(Clone)]
struct ClusterFragmentIndexWorker {
    engine_sha256: String,
    cache_root: PathBuf,
    have_dovi: bool,
    /// Whether this node converts Dolby Vision Profile 7 to 8.1, which decides
    /// whether a convertible file has a third identity to index at all. Read
    /// once with `have_dovi` beside it rather than per job: both are node
    /// facts, and reading them at different moments is how a worker comes to
    /// enumerate one identity set and index another.
    convert_dolby_vision: bool,
    retry_policy: AnalysisRetryPolicy,
}

/// A pipeline is a worker capability, not an authority-wide version verdict.
pub struct FragmentPipeline<'a> {
    pub engine_sha256: &'a str,
    pub have_dovi: bool,
    pub convert_dolby_vision: bool,
}

impl crate::background_jobs::FragmentCompatibility for FragmentPipeline<'_> {
    async fn supports_pipeline(
        &self,
        store: &dyn Store,
        file: &MediaFile,
        pipeline_digest: &str,
    ) -> Result<bool, StoreError> {
        let identities = fragment_index_video_identity_options(
            store,
            file,
            self.have_dovi,
            self.convert_dolby_vision,
        )
        .await?;
        Ok(identities.into_iter().any(|(video, _)| {
            crate::fragment_index_cluster::pipeline_digest(file, self.engine_sha256, video)
                == pipeline_digest
        }))
    }
}

impl ClusterFragmentIndexWorker {
    fn pipeline(&self) -> FragmentPipeline<'_> {
        FragmentPipeline {
            engine_sha256: &self.engine_sha256,
            have_dovi: self.have_dovi,
            convert_dolby_vision: self.convert_dolby_vision,
        }
    }
}

impl AnalysisRetryPolicy {
    fn from_settings(settings: &BTreeMap<String, String>) -> Self {
        let lease_ms = plurx_core::store::bounded_analysis_lease_secs(
            settings.get(keys::ANALYSIS_LEASE_SECS).map(String::as_str),
        )
        .saturating_mul(1_000);
        let backoff_base_ms = plurx_core::store::bounded_analysis_backoff_base_secs(
            settings
                .get(keys::ANALYSIS_BACKOFF_BASE_SECS)
                .map(String::as_str),
        )
        .saturating_mul(1_000);
        let backoff_max_ms = plurx_core::store::bounded_analysis_backoff_max_secs(
            settings
                .get(keys::ANALYSIS_BACKOFF_MAX_SECS)
                .map(String::as_str),
        )
        .saturating_mul(1_000)
        .max(backoff_base_ms);
        let max_attempts = u32::try_from(plurx_core::store::bounded_analysis_max_attempts(
            settings
                .get(keys::ANALYSIS_MAX_ATTEMPTS)
                .map(String::as_str),
        ))
        .unwrap_or(u32::MAX);
        Self {
            lease_ms,
            backoff_base_ms,
            backoff_max_ms,
            max_attempts,
        }
    }

    fn renew_every(self) -> Duration {
        Duration::from_millis(u64::try_from((self.lease_ms / 3).max(1_000)).unwrap_or(1_000))
    }

    /// Stable jitter keeps peers from synchronizing while preserving an
    /// operator-visible next-attempt timestamp across process restarts.
    fn backoff_ms(self, identity: &str, attempt: i64) -> i64 {
        plurx_core::store::analysis_backoff_ms(
            identity,
            attempt,
            self.backoff_base_ms,
            self.backoff_max_ms,
        )
    }
}

/// A census request has no copy recipe yet. Its versioned identity gives it
/// a stable generation independent of both provisional and canonical recipes.
/// A finished request blocks another of the same generation for good, so the
/// identity advances with the census reader: a reader that tries inconclusive
/// films again has to be able to ask for them. Reader 1 asked as `v2`.
fn hevc_census_analysis_identity() -> String {
    format!(
        "hevc-census/v{}",
        plurx_core::transcode::hevc_census::READER + 1
    )
}

/// Why a cluster-job attestation did not produce a usable source.
///
/// The two are different faults and the queue row shows the difference: a
/// refusal is the source disagreeing with what the job asked for, a timeout is
/// a filesystem that stopped answering a 64 MiB read.
#[derive(Debug)]
enum AttestationFailure {
    Refused(String),
    TimedOut,
}

/// The durable `last_error_code` for one attestation outcome.
///
/// `Ok` reaches here only when the digest did not match the job's, which is
/// the source having changed under a queued identity — a refusal, not a
/// deadline.
fn attestation_failure_code(
    outcome: &Result<crate::fragment_index_cluster::AttestedSource, AttestationFailure>,
) -> &'static str {
    match outcome {
        Err(AttestationFailure::TimedOut) => "source_attestation_timeout",
        Ok(_) | Err(AttestationFailure::Refused(_)) => "source_attestation_failed",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AnalysisResolutionError {
    /// Ownership already moved. A stale resolver deliberately writes nothing.
    ClaimLost,
    /// Foreground preemption does not consume an attempt; actual I/O and
    /// control-plane failures do.
    Retry {
        code: &'static str,
        charge_attempt: bool,
    },
    Terminal(&'static str),
    /// The build this request resolves to has already ended. The request
    /// ends with that build's own code ([`ended_build_code`]).
    BuildEnded(String),
}

/// The code a request ends with when the `(cache_key, target)` build it
/// would hand off to is already failed or cancelled. It is the build's own
/// last code: the request is the same piece of work reaching the same end,
/// so a verdict about the file settles the request as it settled the build,
/// and any other failure is counted under the cause it belongs to, once.
/// `job_terminal` only stands in for a build that recorded no code.
fn ended_build_code(build_code: &str) -> String {
    let usable = !build_code.is_empty()
        && build_code.len() <= 64
        && build_code
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
    if usable { build_code } else { "job_terminal" }.to_owned()
}

/// Remember contention throughout a source read, even if playback ends before
/// its deadline. A busy-viewer timeout must not exhaust the durable retry budget.
#[derive(Default)]
struct AnalysisAttestationBudget(std::sync::atomic::AtomicBool);

impl AnalysisAttestationBudget {
    fn observe_busy(&self, busy: bool) {
        if busy {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn deadline_failure(&self, busy_now: bool) -> AnalysisResolutionError {
        self.observe_busy(busy_now);
        AnalysisResolutionError::Retry {
            code: "source_attestation_timeout",
            charge_attempt: !self.0.load(std::sync::atomic::Ordering::Relaxed),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FragmentSourceReadFailure {
    Stale,
    Transient,
}

fn classify_fragment_source_read(
    result: Result<Option<MediaFile>, StoreError>,
    source_size: i64,
    source_mtime: i64,
) -> Result<MediaFile, FragmentSourceReadFailure> {
    match result {
        Ok(Some(file)) if file.size == source_size && file.mtime == source_mtime => Ok(file),
        Ok(_) => Err(FragmentSourceReadFailure::Stale),
        Err(_) => Err(FragmentSourceReadFailure::Transient),
    }
}

/// Clears [`JobManager::indexing`] however the pass ends, including the ways a
/// `?` or a panic would leave it set for the life of the process.
struct IndexingGuard(Arc<JobManager>);

impl Drop for IndexingGuard {
    fn drop(&mut self) {
        self.0.indexing.store(false, Ordering::Relaxed);
    }
}

struct BackgroundUpkeepGuard(Arc<JobManager>);
impl Drop for BackgroundUpkeepGuard {
    fn drop(&mut self) {
        self.0
            .background_upkeep_running
            .store(false, Ordering::Release);
    }
}

struct ClusterIndexWorkingGuard(Arc<JobManager>);

impl Drop for ClusterIndexWorkingGuard {
    fn drop(&mut self) {
        self.0.cluster_index_working.store(false, Ordering::Relaxed);
    }
}

#[cfg(unix)]
struct SplitTrueHdWorkingGuard(Arc<JobManager>);

#[cfg(unix)]
impl Drop for SplitTrueHdWorkingGuard {
    fn drop(&mut self) {
        self.0.split_truehd_working.store(false, Ordering::Release);
    }
}

struct ClusterAnalysisWorkingGuard(Arc<JobManager>);

impl Drop for ClusterAnalysisWorkingGuard {
    fn drop(&mut self) {
        self.0
            .cluster_analysis_working
            .store(false, Ordering::Release);
    }
}

struct DvDiskWorkingGuard(Arc<JobManager>);

impl Drop for DvDiskWorkingGuard {
    fn drop(&mut self) {
        self.0.dv_disk_working.store(false, Ordering::Relaxed);
    }
}

/// Clears [`JobManager::producing`] however the pass ends — including the ways
/// a `?` or a panic would leave it set forever, which would silently stop the
/// producer for the life of the process.
struct ProducingGuard(Arc<JobManager>);

impl Drop for ProducingGuard {
    fn drop(&mut self) {
        self.0.producing.store(false, Ordering::Relaxed);
        self.0.stop_producing.store(false, Ordering::Relaxed);
        self.0.end_producing_title();
        // The label has to go with the flag. A pass that ends between titles
        // would otherwise leave the activity feed claiming an encode that is
        // not happening — worse than saying nothing, because it is wrong.
        if let Ok(mut now) = self.0.now_producing.try_lock() {
            *now = None;
        }
    }
}

/// Ceiling on what one pass will attempt, across every user and rail.
const PRODUCE_MAX_PER_PASS: usize = 12;
/// Hard fan-out bound after the shared demand snapshot has been ranked.
const PRODUCE_DISCOVERY_ITEMS: usize = 64;

/// How long one pass may spend. A bound rather than "until the list is done"
/// because the list is never done: it is regenerated every interval from what
/// people are actually watching, and a pass that ran for a day would be
/// producing yesterday's predictions.
const PRODUCE_WINDOW: std::time::Duration = std::time::Duration::from_secs(6 * 3600);

/// How often a pass waiting for the heavy lane looks at what may end it.
const LANE_WAIT_POLL: std::time::Duration = std::time::Duration::from_secs(1);

/// Maximum posterless rows one artwork-retry pass may claim. The durable
/// per-item attempt stamp drains a larger backlog over successive passes.
const ARTWORK_RETRY_BATCH: i64 = 200;

/// Maximum titles one pass asks TMDB for a logo. Newest titles go first, and a
/// library that predates logos fills in over successive passes.
const TITLE_LOGO_BATCH: i64 = 200;

/// Artwork slots maintained by the automatic retry path. Seasons and
/// episodes have one card image; movies and shows also own a hero backdrop.
fn needs_artwork_retry(item: &Item) -> bool {
    item.poster_path.is_none()
        || (matches!(
            item.kind,
            plurx_core::domain::ItemKind::Movie | plurx_core::domain::ItemKind::Show
        ) && item.backdrop_path.is_none())
}

pub use plurx_core::store::background_jobs_library::{
    LibraryBookHints as BookHints, LibraryIdHints as IdHints,
};

fn curator_pairing_can_advance(
    current_edition: Option<&str>,
    current_provider_cover: bool,
    requested_edition: &str,
    replacement_cover_ready: bool,
) -> bool {
    !current_provider_cover || current_edition == Some(requested_edition) || replacement_cover_ready
}

/// One "scan exactly this" ask.
#[derive(Clone, Debug)]
pub struct ScanRequest {
    pub id: String,
    pub library_id: i64,
    pub path: PathBuf,
    /// Applied by the JOB, not by the endpoint — a request served from the
    /// pending queue must apply its ids too, and an endpoint that applied
    /// them itself would silently drop them for every request that arrived
    /// while a scan was running. Which is most of them.
    pub ids: Option<IdHints>,
    pub book: Option<BookHints>,
    pub correlation_id: Option<String>,
    pub source: Option<String>,
}

/// What happened to a request, for the operator and for the caller polling
/// its status.
#[derive(Clone, Debug, Serialize)]
pub struct ScanRequestRecord {
    pub request_id: String,
    pub at: i64,
    pub library_id: i64,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// queued | running | done | failed
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<ScanReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<PlacedFile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// A machine-readable failure: `path_unreadable` when the library root
    /// could not be read at scan time, so the caller retries; `cancelled`
    /// when the request's job was cancelled before it finished.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'static str>,
    /// Contract v2: what a queued request is waiting on (`full_scan:<lib>`,
    /// `root_unreadable:<path>`, `queue_position:<n>`; the contract's
    /// `heavy_lane:<holder>` is never written for a targeted job), empty when
    /// nothing is in its way. Present only on v2 requests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    /// Contract v2: the per-file report for the request's `expected_files`.
    /// Present only on v2 requests, so a caller can tell "no file placed"
    /// from "this plurx does not report files".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<plurx_core::store::scan_request_v2::PlacedReport>>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DvDiskMode {
    #[default]
    Off,
    Manual,
    Auto,
}

impl DvDiskMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Manual => "manual",
            Self::Auto => "auto",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "manual" => Some(Self::Manual),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}

fn parse_dv_disk_modes(raw: Option<&str>) -> BTreeMap<i64, DvDiskMode> {
    let Some(object) = raw
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .and_then(|value| value.as_object().cloned())
    else {
        return BTreeMap::new();
    };
    object
        .into_iter()
        .filter_map(|(id, mode)| {
            Some((id.parse::<i64>().ok()?, DvDiskMode::parse(mode.as_str()?)?))
        })
        .filter(|(_, mode)| *mode != DvDiskMode::Off)
        .collect()
}

fn parse_dv_disk_keep_original(raw: Option<&str>) -> bool {
    !raw.is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        )
    })
}

fn parse_dv_disk_parallel(raw: Option<&str>) -> usize {
    raw.and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, 8)
}

/// Bounded observation page; durable receipts outlive this page for seven days.
const MAX_REQUESTS: usize = plurx_core::store::background_jobs_library::MAX_LIBRARY_REQUESTS;
/// Independent requests admitted for one library before callers retry later.
const MAX_PENDING_PER_LIBRARY: usize =
    plurx_core::store::background_jobs_library::MAX_LIBRARY_REQUESTS;

const PRETRANSCODE_REFUSAL_TTL_MS: i64 = 10 * 60 * 1_000;
// The store admits at most 4,096 active queue rows. Retaining that entire
// bounded universe avoids rotating one unreadable high-priority row back into
// eligibility before a lower-priority row on this node's mount can be found.
const MAX_PRETRANSCODE_REFUSALS: usize = 4_096 + PRODUCE_MAX_PER_PASS;

/// Report a terminal fragment-index write that did not land.
///
/// `fail`, `yield` and `complete` all answer `Ok(false)` when the row moved
/// under the worker, and `Err` when the store refused the statement outright.
/// Eighteen call sites discarded both with `let _ = …`, which is most of why a
/// queue that failed every job it claimed for seventy-two hours produced no log
/// line saying so. The row is not repaired here — the sweep owns that — but the
/// loss is visible.
fn record_analysis_outcome(
    metrics: &AnalysisRuntimeMetrics,
    job: &plurx_core::store::ClusterFragmentIndexJob,
    action: &str,
    code: &str,
    result: Result<bool, StoreError>,
) -> bool {
    let code = if code.is_empty() { "-" } else { code };
    match result {
        Ok(true) => true,
        Ok(false) => {
            metrics.lease_event(LeaseEvent::OutcomeWriteLost);
            tracing::warn!(
                cache_key = job.cache_key,
                target_node_id = job.target_node_id,
                file_id = job.file_id,
                fence = job.fence,
                attempts = job.attempts,
                action,
                code,
                "fragment-index outcome matched no row; the claim was already gone"
            );
            false
        }
        Err(error) => {
            metrics.lease_event(LeaseEvent::OutcomeWriteLost);
            tracing::warn!(
                cache_key = job.cache_key,
                target_node_id = job.target_node_id,
                file_id = job.file_id,
                fence = job.fence,
                attempts = job.attempts,
                action,
                code,
                %error,
                "fragment-index outcome could not be written"
            );
            false
        }
    }
}

#[cfg(test)]
pub(crate) async fn enqueue_copy_preparation(
    store: &dyn Store,
    node_id: &str,
    file: &MediaFile,
    video: plurx_core::transcode::CopyVideoOptions,
) -> Result<AnalysisRequest, StoreError> {
    enqueue_copy_preparation_for_object(store, node_id, file, video, None).await
}

#[cfg(test)]
pub(crate) async fn enqueue_copy_preparation_for_object(
    store: &dyn Store,
    node_id: &str,
    file: &MediaFile,
    video: plurx_core::transcode::CopyVideoOptions,
    object_version: Option<&str>,
) -> Result<AnalysisRequest, StoreError> {
    enqueue_copy_preparation_for_object_with_viewer(
        store,
        node_id,
        file,
        video,
        object_version,
        None,
    )
    .await
}

fn subtitle_source_argv(
    input: &str,
    input_args: &[String],
    plan: &crate::subtitle_ride_along::RideAlongPlan,
) -> Vec<String> {
    let mut args = vec![
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
        "-copyts".to_owned(),
        "-threads".to_owned(),
        "1".to_owned(),
    ];
    args.extend(input_args.iter().cloned());
    args.extend(["-i".to_owned(), input.to_owned()]);
    args.extend(["-threads", "1"].map(str::to_owned));
    args.extend(plan.args());
    args
}

fn subtitle_source_covered(
    tracks: &[crate::subtitle_ride_along::ProbedTrack],
    rows: &[plurx_core::store::SubtitleSourcePublication],
) -> bool {
    tracks
        .iter()
        .all(|track| crate::subtitle_source::extracted_ordinal_covered(rows, track.ordinal))
}

/// The subtitle worker has no index pipe: the tee's null slave is its sole
/// stdout destination. A job-owned child and a separate stderr reader ensure
/// even a noisy decoder cannot deadlock a lease holder.
#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing extraction inputs and cancellation/progress lifetimes while explicitly plumbing original-source ownership"
)]
async fn run_subtitle_source_pass(
    plan: crate::subtitle_ride_along::RideAlongPlan,
    source: &std::fs::File,
    input_args: &[String],
    original_source: bool,
    runtime_cache: &Path,
    lost: &CancellationToken,
    preempt_when_busy: Option<&TranscodeManager>,
    progress: &(dyn Fn() + Sync),
) -> Result<crate::subtitle_ride_along::PendingRideAlong, AnalysisResolutionError> {
    let input = if original_source {
        crate::source_input::SourceInput::open_current_held(source, "subtitle-source-pass")
            .await
            .map_err(|_| AnalysisResolutionError::Retry {
                code: "source_unavailable",
                charge_attempt: false,
            })?
    } else {
        None
    };
    let result = run_subtitle_source_pass_owned(
        plan,
        source,
        input_args,
        input.as_ref().map(|input| input.url()),
        runtime_cache,
        lost,
        preempt_when_busy,
        progress,
    )
    .await;
    if let Some(input) = input {
        input
            .close_and_wait()
            .await
            .map_err(|_| AnalysisResolutionError::Retry {
                code: "source_read_cleanup_pending",
                charge_attempt: false,
            })?;
    }
    result
}

async fn join_subtitle_source_child(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id() {
        let _ = crate::source_custody::signal_group(
            pid,
            crate::process_control::ProcessSignal::Terminate,
        );
    }
    let _ = child.start_kill();
    loop {
        match child.wait().await {
            Ok(_) => break,
            Err(error) => {
                tracing::warn!(%error,"subtitle source child wait failed; retaining owned cleanup");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

#[cfg(target_os = "linux")]
async fn join_subtitle_source_group(pid: Option<u32>) {
    let Some(group) = pid.and_then(|pid| i32::try_from(pid).ok()) else {
        if let Some(keeper) = plurx_core::process::bounded::original_keeper() {
            keeper.retain_uncertainty(
                plurx_core::process::bounded::OriginalWorkUncertainty::LeaderReapFailed,
            );
        }
        return;
    };
    // The leader may return while a descendant still owns source or output.
    while !plurx_core::process::bounded::source_group_quiescent(group, false)
        .await
        .unwrap_or(false)
    {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing extraction inputs and cancellation/progress lifetimes while explicitly plumbing original-source ownership"
)]
async fn run_subtitle_source_pass_owned(
    plan: crate::subtitle_ride_along::RideAlongPlan,
    source: &std::fs::File,
    input_args: &[String],
    input_url: Option<&str>,
    runtime_cache: &Path,
    lost: &CancellationToken,
    preempt_when_busy: Option<&TranscodeManager>,
    progress: &(dyn Fn() + Sync),
) -> Result<crate::subtitle_ride_along::PendingRideAlong, AnalysisResolutionError> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;

    if preempt_when_busy.is_some_and(|manager| !manager.pretranscode_worker_idle()) {
        return Err(AnalysisResolutionError::Retry {
            code: "foreground_preempted",
            charge_attempt: false,
        });
    }

    #[cfg(unix)]
    let input = "/dev/fd/3".to_owned();
    #[cfg(windows)]
    let input = crate::ffmpeg::windows_source_path(source)
        .map_err(|_| AnalysisResolutionError::Terminal("source_unavailable"))?
        .to_string_lossy()
        .into_owned();
    let input = input_url.map_or(input, ToOwned::to_owned);
    let args = subtitle_source_argv(&input, input_args, &plan);
    let mut command = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin());
    crate::subtitle_ride_along::configure_extraction_limits(&mut command).map_err(|_| {
        AnalysisResolutionError::Retry {
            code: "source_process_failed",
            charge_attempt: true,
        }
    })?;
    crate::producer_spawn::configure_ffmpeg_runtime(&mut command, runtime_cache);
    #[cfg(unix)]
    let descriptors = {
        use std::os::fd::AsRawFd;
        if input_url.is_some() {
            crate::producer_spawn::Descriptors::default()
        } else {
            crate::producer_spawn::Descriptors::from_mappings(&[(source.as_raw_fd(), 3)], None)
        }
    };
    #[cfg(not(unix))]
    let descriptors = crate::producer_spawn::Descriptors::default();
    #[cfg(windows)]
    if input_url.is_none() {
        crate::ffmpeg::verify_windows_source_path(source, Path::new(&input))
            .map_err(|_| AnalysisResolutionError::Terminal("source_unavailable"))?;
    }
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let stdio = crate::producer_spawn::ChildStdios {
        stdin: crate::producer_spawn::ChildStdio::Null,
        stdout: crate::producer_spawn::ChildStdio::Null,
        stderr: crate::producer_spawn::ChildStdio::Piped,
    };
    let manifest =
        descriptors
            .prepare(&mut command, stdio)
            .map_err(|_| AnalysisResolutionError::Retry {
                code: "source_process_failed",
                charge_attempt: true,
            })?;
    let (mut child, _child_job) =
        crate::producer_spawn::with_manifest(&manifest, &mut command, |command| {
            crate::process_control::spawn_job_owned(
                command,
                crate::process_control::ChildWork::background("subtitle source extraction"),
            )
        })
        .map_err(|_| AnalysisResolutionError::Retry {
            code: "source_process_failed",
            charge_attempt: true,
        })?;
    #[cfg(target_os = "linux")]
    let original_pid = child.id();
    let Some(mut stderr) = child.stderr.take() else {
        join_subtitle_source_child(&mut child).await;
        #[cfg(target_os = "linux")]
        join_subtitle_source_group(original_pid).await;
        return Err(AnalysisResolutionError::Retry {
            code: "source_process_failed",
            charge_attempt: true,
        });
    };
    let mut scan = plan.stderr_scan();
    let stderr_task = tokio::spawn(async move {
        let mut chunk = [0_u8; 8192];
        loop {
            match stderr.read(&mut chunk).await {
                Ok(0) => break,
                Ok(read) => scan.feed(&chunk[..read]),
                Err(_) => return None,
            }
        }
        scan.finish();
        Some(scan)
    });
    let deadline = tokio::time::sleep(Duration::from_secs(30 * 60));
    tokio::pin!(deadline);
    let status = loop {
        tokio::select! {
            () = lost.cancelled() => break Err(AnalysisResolutionError::ClaimLost),
            () = &mut deadline => {
                break Err(AnalysisResolutionError::Retry {
                    code: "source_pass_timeout",
                    charge_attempt: true,
                });
            }
            status = child.wait() => match status {
                Ok(status)=>break Ok(status),
                Err(error)=>{tracing::warn!(%error,"subtitle source wait failed; retaining claim and retrying");tokio::time::sleep(Duration::from_millis(100)).await;},
            },
            () = tokio::time::sleep(Duration::from_millis(500)) => {
                progress();
                if preempt_when_busy.is_some_and(|manager| !manager.pretranscode_worker_idle()) {
                    break Err(AnalysisResolutionError::Retry {
                        code: "foreground_preempted",
                        charge_attempt: false,
                    });
                }
            }
        }
    };
    if status.is_err() {
        join_subtitle_source_child(&mut child).await;
        stderr_task.abort();
    } else {
        progress();
    }
    #[cfg(target_os = "linux")]
    join_subtitle_source_group(original_pid).await;
    let scan = stderr_task.await.ok().flatten();
    if !status?.success() {
        return Err(AnalysisResolutionError::Retry {
            code: "source_process_failed",
            charge_attempt: true,
        });
    }
    Ok(crate::subtitle_ride_along::PendingRideAlong::new(
        plan, scan,
    ))
}

/// Read the probe once and ask [`crate::fragindex::video_identities`] which
/// copy pipelines this file has to be indexed for.
async fn fragment_index_video_identities(
    store: &dyn Store,
    file: &MediaFile,
    have_dovi: bool,
    convert: bool,
) -> Result<Vec<plurx_core::transcode::CopyVideoOptions>, StoreError> {
    let probe_json = store.get_file_probe_json(file.id).await?;
    let refit = crate::dv_refit_serving::index_digest(store, file, convert)
        .await
        .map_err(StoreError::Task)?;
    let hdr10plus = crate::hdr10plus_copy_serving::index_digest(store, file)
        .await
        .map_err(StoreError::Task)?;
    Ok(crate::fragindex::video_identities_with_transforms(
        file,
        probe_json.as_deref(),
        have_dovi,
        convert,
        refit,
        hdr10plus,
    ))
}

pub use crate::fragindex::fragment_index_video_identity_options;

/// The one pipeline a caller that can only carry one should work on.
///
/// The durable analysis request (`POST /files/{id}/analysis`) is admin-issued,
/// carries no client capabilities, and its store row binds one request to one
/// queued job, so it cannot fan out. It answers the identity the file is
/// **missing**, falling back to the first — the stripped pipeline — when every
/// identity is already present, which is what a forced rebuild wants.
///
/// Answering the first identity unconditionally, which is what this did when
/// there was only ever one, is the version that reads correctly and is
/// useless: the admin control is the only way to build an index on a node
/// where the background pass is turned off (`vod_index_mins = 0`), and on a
/// Dolby Vision title it would re-derive the pipeline that already exists.
/// The file would sit at `partial` through every click of a button that ran a
/// whole-file hash to change nothing.
///
/// Which identity a request is asking for.
///
/// A request that names one gets exactly that: three requests with distinct
/// identities must resolve to three different jobs, or two of them settle
/// `ready` against work they never did. A request that names none is either
/// pre-column or `skip_markers`, and keeps the old rule — the first identity
/// still lacking an index.
async fn fragment_index_requested_video_options(
    store: &dyn Store,
    file: &MediaFile,
    have_dovi: bool,
    convert: bool,
    requested_identity: &str,
) -> Result<plurx_core::transcode::CopyVideoOptions, StoreError> {
    let identities = fragment_index_video_identity_options(store, file, have_dovi, convert).await?;
    if !requested_identity.is_empty() {
        if let Some((video, _)) = identities
            .iter()
            .find(|(_, fingerprint)| fingerprint == requested_identity)
        {
            return Ok(*video);
        }
        // The request names an identity this node no longer emits — a
        // pipeline change, or a file whose probe facts moved. Superseded, not
        // "build something else and call it that".
        return Err(StoreError::Task(
            "requested copy-video identity is no longer produced for this source".to_owned(),
        ));
    }
    for (video, fingerprint) in &identities {
        if store
            .fragment_index(file.id, &crate::fragindex::identity_for(file, *video))
            .await?
            .is_none()
        {
            let _ = fingerprint;
            return Ok(*video);
        }
    }
    Ok(identities
        .first()
        .map(|(video, _)| *video)
        .unwrap_or_else(|| plurx_core::transcode::CopyVideoOptions::new(have_dovi, false)))
}

/// How long an executor remembers that it cannot emit a copy-video identity
/// for another node's request (`JobManager::analysis_executor_refusals`):
/// one re-check per identity per quarter hour, instead of one per pass.
const ANALYSIS_EXECUTOR_REFUSAL_TTL_MS: i64 = 15 * 60 * 1_000;

#[cfg(target_os = "linux")]
struct DiskRefitHelper {
    original: Arc<crate::vodencode::dv_runtime::ToolSet>,
}

#[cfg(target_os = "linux")]
impl DiskRefitHelper {
    async fn capture() -> Result<(String, Self), String> {
        let original = crate::vodencode::dv_runtime::ToolSet::capture()
            .await
            .map_err(|error| format!("waiting for F+ helper: {error}"))?
            .ok_or("waiting for F+ helper installation")?;
        Ok((original.refit_helper_identity(), Self { original }))
    }

    fn scanner(&self) -> Option<&Path> {
        Some(self.original.scanner.as_path())
    }

    async fn is_current(&self) -> bool {
        self.original.is_current().await
    }
}

impl JobManager {
    pub(crate) fn configure_source_identity(
        &self,
        identity: crate::source_custody::SourceIdentity,
    ) {
        if let Ok(mut current) = self.source_identity.write() {
            *current = Some(identity);
        }
    }

    pub fn foreground_source_request(
        &self,
        file: &plurx_core::domain::MediaFile,
        lifetime: &str,
    ) -> Option<crate::source_custody::SourceRequest> {
        let identity = self.source_identity.read().ok()?.clone()?;
        Some(identity.request(
            Arc::clone(&self.store),
            file,
            lifetime,
            uuid::Uuid::new_v4(),
            plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Transfer,
        ))
    }

    /// Revalidate one bounded node-local page every interval. This deliberately
    /// does not take cluster job authority: both SQLite and hiqlite route the
    /// index rows through this process's local database, never through Raft.
    ///
    /// Ends once no row is left. Finding that out reads the whole table,
    /// packed indexes included, so repeating it for the life of the process
    /// is not free. `put` marks each new index as it stores it. One whose
    /// stored form does not read back identically stays unmarked, and so
    /// shows as unverified, until the next start; playback never reads the
    /// marker. Another revision ships in another build, which starts the pass
    /// again.
    pub async fn fragment_index_validation_loop(self: Arc<Self>, shutdown: CancellationToken) {
        let mut ticker = tokio::time::interval(FRAGMENT_INDEX_VALIDATION_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                _ = ticker.tick() => {}
            }
            match self
                .store
                .validate_fragment_index_page(FRAGMENT_INDEX_VALIDATION_PAGE)
                .await
            {
                Ok(report) => {
                    FRAGMENT_INDEX_VALIDATED.fetch_add(report.validated, Ordering::Relaxed);
                    FRAGMENT_INDEX_REFUSED.fetch_add(report.refused, Ordering::Relaxed);
                    FRAGMENT_INDEX_GONE.fetch_add(report.gone, Ordering::Relaxed);
                    if report.validated != 0 || report.refused != 0 || report.gone != 0 {
                        tracing::info!(
                            validated = report.validated,
                            refused = report.refused,
                            gone = report.gone,
                            remaining = report.remaining,
                            "validated a node-local fragment-index page"
                        );
                    }
                    if report.remaining == 0 {
                        break;
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "node-local fragment-index validation failed");
                }
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn new(store: Arc<dyn Store>, artwork_dir: PathBuf) -> Self {
        Self::new_with_scan_prune_percent(
            store,
            artwork_dir,
            plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
            "test-node".to_owned(),
            Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority),
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_new(store: Arc<dyn Store>, artwork_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self::new(store, artwork_dir))
    }

    #[cfg(test)]
    pub(crate) fn test_new_for_node(
        store: Arc<dyn Store>,
        artwork_dir: PathBuf,
        node_id: impl Into<String>,
    ) -> Arc<Self> {
        Arc::new(Self::new_with_scan_prune_percent(
            store,
            artwork_dir,
            plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
            node_id.into(),
            Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority),
        ))
    }

    pub fn with_source_checkpoint_dir(mut self, directory: Option<PathBuf>) -> Self {
        self.source_checkpoint_dir = directory;
        self
    }

    pub fn new_with_scan_prune_percent(
        store: Arc<dyn Store>,
        artwork_dir: PathBuf,
        scan_prune_percent: u8,
        node_id: String,
        job_authority: Arc<dyn ClusterJobAuthority>,
    ) -> Self {
        let coordinator = StoreCoordinator::new(Arc::clone(&store), node_id)
            .expect("configured node id is a valid lease owner");
        // A standalone view over the same store until the daemon hands over
        // its own (`with_applied_view`): every look then reads the store.
        let applied = plurx_core::store::AppliedView::authority(Arc::clone(&store));
        JobManager {
            store,
            applied,
            source_checkpoint_dir: None,
            source_identity: std::sync::RwLock::new(None),
            identity_repairs: Default::default(),
            coordinator,
            job_authority,
            reconciliation: None,
            peer_calls: None,
            directory: None,
            artwork_dir,
            scan_prune_percent,
            #[cfg(test)]
            tmdb_base: None,
            statuses: Mutex::new(HashMap::new()),
            live: Mutex::new(HashMap::new()),
            #[cfg(target_os = "linux")]
            title_viewer_wake: tokio::sync::Notify::new(),
            library_wake: tokio::sync::Notify::new(),
            scan_waiters: std::sync::Mutex::new(HashMap::new()),
            library_readiness: Default::default(),
            subtitle_admissions: std::sync::Mutex::new(crate::admission::Admissions::new()),
            metrics: Arc::new(IntegrationMetrics::default()),
            producing: std::sync::atomic::AtomicBool::new(false),
            indexing: std::sync::atomic::AtomicBool::new(false),
            cluster_index_working: std::sync::atomic::AtomicBool::new(false),
            cluster_analysis_working: std::sync::atomic::AtomicBool::new(false),
            #[cfg(unix)]
            split_truehd_working: std::sync::atomic::AtomicBool::new(false),
            playback_chapter_admissions: Default::default(),
            background_upkeep_running: std::sync::atomic::AtomicBool::new(false),
            dv_disk_working: std::sync::atomic::AtomicBool::new(false),
            dv_disk_refusing: std::sync::Mutex::default(),
            hdr10plus_authored: Hdr10PlusAuthoredWalk::default(),
            dv_disk_moving: std::sync::Mutex::default(),
            dv_disk_visits: dv_visits::DvVisits::default(),
            #[cfg(test)]
            dv_disk_tick_finished: tokio::sync::Notify::new(),
            dv_disk_capabilities: crate::dv_disk::DvDiskCapabilities::default(),
            peer_activity: None,
            analysis_reconcile_cursor: tokio::sync::Mutex::new(String::new()),
            last_analysis_reconcile_ms: AtomicI64::new(0),
            analysis_progress: std::sync::Mutex::new(HashMap::new()),
            analysis_progress_epoch: AtomicU64::new(0),
            analysis_metrics: Arc::new(AnalysisRuntimeMetrics::default()),
            copy_analysis: Arc::new(Default::default()),
            #[cfg(test)]
            finished_analysis_rows: std::sync::Mutex::new(Vec::new()),
            now_producing: Mutex::new(None),
            stop_producing: std::sync::atomic::AtomicBool::new(false),
            producing_title: std::sync::Mutex::new(None),
            pretranscode_refusals: Mutex::new(HashMap::new()),
            fragment_index_refusals: Mutex::new(HashMap::new()),
            fragment_reader_search: Default::default(),
            subtitle_reader_search: Default::default(),
            analysis_executor_refusals: std::sync::Mutex::new(HashMap::new()),
            shared_pass_marks: Mutex::new(HashMap::new()),
            last_pretranscode_cache_sweep_ms: AtomicI64::new(0),
            fragment_index_sweep_cursor: Mutex::new(None),
            subtitle_source_sweep_cursor: Mutex::new(None),
            subtitle_sidecar_sweep_cursor: Mutex::new(None),
            oversized_copy_drain_cursor: Mutex::new(None),
            oversized_encoded_drain_cursor: Mutex::new(None),
            subtitle_backfill_enqueued_process: AtomicU64::new(0),
            backfilling_genres: std::sync::atomic::AtomicBool::new(false),
            retrying_artwork: std::sync::atomic::AtomicBool::new(false),
            fetching_title_logos: std::sync::atomic::AtomicBool::new(false),
            maintenance_running: Arc::default(),
            book_cover_workers: metadata::book::CoverMaterializationWorkers::default(),
            last_genre_backfill: Mutex::new(None),
        }
    }

    pub fn with_applied_view(mut self, applied: plurx_core::store::AppliedView) -> Self {
        self.applied = applied;
        self
    }

    pub fn with_cluster(
        mut self,
        reconciliation: crate::cluster::Jobs,
        peer_calls: crate::cluster::calls::PeerTransport,
        directory: crate::cluster::Directory,
    ) -> Self {
        self.reconciliation = Some(reconciliation);
        self.peer_calls = Some(peer_calls);
        self.directory = Some(directory);
        self
    }

    pub fn with_peer_activity(
        mut self,
        peers: Arc<dyn crate::background_jobs::analysis_reconcile::PeerEngines>,
    ) -> Self {
        self.peer_activity = Some(peers);
        self
    }

    /// One bounded pass of the retired-engine reconciler
    /// (`background_jobs::analysis_reconcile::reconcile_retired`), at most
    /// every 30 s — the engine-report freshness window — unless the last
    /// pass replaced something, in which case the next runs straight away so
    /// a deploy's stranded cohort clears in minutes. A voter walks every
    /// row; a learner only the rows that name it.
    pub(crate) async fn reconcile_retired_analysis_requests(
        &self,
        limit: usize,
        own_targets_only: bool,
    ) -> crate::background_jobs::analysis_reconcile::ReconcileReport {
        const RECONCILE_INTERVAL_MS: i64 = 30_000;
        let now = clock_ms();
        let last = self.last_analysis_reconcile_ms.load(Ordering::Relaxed);
        if now.saturating_sub(last) < RECONCILE_INTERVAL_MS {
            return Default::default();
        }
        let Ok(mut cursor) = self.analysis_reconcile_cursor.try_lock() else {
            return Default::default();
        };
        let ctx = crate::background_jobs::analysis_reconcile::ReconcileContext {
            store: &*self.store,
            node_id: self.coordinator.node_id(),
            jobs: self.reconciliation.as_ref(),
            peers: self.peer_activity.as_deref(),
            build: plurxd_version::version::BUILD,
        };
        let report = match crate::background_jobs::analysis_reconcile::reconcile_retired(
            ctx,
            &mut cursor,
            limit,
            own_targets_only,
        )
        .await
        {
            Ok(report) => report,
            Err(error) => {
                tracing::warn!(?error, "reconciling retired-engine analysis requests");
                Default::default()
            }
        };
        self.last_analysis_reconcile_ms.store(
            if report.replaced > 0 || report.retired_subtitles > 0 {
                0
            } else {
                now
            },
            Ordering::Relaxed,
        );
        if report.retired > 0 || report.skipped_unfresh > 0 || report.retired_subtitles > 0 {
            tracing::info!(
                scanned = report.scanned,
                retired = report.retired,
                retired_recipe = report.retired_recipe,
                absent_target = report.absent_target,
                replaced = report.replaced,
                skipped_unfresh = report.skipped_unfresh,
                retired_subtitles = report.retired_subtitles,
                wrapped = report.wrapped,
                "analysis reconciliation pass"
            );
        }
        report
    }

    pub fn with_dv_disk_capabilities(
        mut self,
        capabilities: crate::dv_disk::DvDiskCapabilities,
    ) -> Self {
        self.dv_disk_capabilities = capabilities;
        self
    }

    pub async fn acquire_job(
        &self,
        resource: String,
    ) -> Result<Option<ActiveJobLease>, StoreError> {
        acquire_cluster_job(&self.coordinator, self.job_authority.as_ref(), resource).await
    }

    /// [`Self::acquire_job`], reporting why a lease was not taken, for a caller
    /// that answers a person rather than skipping quietly.
    pub(crate) async fn claim_job(
        &self,
        resource: String,
    ) -> Result<crate::job_lease::ClusterJobClaim, StoreError> {
        crate::job_lease::claim_cluster_job(
            &self.coordinator,
            self.job_authority.as_ref(),
            resource,
            crate::job_lease::JOB_LEASE_TTL,
            crate::job_lease::JOB_LEASE_HEARTBEAT,
        )
        .await
    }

    /// [`Self::acquire_job`] with an explicit TTL and heartbeat: the same gate
    /// and the same lease, for a job whose failover test shortens them.
    pub async fn acquire_job_with_policy(
        &self,
        resource: String,
        ttl: std::time::Duration,
        heartbeat: std::time::Duration,
    ) -> Result<Option<ActiveJobLease>, StoreError> {
        crate::job_lease::acquire_cluster_job_with_policy(
            &self.coordinator,
            self.job_authority.as_ref(),
            resource,
            ttl,
            heartbeat,
        )
        .await
    }

    pub async fn apply_identity_repair(
        &self,
        snapshot: &plurx_core::store::IdentityRepairSnapshot,
        plan: &plurx_core::store::IdentityRepairPlan,
    ) -> Result<Option<plurx_core::store::IdentityRepairOutcome>, StoreError> {
        let Some(lease) = self
            .acquire_job(format!("scan:library:{}", plan.library_id))
            .await?
        else {
            return Ok(None);
        };
        let outcome = lease
            .publisher(self.store.as_ref())
            .apply_identity_repair(snapshot, plan)
            .await;
        if let Err(error) = lease.release().await {
            tracing::warn!(error = %error, "identity repair lease cleanup was ambiguous");
        }
        outcome.map(Some)
    }

    /// Whether this node may run cluster-wide scheduled work right now.
    pub async fn may_run_cluster_jobs(&self) -> bool {
        self.job_authority.may_run_cluster_jobs().await
    }

    pub fn dv_disk_capabilities(&self) -> &crate::dv_disk::DvDiskCapabilities {
        &self.dv_disk_capabilities
    }

    fn require_dv_disk_tools(&self) -> Result<(), StoreError> {
        if self.dv_disk_capabilities.available {
            return Ok(());
        }
        Err(StoreError::Task(format!(
            "{} unavailable: {}",
            keys::LIBRARY_DV_DISK_CONVERT,
            self.dv_disk_capabilities
                .unavailable_reason()
                .unwrap_or("dovi_tool or mkvmerge is unavailable")
        )))
    }

    pub async fn queue_dv_file(
        &self,
        file_id: i64,
    ) -> Result<QueueDvConversionOutcome, StoreError> {
        self.require_dv_disk_tools()?;
        self.store.queue_dv_conversion(file_id, clock_ms()).await
    }

    pub async fn queue_dv_library(
        &self,
        library_id: i64,
        retry_failed: bool,
    ) -> Result<DvConversionQueueBatch, StoreError> {
        self.require_dv_disk_tools()?;
        if self.store.get_library(library_id).await?.is_none() {
            return Err(StoreError::Task("library does not exist".to_owned()));
        }
        self.store
            .queue_library_dv_conversion_batch(
                library_id,
                clock_ms(),
                retry_failed,
                DV_CONVERSION_QUEUE_BATCH_MAX,
                true,
            )
            .await
    }

    pub async fn dv_disk_modes(&self) -> Result<BTreeMap<i64, DvDiskMode>, StoreError> {
        let raw = self
            .store
            .get_setting(keys::LIBRARY_DV_DISK_CONVERT)
            .await?;
        Ok(parse_dv_disk_modes(raw.as_deref()))
    }

    pub async fn set_dv_disk_mode(
        &self,
        library_id: i64,
        mode: DvDiskMode,
    ) -> Result<(), StoreError> {
        if self.store.get_library(library_id).await?.is_none() {
            return Err(StoreError::Task("library does not exist".to_owned()));
        }
        if mode != DvDiskMode::Off {
            self.require_dv_disk_tools()?;
        }
        let stored_mode = match mode {
            DvDiskMode::Off => DvConversionMode::Off,
            DvDiskMode::Manual => DvConversionMode::Manual,
            DvDiskMode::Auto => DvConversionMode::Auto,
        };
        if self
            .store
            .set_library_dv_conversion_mode(library_id, stored_mode)
            .await?
        {
            Ok(())
        } else {
            Err(StoreError::Task("library does not exist".to_owned()))
        }
    }

    pub async fn dv_disk_keep_original(&self) -> bool {
        parse_dv_disk_keep_original(
            self.store
                .get_setting(keys::LIBRARY_DV_DISK_KEEP_ORIGINAL)
                .await
                .ok()
                .flatten()
                .as_deref(),
        )
    }

    pub async fn dv_disk_parallel(&self) -> usize {
        parse_dv_disk_parallel(
            self.store
                .get_setting(keys::LIBRARY_DV_DISK_CONVERT_PARALLEL)
                .await
                .ok()
                .flatten()
                .as_deref(),
        )
    }

    /// One authority read for the three admin-facing conversion settings.
    pub async fn dv_disk_settings_snapshot(
        &self,
    ) -> Result<(BTreeMap<i64, DvDiskMode>, bool, usize), StoreError> {
        let settings = self.store.settings_snapshot().await?;
        Ok((
            parse_dv_disk_modes(
                settings
                    .get(keys::LIBRARY_DV_DISK_CONVERT)
                    .map(String::as_str),
            ),
            parse_dv_disk_keep_original(
                settings
                    .get(keys::LIBRARY_DV_DISK_KEEP_ORIGINAL)
                    .map(String::as_str),
            ),
            parse_dv_disk_parallel(
                settings
                    .get(keys::LIBRARY_DV_DISK_CONVERT_PARALLEL)
                    .map(String::as_str),
            ),
        ))
    }

    async fn enqueue_automatic_dv_conversions(&self) -> Result<DvConversionQueueBatch, StoreError> {
        let Some(lease) = self
            .acquire_job("media:dv-disk-convert:auto-discovery".to_owned())
            .await?
        else {
            return Ok(DvConversionQueueBatch::default());
        };
        let loss = lease.loss_token();
        let result = async {
            let cursor_key = self.local_job_key(keys::JOB_DV_DISK_AUTO_LIBRARY_CURSOR);
            let cursor = self
                .store
                .get_setting(&cursor_key)
                .await?
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(0);
            let modes = self.dv_disk_modes().await?;
            let auto = modes
                .into_iter()
                .filter_map(|(library_id, mode)| (mode == DvDiskMode::Auto).then_some(library_id))
                .collect::<Vec<_>>();
            let selected = auto
                .iter()
                .copied()
                .find(|library_id| *library_id > cursor)
                .or_else(|| auto.first().copied());
            let batch = if let Some(library_id) = selected {
                if loss.is_cancelled() {
                    DvConversionQueueBatch::default()
                } else {
                    let batch = self
                        .store
                        .queue_library_dv_conversion_batch(
                            library_id,
                            clock_ms(),
                            false,
                            DV_CONVERSION_QUEUE_BATCH_MAX,
                            false,
                        )
                        .await?;
                    if !loss.is_cancelled() {
                        // Best-effort cursor: a failed write repeats bounded
                        // discovery work; it does not skip a library.
                        crate::store_result::observe(
                            crate::store_result::Operation::ResetDvQueueCursorAfterLoss,
                            crate::store_result::Discard::BestEffort,
                            self.store
                                .put_setting(&cursor_key, &library_id.to_string())
                                .await,
                        );
                    }
                    batch
                }
            } else {
                if cursor != 0 {
                    // Best-effort cursor reset: the next tick safely repeats
                    // the empty inventory pass if persistence is unavailable.
                    crate::store_result::observe(
                        crate::store_result::Operation::ResetDvQueueCursorAfterEmptyPage,
                        crate::store_result::Discard::BestEffort,
                        self.store.put_setting(&cursor_key, "0").await,
                    );
                }
                DvConversionQueueBatch::default()
            };
            Ok::<_, StoreError>(batch)
        }
        .await;
        let _ = lease.release().await;
        result
    }

    async fn work_dv_disk_queue(
        self: Arc<Self>,
        capacity: Arc<dyn crate::dv_disk::DvDiskCapacity>,
    ) {
        const CANDIDATES_PER_TICK: i64 = 32;

        if self.dv_disk_working.swap(true, Ordering::Relaxed) {
            return;
        }
        let _guard = DvDiskWorkingGuard(Arc::clone(&self));
        self.reconcile_one_committed_dv_cleanup().await;
        // Before the guards: they wait while an original may be in the scratch.
        self.settle_lost_dv_conversions().await;
        self.reconcile_one_dv_recovery_guard().await;
        if !self.dv_disk_capabilities.available {
            return;
        }
        match self.enqueue_automatic_dv_conversions().await {
            Ok(batch) if batch.queued > 0 => {
                tracing::info!(
                    queued = batch.queued,
                    saturated = batch.saturated,
                    "queued automatic Dolby Vision conversions"
                )
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "discovering automatic Dolby Vision conversions");
                return;
            }
        }

        let cursor_key = self.local_job_key(keys::JOB_DV_DISK_CONVERT_CURSOR);
        let cursor = self
            .store
            .get_setting(&cursor_key)
            .await
            .ok()
            .flatten()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        let candidates = match self
            .store
            .dv_conversion_candidates(cursor, CANDIDATES_PER_TICK)
            .await
        {
            Ok(candidates) => candidates,
            Err(error) => {
                tracing::warn!(%error, "listing Dolby Vision conversion candidates");
                return;
            }
        };
        let full = candidates.len() as i64 == CANDIDATES_PER_TICK;
        let last = candidates.last().filter(|_| full).map(|last| last.file_id);
        self.forget_ended_dv_conversions(cursor, last, &candidates);
        if candidates.is_empty() {
            if cursor != 0 {
                // Best-effort cursor reset: repeating the exhausted scan is
                // bounded and cannot omit conversion candidates.
                crate::store_result::observe(
                    crate::store_result::Operation::ResetDvQueueCursorAfterExhaustion,
                    crate::store_result::Discard::BestEffort,
                    self.store.put_setting(&cursor_key, "0").await,
                );
            }
            return;
        }

        // A conversion that would only wait here must not hold a cluster-wide
        // slot that another node could use. A verified row is different: its
        // source may be staged and its public path absent, and finishing or
        // rolling that back starts no conversion tool.
        let mut last_examined = cursor;
        let mut candidates = candidates;
        match capacity.demand().await {
            crate::dv_disk::ToolDemand::None => {}
            crate::dv_disk::ToolDemand::End(_) => return,
            crate::dv_disk::ToolDemand::Park(_) => {
                // Pass a page without one, or it would hide those behind it.
                let more = cursor != 0 || candidates.len() as i64 == CANDIDATES_PER_TICK;
                let page_end = candidates.last().map_or(cursor, |last| last.file_id);
                candidates.retain(|candidate| candidate.state == DvConversionState::Verified);
                if candidates.is_empty() {
                    if !more {
                        return;
                    }
                    last_examined = page_end;
                }
            }
        }

        let parallel = if candidates.is_empty() {
            0
        } else {
            self.dv_disk_parallel().await
        };
        let keep_original = self.dv_disk_keep_original().await;
        let mut candidates = candidates.into_iter();
        let mut workers = tokio::task::JoinSet::new();
        for slot in 0..parallel {
            let slot_lease = match self
                .acquire_job(format!("media:dv-disk-convert:{slot}"))
                .await
            {
                Ok(Some(lease)) => lease,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(slot, %error, "acquiring Dolby Vision conversion slot");
                    continue;
                }
            };
            let mut selected = None;
            for candidate in candidates.by_ref() {
                last_examined = candidate.file_id;
                if self.dv_conversion_rests(&candidate, keep_original).await
                    || self.dv_conversion_stays_off(&candidate).await
                    || self.dv_conversion_stays_refused(&candidate).await
                {
                    continue;
                }
                match self
                    .acquire_job(format!("media:dv-disk-convert:file:{}", candidate.file_id))
                    .await
                {
                    Ok(Some(file_lease)) => {
                        // One that only waits for its library must not use up
                        // the slot's turn.
                        if self
                            .hold_unstarted_dv_conversion(&candidate, &file_lease, false)
                            .await
                            || self
                                .hold_unmoved_dv_conversion(&candidate, &file_lease)
                                .await
                        {
                            self.note_dv_conversion_visit(&candidate, keep_original)
                                .await;
                            let _ = file_lease.release().await;
                            continue;
                        }
                        selected = Some((candidate, file_lease));
                        break;
                    }
                    Ok(None) => {}
                    Err(error) => tracing::warn!(
                        file_id = candidate.file_id,
                        %error,
                        "acquiring Dolby Vision file lease"
                    ),
                }
            }
            let Some((candidate, file_lease)) = selected else {
                let _ = slot_lease.release().await;
                break;
            };
            let manager = Arc::clone(&self);
            let capacity = Arc::clone(&capacity);
            workers.spawn(async move {
                // The file lease protects this identity; the slot lease
                // protects the cluster-wide I/O budget. Losing either proof
                // must stop the same tool process before a successor can use
                // the slot.
                let file_loss = file_lease.loss_token();
                let slot_loss = slot_lease.loss_token();
                let conversion_loss = CancellationToken::new();
                let cancel = conversion_loss.clone();
                let loss_watcher = tokio::spawn(async move {
                    tokio::select! {
                        () = file_loss.cancelled() => {}
                        () = slot_loss.cancelled() => {}
                    }
                    cancel.cancel();
                });
                manager
                    .process_dv_candidate(
                        capacity.as_ref(),
                        candidate.clone(),
                        keep_original,
                        &file_lease,
                        &conversion_loss,
                    )
                    .await;
                manager
                    .note_dv_conversion_visit(&candidate, keep_original)
                    .await;
                loss_watcher.abort();
                if let Err(error) = file_lease.release().await {
                    tracing::warn!(%error, "releasing Dolby Vision file lease");
                }
                if let Err(error) = slot_lease.release().await {
                    tracing::warn!(%error, "releasing Dolby Vision conversion slot");
                }
            });
        }
        if last_examined != cursor {
            // Best-effort cursor advance: failure repeats examined candidates
            // instead of skipping work, while job claims prevent duplication.
            crate::store_result::observe(
                crate::store_result::Operation::AdvanceDvQueueCursor,
                crate::store_result::Discard::BestEffort,
                self.store
                    .put_setting(&cursor_key, &last_examined.to_string())
                    .await,
            );
        }
        while let Some(result) = workers.join_next().await {
            if let Err(error) = result {
                tracing::warn!(%error, "Dolby Vision conversion worker panicked");
            }
        }
    }

    /// Look at one guardless committed conversion per worker tick. Publication
    /// prunes every full-size intermediate before the ledger commit, so this
    /// bounded pass only has to converge an owned marker directory left by a
    /// process crash during post-commit cleanup. The same file and slot leases
    /// as conversion work fence the filesystem mutation and its I/O budget.
    ///
    /// Once a listing shows that nothing is left of one, this process does not
    /// look at it again: that would wake its disk, and over NFS change its
    /// folder, for ever.
    async fn reconcile_one_committed_dv_cleanup(&self) {
        const CURSOR: &str = "jobs.dv_disk_committed_cleanup_cursor";
        const ROWS_PER_TICK: i64 = 256;

        let cursor_key = self.local_job_key(CURSOR);
        let cursor = self
            .store
            .get_setting(&cursor_key)
            .await
            .ok()
            .flatten()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        let mut due = None;
        let mut next = 0;
        for after in [cursor, 0] {
            let rows = match self
                .store
                .dv_committed_cleanup_candidates(after, ROWS_PER_TICK)
                .await
            {
                Ok(rows) => rows,
                Err(error) => {
                    tracing::warn!(%error, "selecting committed Dolby Vision cleanup candidate");
                    return;
                }
            };
            let full = rows.len() as i64 == ROWS_PER_TICK;
            next = rows.last().filter(|_| full).map_or(0, |row| row.file_id);
            let listed = rows
                .iter()
                .map(|row| DvRow::Committed(row.file_id))
                .collect();
            let asked = |row: &DvRow| matches!(row, DvRow::Committed(id) if *id > after && (!full || *id <= next));
            self.dv_disk_visits.keep_listed(asked, &listed);
            for cleanup in rows {
                let row = DvRow::Committed(cleanup.file_id);
                let revision = format!("{cleanup:?}");
                // Nothing can hold a film once the working directory is gone.
                if self.dv_disk_visits.is_over(&row, &revision)
                    || self.dv_disk_visits.rests(&row, &revision)
                        && !committed_dv_film_is_away(&cleanup).await
                {
                    continue;
                }
                due = Some((row, revision, cleanup.file_id));
                break;
            }
            if due.is_some() || full || after == 0 {
                break;
            }
        }
        let Some((row, revision, file_id)) = due else {
            if cursor != next {
                // Best-effort recovery cursor: a failed write only repeats the
                // bounded recovery inventory on the next tick.
                crate::store_result::observe(
                    crate::store_result::Operation::ResetDvRecoveryCursor,
                    crate::store_result::Discard::BestEffort,
                    self.store.put_setting(&cursor_key, &next.to_string()).await,
                );
            }
            return;
        };

        let mut slot_lease = None;
        for slot in 0..self.dv_disk_parallel().await {
            match self
                .acquire_job(format!("media:dv-disk-convert:{slot}"))
                .await
            {
                Ok(Some(lease)) => {
                    slot_lease = Some(lease);
                    break;
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(slot, %error, "acquiring committed Dolby Vision cleanup slot")
                }
            }
        }
        let Some(slot_lease) = slot_lease else {
            return;
        };
        let file_lease = match self
            .acquire_job(format!("media:dv-disk-convert:file:{file_id}"))
            .await
        {
            Ok(Some(lease)) => lease,
            Ok(None) => {
                let _ = slot_lease.release().await;
                return;
            }
            Err(error) => {
                tracing::warn!(file_id, %error, "acquiring committed Dolby Vision cleanup file lease");
                let _ = slot_lease.release().await;
                return;
            }
        };

        let file_loss = file_lease.loss_token();
        let slot_loss = slot_lease.loss_token();
        let cleanup_loss = CancellationToken::new();
        let cancel = cleanup_loss.clone();
        let loss_watcher = tokio::spawn(async move {
            tokio::select! {
                () = file_loss.cancelled() => {}
                () = slot_loss.cancelled() => {}
            }
            cancel.cancel();
        });
        match self.store.get_file(file_id).await {
            Ok(Some(file)) => {
                let why = match crate::dv_disk::cleanup_after_commit(&file, &cleanup_loss).await {
                    Ok(true) => None,
                    Ok(false) => Some("a recovery guard keeps its working directory".to_owned()),
                    Err(error) => Some(error),
                };
                // Without its lease this node proved nothing.
                match why {
                    _ if cleanup_loss.is_cancelled() => {}
                    None => self.dv_disk_visits.is_done(row, revision),
                    Some(why) => {
                        if self
                            .dv_disk_visits
                            .got_nowhere(row, revision, LEFTOVER_REST, &why)
                        {
                            tracing::warn!(file_id, %why, "a committed Dolby Vision conversion is not cleaned up yet");
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(file_id, %error, "reading committed Dolby Vision cleanup file");
                loss_watcher.abort();
                let _ = file_lease.release().await;
                let _ = slot_lease.release().await;
                return;
            }
        }
        loss_watcher.abort();
        if let Err(error) = file_lease.release().await {
            tracing::warn!(file_id, %error, "releasing committed Dolby Vision cleanup file lease");
        }
        if let Err(error) = slot_lease.release().await {
            tracing::warn!(file_id, %error, "releasing committed Dolby Vision cleanup slot");
        }
        if let Err(error) = self
            .store
            .put_setting(&cursor_key, &file_id.to_string())
            .await
        {
            tracing::warn!(file_id, %error, "advancing committed Dolby Vision cleanup cursor");
        }
    }

    /// Settle what the deletion of films left of their unfinished conversions:
    /// a film that is away from its path is put back, whatever happened to its
    /// row. Bounded by a page and by time, as most records have nothing on the
    /// disk; one that needs work ends the pass.
    async fn settle_lost_dv_conversions(&self) {
        const CURSOR: &str = "jobs.dv_disk_lost_conversion_cursor";
        const ROWS_PER_TICK: i64 = 32;
        const TIME_PER_TICK: Duration = Duration::from_secs(5);

        let cursor_key = self.local_job_key(CURSOR);
        let cursor = self
            .store
            .get_setting(&cursor_key)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let after = cursor
            .split_once(':')
            .and_then(|(id, path)| Some((id.parse::<i64>().ok()?, path)))
            .unwrap_or_default();
        let mut due = Vec::new();
        let mut next = String::new();
        for after in [after, (0, "")] {
            let page = match self
                .store
                .dv_lost_conversions(after, ROWS_PER_TICK, false)
                .await
            {
                Ok(page) => page,
                Err(error) => {
                    tracing::warn!(%error, "selecting Dolby Vision conversions of deleted films");
                    return;
                }
            };
            let last = (page.len() as i64 == ROWS_PER_TICK)
                .then(|| page.last())
                .flatten()
                .map(|lost| (lost.file_id, lost.source_path.clone()));
            next = last
                .as_ref()
                .map_or_else(String::new, |(id, path)| format!("{id}:{path}"));
            let asked = |row: &DvRow| {
                matches!(row, DvRow::Lost(id, path) if (*id, path.as_str()) > after
                    && last.as_ref().is_none_or(|(end, last)| (*id, path) <= (*end, last)))
            };
            self.dv_disk_visits
                .keep_listed(asked, &page.iter().map(lost_dv_row).collect());
            for lost in page {
                // Its revision has what is on the disk, but it costs a look
                // there, so only a row that was looked at needs it.
                let row = lost_dv_row(&lost);
                if !self.dv_disk_visits.knows(&row)
                    || !self
                        .dv_disk_visits
                        .rests(&row, &lost_dv_revision(&lost).await.0)
                {
                    due.push(lost);
                }
            }
            if !due.is_empty() || last.is_some() || after == (0, "") {
                break;
            }
        }
        if !due.is_empty() {
            let mut slot_lease = None;
            for slot in 0..self.dv_disk_parallel().await {
                match self
                    .acquire_job(format!("media:dv-disk-convert:{slot}"))
                    .await
                {
                    Ok(Some(lease)) => {
                        slot_lease = Some(lease);
                        break;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(slot, %error, "acquiring a slot for the conversion of a deleted film")
                    }
                }
            }
            let Some(slot_lease) = slot_lease else {
                return;
            };
            let started = Instant::now();
            for lost in due {
                self.settle_lost_dv_conversion(&lost, slot_lease.loss_token())
                    .await;
                if started.elapsed() > TIME_PER_TICK {
                    next = format!("{}:{}", lost.file_id, lost.source_path);
                    break;
                }
            }
            if let Err(error) = slot_lease.release().await {
                tracing::warn!(%error, "releasing the slot for the conversion of a deleted film");
            }
        }
        if cursor != next {
            // Best-effort cursor: a failed write only repeats a bounded page.
            crate::store_result::observe(
                crate::store_result::Operation::AdvanceLostDvCursor,
                crate::store_result::Discard::BestEffort,
                self.store.put_setting(&cursor_key, &next).await,
            );
        }
    }

    async fn settle_lost_dv_conversion(
        &self,
        lost: &plurx_core::store::DvLostConversion,
        slot_loss: CancellationToken,
    ) {
        let file_id = lost.file_id;
        let file_lease = match self
            .acquire_job(format!("media:dv-disk-convert:file:{file_id}"))
            .await
        {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(file_id, %error, "acquiring the file lease for the conversion of a deleted film");
                return;
            }
        };
        let file_loss = file_lease.loss_token();
        let loss = CancellationToken::new();
        let cancel = loss.clone();
        let loss_watcher = tokio::spawn(async move {
            tokio::select! {
                () = file_loss.cancelled() => {}
                () = slot_loss.cancelled() => {}
            }
            cancel.cancel();
        });
        let publisher = file_lease.publisher(self.store.as_ref());
        let settled = async {
            // Another node may have settled it, or a conversion have begun,
            // before this one had the lease.
            let Some(lost) = lost_dv_conversion(self.store.as_ref(), lost).await? else {
                return Ok(());
            };
            let row = lost_dv_row(&lost);
            let away = self.dv_disk_visits.away(&row);
            let left = crate::dv_disk::settle_lost_conversion(
                &crate::dv_disk::LostConversion {
                    file_id,
                    source_path: Path::new(&lost.source_path),
                    library_paths: &lost.library_paths,
                    is_live: lost.is_live,
                    has_guard: lost.has_guard,
                    away: away.as_ref(),
                },
                self.coordinator.node_id(),
                &loss,
            )
            .await;
            if loss.is_cancelled() {
                // Without its lease this node proved nothing.
                return Ok(());
            }
            let Err(crate::dv_disk::NotSettled { why, away }) = left else {
                publisher
                    .settle_dv_lost_conversion(file_id, &lost.source_path, None)
                    .await?;
                self.dv_disk_visits.forget(&row);
                return Ok(());
            };
            let (revision, has_film) = lost_dv_revision(&lost).await;
            let longest = match (&away, has_film) {
                // The film is there and has only to be moved.
                (Some(_), _) => Duration::ZERO,
                (None, true) => LEFTOVER_REST,
                (None, false) => CONVERSION_REST,
            };
            let is_news = self
                .dv_disk_visits
                .got_nowhere(row.clone(), revision, longest, &why);
            if let Some(away) = away {
                self.dv_disk_visits.is_away(&row, away);
            }
            if is_news && !lost.is_live {
                tracing::warn!(file_id, path = %lost.source_path, %why, "the unfinished Dolby Vision conversion of a deleted film is not settled yet");
                // Only then: nodes may see different troubles.
                if lost.problem.as_deref() != Some(why.as_str()) {
                    publisher
                        .settle_dv_lost_conversion(file_id, &lost.source_path, Some(&why))
                        .await?;
                }
            }
            Ok::<_, StoreError>(())
        }
        .await;
        if let Err(error) = settled {
            tracing::warn!(file_id, %error, "settling the conversion of a deleted film");
        }
        loss_watcher.abort();
        if let Err(error) = file_lease.release().await {
            tracing::warn!(file_id, %error, "releasing the file lease for the conversion of a deleted film");
        }
    }

    /// Converge exactly one non-cascading recovery guard whose file/conversion
    /// row is gone. This runs before tool capability checks: retiring a guard
    /// after confirmed scan deletion must not depend on dovi_tool or mkvmerge.
    async fn reconcile_one_dv_recovery_guard(&self) {
        const CURSOR: &str = "jobs.dv_disk_recovery_guard_cursor";
        const GUARDS_PER_TICK: i64 = 32;

        let cursor_key = self.local_job_key(CURSOR);
        let cursor = self
            .store
            .get_setting(&cursor_key)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let mut due = None;
        let mut next = String::new();
        for after in [cursor.as_str(), ""] {
            let guards = match self
                .store
                .dv_recovery_guard_orphans(after, GUARDS_PER_TICK)
                .await
            {
                Ok(guards) => guards,
                Err(error) => {
                    tracing::warn!(%error, "selecting orphaned Dolby Vision recovery guard");
                    return;
                }
            };
            let full = guards.len() as i64 == GUARDS_PER_TICK;
            let last = guards.last().filter(|_| full);
            next = last.map_or_else(String::new, |guard| guard.guard_id.clone());
            let listed = guards
                .iter()
                .map(|guard| DvRow::Guard(guard.guard_id.clone()))
                .collect();
            let asked = |row: &DvRow| matches!(row, DvRow::Guard(id) if id.as_str() > after && (!full || *id <= next));
            self.dv_disk_visits.keep_listed(asked, &listed);
            // A rest keeps no film away: this never puts one back.
            due = guards.into_iter().find(|guard| {
                let row = DvRow::Guard(guard.guard_id.clone());
                !self.dv_disk_visits.rests(&row, &format!("{guard:?}"))
            });
            if due.is_some() || full || after.is_empty() {
                break;
            }
        }
        let Some(guard) = due else {
            if cursor != next {
                // Best-effort guard cursor: failed persistence repeats a
                // bounded scan and cannot lose a recovery guard.
                crate::store_result::observe(
                    crate::store_result::Operation::ResetDvGuardCursor,
                    crate::store_result::Discard::BestEffort,
                    self.store.put_setting(&cursor_key, &next).await,
                );
            }
            return;
        };
        let file_id = guard.file_id;
        let mut slot_lease = None;
        for slot in 0..self.dv_disk_parallel().await {
            match self
                .acquire_job(format!("media:dv-disk-convert:{slot}"))
                .await
            {
                Ok(Some(lease)) => {
                    slot_lease = Some(lease);
                    break;
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(slot, %error, "acquiring Dolby Vision recovery-guard cleanup slot")
                }
            }
        }
        let Some(slot_lease) = slot_lease else {
            return;
        };
        let file_lease = match self
            .acquire_job(format!("media:dv-disk-convert:file:{file_id}"))
            .await
        {
            Ok(Some(lease)) => lease,
            Ok(None) => {
                let _ = slot_lease.release().await;
                return;
            }
            Err(error) => {
                tracing::warn!(file_id, %error, "acquiring Dolby Vision recovery-guard file lease");
                let _ = slot_lease.release().await;
                return;
            }
        };
        let file_loss = file_lease.loss_token();
        let slot_loss = slot_lease.loss_token();
        let cleanup_loss = CancellationToken::new();
        let cancel = cleanup_loss.clone();
        let loss_watcher = tokio::spawn(async move {
            tokio::select! {
                () = file_loss.cancelled() => {}
                () = slot_loss.cancelled() => {}
            }
            cancel.cancel();
        });
        let publisher = file_lease.publisher(self.store.as_ref());
        let cleanup = async {
            let mut state = guard.state;
            if matches!(
                state,
                DvRecoveryGuardState::Intent | DvRecoveryGuardState::Active
            ) {
                crate::dv_disk::remove_orphan_recovery_guard(
                    guard.file_id,
                    &guard.source_path,
                    &guard.recovery_path,
                    &guard.guard_id,
                    self.coordinator.node_id(),
                    &cleanup_loss,
                )
                .await
                .map_err(StoreError::Task)?;
                if cleanup_loss.is_cancelled() {
                    return Err(StoreError::Task(
                        "recovery-guard lease was lost before recording guard removal".to_owned(),
                    ));
                }
                if !publisher
                    .advance_dv_recovery_guard(
                        &guard.guard_id,
                        state,
                        DvRecoveryGuardState::GuardRemoved,
                        clock_ms(),
                    )
                    .await?
                {
                    return Err(StoreError::Task(
                        "recovery-guard ledger refused guard removal".to_owned(),
                    ));
                }
                state = DvRecoveryGuardState::GuardRemoved;
            }
            if state == DvRecoveryGuardState::GuardRemoved {
                crate::dv_disk::remove_orphan_recovery_scratch(
                    guard.file_id,
                    &guard.source_path,
                    &guard.guard_id,
                    self.coordinator.node_id(),
                    &cleanup_loss,
                )
                .await
                .map_err(StoreError::Task)?;
                if cleanup_loss.is_cancelled() {
                    return Err(StoreError::Task(
                        "recovery-guard lease was lost before recording scratch removal".to_owned(),
                    ));
                }
                if !publisher
                    .advance_dv_recovery_guard(
                        &guard.guard_id,
                        DvRecoveryGuardState::GuardRemoved,
                        DvRecoveryGuardState::ScratchRemoved,
                        clock_ms(),
                    )
                    .await?
                {
                    return Err(StoreError::Task(
                        "recovery-guard ledger refused scratch removal".to_owned(),
                    ));
                }
                state = DvRecoveryGuardState::ScratchRemoved;
            }
            if state == DvRecoveryGuardState::ScratchRemoved && cleanup_loss.is_cancelled() {
                return Err(StoreError::Task(
                    "recovery-guard lease was lost before terminal row deletion".to_owned(),
                ));
            }
            if state == DvRecoveryGuardState::ScratchRemoved {
                // Keep the mounted source-parent capability alive through the
                // fenced Store mutation. An empty underlying mount point must
                // never make a missing scratch path authoritative.
                let _tombstone = crate::dv_disk::attest_orphan_recovery_tombstone(
                    guard.file_id,
                    &guard.source_path,
                    &guard.guard_id,
                )
                .await
                .map_err(StoreError::Task)?;
                if cleanup_loss.is_cancelled() {
                    return Err(StoreError::Task(
                        "recovery-guard lease was lost after tombstone attestation".to_owned(),
                    ));
                }
                if !publisher.delete_dv_recovery_guard(&guard.guard_id).await? {
                    return Err(StoreError::Task(
                        "recovery-guard ledger refused terminal row deletion".to_owned(),
                    ));
                }
            }
            Ok::<_, StoreError>(())
        }
        .await;
        let row = DvRow::Guard(guard.guard_id.clone());
        match cleanup {
            Ok(()) => self.dv_disk_visits.forget(&row),
            Err(error) => {
                // A step that was done has changed the row, which is then due.
                let revision = format!("{guard:?}");
                let why = error.to_string();
                if self
                    .dv_disk_visits
                    .got_nowhere(row, revision, LEFTOVER_REST, &why)
                {
                    tracing::warn!(file_id, guard_id = %guard.guard_id, %error, "reconciling orphaned Dolby Vision recovery guard");
                }
            }
        }
        loss_watcher.abort();
        if let Err(error) = file_lease.release().await {
            tracing::warn!(file_id, %error, "releasing Dolby Vision recovery-guard file lease");
        }
        if let Err(error) = slot_lease.release().await {
            tracing::warn!(file_id, %error, "releasing Dolby Vision recovery-guard cleanup slot");
        }
        if let Err(error) = self.store.put_setting(&cursor_key, &guard.guard_id).await {
            tracing::warn!(file_id, %error, "advancing Dolby Vision recovery-guard cursor");
        }
    }

    /// Read-only queue explanation from stored title facts and fit rows. The
    /// status API never captures a helper or probes media on a poll.
    pub async fn disk_refit_waiting_reason(
        &self,
        file_id: i64,
    ) -> Result<Option<&'static str>, StoreError> {
        use plurx_core::scan::dv_title::{DvTitleStats, TitleConstant, TitleElKind};
        let Some(document) = self.store.get_file_probe_json(file_id).await? else {
            return Ok(Some("Waiting for complete-title Dolby Vision scan"));
        };
        let Some(stats) = DvTitleStats::from_probe_json(&document).filter(|s| s.complete) else {
            return Ok(Some("Waiting for complete-title Dolby Vision scan"));
        };
        match stats.el_kind {
            TitleConstant::Consistent(TitleElKind::Mel) => Ok(None),
            TitleConstant::Consistent(TitleElKind::Fel) => {
                // A quick fit's table says nothing about discarding the EL.
                let table = self.store.dv_refit_curves(file_id).await?.filter(|table| {
                    table.title.fit_version
                        != plurx_core::transcode::dv_refit_quick::QUICK_FIT_VERSION
                });
                if table
                    .as_ref()
                    .is_some_and(|table| refit_keeps_el(&table.title))
                {
                    Ok(Some(EL_PAIRING_KEEPS_EL))
                } else if table.is_some() {
                    Ok(Some(
                        "Waiting for conversion slot and current F+ fit verification",
                    ))
                } else {
                    Ok(Some(
                        "Waiting for F+ fit or recorded content refusal before EL discard",
                    ))
                }
            }
            _ => Ok(Some(
                "Waiting for consistent FEL or MEL title classification",
            )),
        }
    }

    // A queued disk request is itself a fitting consumer. The title scanner
    // must first identify every displayed RPU as FEL or MEL; a legacy recipe
    // fact cannot authorize deletion of the enhancement layer.
    async fn disk_refit_title(
        &self,
        file_id: i64,
    ) -> Result<(String, plurx_core::scan::dv_title::DvTitleStats), String> {
        use plurx_core::scan::dv_title::DvTitleStats;
        let document = self
            .store
            .get_file_probe_json(file_id)
            .await
            .map_err(|e| format!("reading title facts for disk conversion: {e}"))?
            .ok_or("complete title facts are not yet available")?;
        let stats = DvTitleStats::from_probe_json(&document)
            .filter(|stats| stats.complete)
            .ok_or("complete title facts are not yet available")?;
        Ok((document, stats))
    }

    #[cfg(target_os = "linux")]
    async fn disk_refit_ready(
        &self,
        file: &MediaFile,
    ) -> Result<
        Option<(
            plurx_core::store::dv_refit_jobs::RefitCurveTable,
            DiskRefitHelper,
        )>,
        String,
    > {
        use plurx_core::scan::dv_title::{TitleConstant, TitleElKind};
        let (document, stats) = self.disk_refit_title(file.id).await?;
        match stats.el_kind {
            TitleConstant::Consistent(TitleElKind::Mel) => return Ok(None),
            TitleConstant::Consistent(TitleElKind::Fel) => {}
            _ => return Err("waiting for a complete, consistent FEL or MEL title scan".into()),
        }
        let probe: serde_json::Value =
            serde_json::from_str(&document).map_err(|_| "invalid title probe document")?;
        let video_index = probe
            .get("streams")
            .and_then(serde_json::Value::as_array)
            .and_then(|streams| {
                streams.iter().find(|stream| {
                    stream.get("codec_type").and_then(serde_json::Value::as_str) == Some("video")
                        && stream
                            .get("disposition")
                            .and_then(|value| value.get("attached_pic"))
                            .and_then(serde_json::Value::as_i64)
                            .unwrap_or(0)
                            == 0
                })
            })
            .and_then(|stream| stream.get("index"))
            .and_then(serde_json::Value::as_u64)
            .and_then(|index| i64::try_from(index).ok())
            .ok_or("waiting for selected FEL video stream")?;
        let table = self
            .store
            .dv_refit_curves(file.id)
            .await
            .map_err(|e| format!("reading F+ curves for disk conversion: {e}"))?
            .ok_or("waiting for a current F+ fit or recorded content refusal")?;
        let (helper_identity, tools) = DiskRefitHelper::capture().await?;
        if table.superseded_at_ms.is_some()
            || table.title.source_size != file.size
            || table.title.source_mtime != file.mtime
            || table.title.video_index != video_index
            || table.title.helper_identity != helper_identity
            || table.title.fit_version != plurx_core::transcode::dv_refit::FIT_VERSION
        {
            return Err("waiting for a current F+ fit for this source, stream and helper".into());
        }
        if refit_keeps_el(&table.title) {
            return Err(EL_PAIRING_KEEPS_EL.into());
        }
        // Identity and a content refusal are terminal fit outcomes too, and
        // the plain dovi_tool conversion is correct for both while they are
        // current. A pairing refusal is not one of them (`refit_keeps_el`).
        Ok(Some((table, tools)))
    }

    async fn process_dv_candidate(
        &self,
        capacity: &dyn crate::dv_disk::DvDiskCapacity,
        candidate: DvConversionCandidate,
        keep_original: bool,
        lease: &ActiveJobLease,
        loss: &CancellationToken,
    ) {
        let DvConversionCandidate {
            file_id,
            library_id,
            ..
        } = candidate;
        let publisher = lease.publisher(self.store.as_ref());
        let Some(file) = (match self.store.get_file(file_id).await {
            Ok(file) => file,
            Err(error) => {
                tracing::warn!(file_id, %error, "reading Dolby Vision source row");
                return;
            }
        }) else {
            return;
        };
        let Some(ledger) = (match self.store.dv_conversion(file_id).await {
            Ok(row) => row,
            Err(error) => {
                tracing::warn!(file_id, %error, "reading Dolby Vision conversion ledger");
                return;
            }
        }) else {
            return;
        };

        let held_before = ledger.error.as_deref();
        let verified = if ledger.state == DvConversionState::Verified {
            let Some(bytes_after) = ledger.bytes_after else {
                tracing::warn!(
                    file_id,
                    "verified Dolby Vision row has no verified byte count"
                );
                return;
            };
            match self
                .settle_verified_dv_conversion(
                    &publisher,
                    &file,
                    library_id,
                    ledger.el_type.as_deref(),
                    ledger.error.as_deref(),
                    loss,
                )
                .await
            {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => {
                    self.hold_dv_conversion(&publisher, &file, held_before, &error, loss)
                        .await;
                    return;
                }
            }
            if let Err(error) = self.begin_dv_recovery_guard_intent(&publisher, &file).await {
                self.hold_dv_conversion(
                    &publisher,
                    &file,
                    held_before,
                    &format!("recording the recovery-guard intent: {error}"),
                    loss,
                )
                .await;
                return;
            }
            let published_recovery_error = match crate::dv_disk::recover_published(
                capacity,
                &file,
                self.coordinator.node_id(),
                bytes_after,
                loss,
            )
            .await
            {
                Ok(crate::dv_disk::PublicationOutcome::Published(published)) => {
                    if let Err(error) = self
                        .finish_dv_publication(&publisher, &file, *published, loss)
                        .await
                    {
                        self.hold_dv_conversion(
                            &publisher,
                            &file,
                            held_before,
                            &error.to_string(),
                            loss,
                        )
                        .await;
                    }
                    return;
                }
                Ok(crate::dv_disk::PublicationOutcome::SafelyRolledBack { reason }) => {
                    if let Err(error) = self
                        .finish_dv_safe_rollback(capacity, &publisher, &file, loss, &reason)
                        .await
                    {
                        self.hold_dv_conversion(
                            &publisher,
                            &file,
                            held_before,
                            &format!("{reason}; recording the rollback: {error}"),
                            loss,
                        )
                        .await;
                    }
                    return;
                }
                Err(error) => Some(error),
            };
            match crate::dv_disk::verify_existing(
                capacity,
                &file,
                self.coordinator.node_id(),
                loss,
                ledger.el_type.as_deref().and_then(|value| match value {
                    "mel" => Some("mel"),
                    "fel" => Some("fel"),
                    _ => None,
                }),
                bytes_after,
            )
            .await
            {
                Ok(verified) => verified,
                Err(error) => {
                    // A verified row may own the only recoverable original in
                    // sibling scratch. A transient probe/read failure must not
                    // turn that recovery state into a retryable fresh queue
                    // entry, which could then strand the staged source. Leave
                    // the row verified so the next leased pass resumes the
                    // same publication artifacts.
                    let error = match published_recovery_error {
                        Some(recovery) => format!("{recovery}; {error}"),
                        None => error,
                    };
                    self.hold_dv_conversion(&publisher, &file, held_before, &error, loss)
                        .await;
                    return;
                }
            }
        } else {
            match self.store.dv_conversion_eligible(file_id).await {
                Ok(true) => {}
                Ok(false) => {
                    self.fail_dv_conversion(
                        &publisher,
                        &file,
                        loss,
                        "file is no longer an eligible Profile 7 Matroska source",
                    )
                    .await;
                    return;
                }
                Err(error) => {
                    tracing::warn!(file_id, %error, "rechecking Dolby Vision conversion eligibility");
                    return;
                }
            }
            match crate::fragment_index_cluster::inspect_source(&file).await {
                Ok(_) => {}
                Err(error) => {
                    self.fail_dv_conversion(&publisher, &file, loss, &error)
                        .await;
                    return;
                }
            };
            #[cfg(target_os = "linux")]
            let fitted = match self.disk_refit_ready(&file).await {
                Ok(fitted) => fitted,
                Err(waiting) => {
                    tracing::info!(file_id, %waiting, "Dolby Vision disk conversion remains queued");
                    return;
                }
            };
            #[cfg(not(target_os = "linux"))]
            {
                use plurx_core::scan::dv_title::{TitleConstant, TitleElKind};
                let ready = self
                    .disk_refit_title(file.id)
                    .await
                    .and_then(|(_, stats)| match stats.el_kind {
                        TitleConstant::Consistent(TitleElKind::Mel) => Ok(()),
                        TitleConstant::Consistent(TitleElKind::Fel) => {
                            Err("waiting for a Linux host with the F+ helper".into())
                        }
                        _ => Err("waiting for a complete, consistent FEL or MEL title scan".into()),
                    });
                if let Err(waiting) = ready {
                    tracing::info!(file_id, %waiting, "Dolby Vision disk conversion remains queued");
                    return;
                }
            }
            #[cfg(target_os = "linux")]
            let fitted_input = fitted
                .as_ref()
                .and_then(|(table, tools)| tools.scanner().map(|scanner| (table, scanner)));
            #[cfg(not(target_os = "linux"))]
            let fitted_input = None;
            // It may have waited for long since its folder was asked.
            if self
                .hold_unstarted_dv_conversion(&candidate, lease, true)
                .await
            {
                return;
            }
            match publisher
                .mark_dv_conversion_running(file_id, file.size)
                .await
            {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => {
                    tracing::warn!(file_id, %error, "claiming Dolby Vision ledger row");
                    return;
                }
            }
            let tools = crate::dv_disk::DvDiskTools::from_environment();
            let verified = match crate::dv_disk::build_and_verify(
                capacity,
                &tools,
                &file,
                self.coordinator.node_id(),
                loss,
                keep_original,
                fitted_input,
            )
            .await
            {
                Ok(verified) => verified,
                Err(crate::dv_disk::ConversionError::Deferred(reason)) => {
                    // The file is not at fault: its row stays `running`, as
                    // after a crash, and a later pass selects it again. Until
                    // then progress counts it as running. Only the scratch is
                    // dropped.
                    if !loss.is_cancelled() {
                        crate::dv_disk::cleanup_after_failure(&file, loss).await;
                    }
                    tracing::info!(file_id, %reason, "Dolby Vision conversion deferred");
                    return;
                }
                Err(crate::dv_disk::ConversionError::Failed(error)) => {
                    self.fail_dv_conversion(&publisher, &file, loss, &error)
                        .await;
                    return;
                }
            };
            if loss.is_cancelled() {
                return;
            }
            #[cfg(target_os = "linux")]
            if let Some((table, tools)) = &fitted {
                let still_current = tools.is_current().await
                    && self
                        .store
                        .dv_refit_curves(file.id)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|current| {
                            current.superseded_at_ms.is_none()
                                && current.title.curve_digest == table.title.curve_digest
                                && current.title.helper_identity == table.title.helper_identity
                        });
                if !still_current {
                    self.fail_dv_conversion(
                        &publisher,
                        &file,
                        loss,
                        "F+ fit or helper changed before disk publication",
                    )
                    .await;
                    return;
                }
            }
            match publisher
                .mark_dv_conversion_verified(file_id, verified.el_type, verified.bytes_after)
                .await
            {
                Ok(true) => {}
                Ok(false) => {
                    self.fail_dv_conversion(
                        &publisher,
                        &file,
                        loss,
                        "ledger refused the running-to-verified transition",
                    )
                    .await;
                    return;
                }
                Err(error) => {
                    tracing::warn!(file_id, %error, "recording verified Dolby Vision replacement");
                    return;
                }
            }
            // The settings may have changed during the hours this took.
            match self
                .settle_verified_dv_conversion(
                    &publisher,
                    &file,
                    library_id,
                    verified.el_type,
                    None,
                    loss,
                )
                .await
            {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => {
                    self.hold_dv_conversion(&publisher, &file, None, &error, loss)
                        .await;
                    return;
                }
            }
            verified
        };

        if let Err(error) = self.begin_dv_recovery_guard_intent(&publisher, &file).await {
            tracing::warn!(file_id, %error, "recording Dolby Vision recovery-guard intent");
            return;
        }
        // The object version captured before the long pipeline is checked
        // again immediately before the first source rename.
        let published = match crate::dv_disk::publish_verified(
            capacity,
            &file,
            self.coordinator.node_id(),
            loss,
            verified.bytes_after,
        )
        .await
        {
            Ok(crate::dv_disk::PublicationOutcome::Published(published)) => *published,
            Ok(crate::dv_disk::PublicationOutcome::SafelyRolledBack { reason }) => {
                if let Err(error) = self
                    .finish_dv_safe_rollback(capacity, &publisher, &file, loss, &reason)
                    .await
                {
                    self.hold_dv_conversion(
                        &publisher,
                        &file,
                        held_before,
                        &format!("{reason}; recording the rollback: {error}"),
                        loss,
                    )
                    .await;
                }
                return;
            }
            Err(error) => {
                self.hold_dv_conversion(&publisher, &file, held_before, &error, loss)
                    .await;
                return;
            }
        };
        if published.bytes_after != verified.bytes_after {
            tracing::warn!(
                file_id,
                verified = verified.bytes_after,
                published = published.bytes_after,
                "published Dolby Vision size changed after verification"
            );
            return;
        }
        if let Err(error) = self
            .finish_dv_publication(&publisher, &file, published, loss)
            .await
        {
            self.hold_dv_conversion(&publisher, &file, held_before, &error.to_string(), loss)
                .await;
        }
    }

    /// Everything that can still change a verified conversion before its
    /// publication moves the film. `false` when it ended here; an error holds
    /// the row for a later pass. Once the replacement is published, it finishes
    /// under the choice it recorded.
    async fn settle_verified_dv_conversion(
        &self,
        publisher: &PublicationStore<'_>,
        file: &MediaFile,
        library_id: i64,
        el_type: Option<&str>,
        held_before: Option<&str>,
        loss: &CancellationToken,
    ) -> Result<bool, String> {
        let node_id = self.coordinator.node_id();
        // First, as the film may still have the wrong name for all that
        // follows. Only a node that moved by links leaves such a move, always
        // with the original to be kept.
        crate::dv_disk::finish_interrupted_move(file, loss).await?;
        if let Some(reason) = crate::dv_disk::replaced_after_rollback(file, node_id, loss).await? {
            self.end_replaced_dv_rollback(publisher, file, loss, &reason)
                .await
                .map_err(|error| format!("{reason}; recording that: {error}"))?;
            return Ok(false);
        }
        // Another node may reach these films over another mount, and have begun
        // what this one can neither finish nor undo. Moves by links never
        // delete an original, so they cannot finish that choice either.
        let begun = crate::dv_disk::verified_conversion(file).await?;
        if !begun.untouched {
            match self.how_dv_films_move(file, loss).await? {
                FilmMoves::ByRename => {}
                FilmMoves::ByLinks if begun.keep_original => {}
                FilmMoves::ByLinks => return Err(DV_HELD_DISCARD_BEGUN.to_owned()),
                FilmMoves::Refused => return Err(DV_HELD_BEGUN_ELSEWHERE.to_owned()),
            }
        }
        let returned = crate::dv_disk::return_unpublished_original(file, node_id, loss).await?;
        if crate::dv_disk::replacement_is_lost(file, node_id, returned, loss).await? {
            let reason = "the finished replacement disappeared before it was published; the film is at its path";
            self.end_untouched_dv_conversion(publisher, file, loss, reason)
                .await
                .map_err(|error| format!("{reason}; recording that: {error}"))?;
            return Ok(false);
        }
        let conversion = crate::dv_disk::verified_conversion(file).await?;
        let mut keep_original = conversion.keep_original;
        if conversion.untouched {
            if let Some(waits) = self
                .unmoved_dv_conversion_waits(library_id, file, loss)
                .await?
            {
                return Err(waits);
            }
            if held_before.is_some_and(|reason| reason.starts_with(DV_HELD_UNMOVED)) {
                publisher
                    .note_dv_conversion_held(file.id, None)
                    .await
                    .map_err(|error| format!("clearing the held reason: {error}"))?;
            }
            let ended = match crate::dv_disk::verified_source_change(
                file,
                self.coordinator.node_id(),
                loss,
            )
            .await?
            {
                Some(changed) => Some(format!("the film changed after its conversion: {changed}")),
                None => self
                    .verified_fit_refusal(file.id, el_type, &conversion)
                    .await?
                    .map(str::to_owned),
            };
            if let Some(reason) = ended {
                self.end_untouched_dv_conversion(publisher, file, loss, &reason)
                    .await
                    .map_err(|error| format!("{reason}; recording that: {error}"))?;
                return Ok(false);
            }
            if !keep_original
                && (!conversion.publication_checked
                    || self.dv_disk_keep_original().await
                    || self.how_dv_films_move(file, loss).await? != FilmMoves::ByRename)
            {
                crate::dv_disk::keep_verified_original(file, loss).await?;
                keep_original = true;
            }
        }
        // The manifest is rewritten first, so a stop between the two leaves an
        // intent that no longer matches it. The commit would refuse that.
        if keep_original {
            self.retire_dv_recovery_guard_intent(publisher, file.id)
                .await
                .map_err(|error| format!("retiring the recovery-guard intent: {error}"))?;
        }
        Ok(true)
    }

    async fn dv_disk_mode_is_off(&self, library_id: i64) -> Result<bool, StoreError> {
        // The document lists only libraries that are not Off.
        Ok(!self.dv_disk_modes().await?.contains_key(&library_id))
    }

    /// Why a conversion that has moved nothing must wait, told without reading
    /// the film or its replacement: a held row costs this on every pass.
    async fn unmoved_dv_conversion_waits(
        &self,
        library_id: i64,
        file: &MediaFile,
        loss: &CancellationToken,
    ) -> Result<Option<String>, String> {
        if self
            .dv_disk_mode_is_off(library_id)
            .await
            .map_err(|error| format!("reading the library's conversion mode: {error}"))?
        {
            return Ok(Some(DV_HELD_WHILE_OFF.to_owned()));
        }
        let refusal =
            crate::dv_disk::publication_refusal(file, self.coordinator.node_id(), loss).await?;
        if refusal.is_some() {
            return Ok(refusal);
        }
        Ok(
            (self.how_dv_films_move(file, loss).await? == FilmMoves::Refused)
                .then(|| DV_HELD_WITHOUT_EXCLUSIVE_RENAME.to_owned()),
        )
    }

    /// Whether the film's filesystem refused an exclusive rename within the
    /// last hour. Until that is over it is not asked again.
    fn dv_refusal_is_known(&self, filesystem: u64) -> bool {
        self.dv_disk_refusing
            .lock()
            .expect("refusing filesystems")
            .get(&filesystem)
            .is_some_and(|asked| asked.elapsed() < DV_REFUSAL_REST)
    }

    async fn how_dv_films_move(
        &self,
        file: &MediaFile,
        loss: &CancellationToken,
    ) -> Result<FilmMoves, String> {
        let filesystem = crate::dv_disk::film_filesystem(file).await?;
        if self.dv_refusal_is_known(filesystem) {
            return Ok(FilmMoves::Refused);
        }
        let moves = crate::dv_disk::how_films_move(file, loss).await?;
        let mut refusing = self.dv_disk_refusing.lock().expect("refusing filesystems");
        if moves == FilmMoves::Refused {
            refusing.insert(filesystem, Instant::now());
        } else {
            refusing.remove(&filesystem);
        }
        Ok(moves)
    }

    /// Asking means to write in the film's folder. A film can wait for its F+
    /// fit for as long as there is none, so a folder that was once found good
    /// is not asked again for it before the conversion starts.
    async fn an_unstarted_dv_film_can_move(
        &self,
        file: &MediaFile,
        starts_now: bool,
        loss: &CancellationToken,
    ) -> Result<bool, String> {
        let filesystem = crate::dv_disk::film_filesystem(file).await?;
        let folder = file.path.parent().unwrap_or(&file.path).to_owned();
        if !starts_now {
            let moving = self.dv_disk_moving.lock().expect("moving folders");
            if moving.get(&file.id) == Some(&(folder.clone(), filesystem)) {
                return Ok(true);
            }
        }
        let moves = self.how_dv_films_move(file, loss).await;
        let can_move = moves
            .as_ref()
            .is_ok_and(|moves| *moves != FilmMoves::Refused);
        let mut moving = self.dv_disk_moving.lock().expect("moving folders");
        if can_move && !starts_now {
            moving.insert(file.id, (folder, filesystem));
        } else {
            moving.remove(&file.id);
        }
        moves.map(|_| can_move)
    }

    /// Drop what is remembered of conversions that are not open any more, of
    /// those that the last question to the database was about.
    fn forget_ended_dv_conversions(
        &self,
        after: i64,
        last: Option<i64>,
        open: &[DvConversionCandidate],
    ) {
        let asked = |id: i64| id > after && last.is_none_or(|last| id <= last);
        let open: HashSet<i64> = open.iter().map(|open| open.file_id).collect();
        let listed = open.iter().map(|id| DvRow::Conversion(*id)).collect();
        self.dv_disk_visits.keep_listed(
            |row| matches!(row, DvRow::Conversion(id) if asked(*id)),
            &listed,
        );
        self.dv_disk_moving
            .lock()
            .expect("moving folders")
            .retain(|id, _| !asked(*id) || open.contains(id));
    }

    /// All that a held conversion depends on: what the database knows, but not
    /// what an earlier look wrote there, which may differ each time, and the
    /// film as a plain look at its path has it. `None` if no film is there.
    async fn dv_conversion_revision(
        &self,
        candidate: &DvConversionCandidate,
        keep_original: bool,
    ) -> Option<(plurx_core::store::DvConversion, String)> {
        let row = self.store.dv_conversion(candidate.file_id).await.ok()??;
        let file = self.store.get_file(candidate.file_id).await.ok()??;
        let off = self.dv_disk_mode_is_off(candidate.library_id).await.ok()?;
        let film = (
            &file.path,
            file.size,
            file.mtime,
            seen_dv_film(&file.path).await?,
        );
        let attempt = (row.state, row.queued_at_ms, row.bytes_after);
        let revision = format!("{attempt:?} {film:?} {off} {keep_original}");
        Some((row, revision))
    }

    /// Whether the last looks at a conversion left it as it was, and it is not
    /// yet time for the next one. It then needs no lease.
    async fn dv_conversion_rests(
        &self,
        candidate: &DvConversionCandidate,
        keep_original: bool,
    ) -> bool {
        let row = DvRow::Conversion(candidate.file_id);
        self.dv_disk_visits.knows(&row)
            && self
                .dv_conversion_revision(candidate, keep_original)
                .await
                .is_some_and(|(_, revision)| self.dv_disk_visits.rests(&row, &revision))
    }

    /// Remember a look at a conversion that is still held after it. One that
    /// waits without its folder being looked at needs no rest. One whose film or
    /// original is not in its place, or may not be, gets none: it is tried in
    /// every pass, by every node.
    async fn note_dv_conversion_visit(
        &self,
        candidate: &DvConversionCandidate,
        keep_original: bool,
    ) {
        const REFUSED: [&str; 3] = [
            DV_NOT_STARTED_WITHOUT_EXCLUSIVE_RENAME,
            DV_HELD_WITHOUT_EXCLUSIVE_RENAME,
            DV_HELD_BEGUN_ELSEWHERE,
        ];
        let row = DvRow::Conversion(candidate.file_id);
        let original_is_in_place = self
            .dv_disk_visits
            .take_original_is_in_place(candidate.file_id);
        let held = self
            .dv_conversion_revision(candidate, keep_original)
            .await
            .and_then(|(ledger, revision)| {
                let open = matches!(
                    ledger.state,
                    DvConversionState::Queued
                        | DvConversionState::Running
                        | DvConversionState::Verified
                );
                let why = ledger.error.filter(|_| open)?;
                let waits =
                    why == DV_HELD_WHILE_OFF || REFUSED.iter().any(|said| why.starts_with(said));
                let moved = ledger.state == DvConversionState::Verified && !original_is_in_place;
                (!waits && !moved).then_some((revision, why))
            });
        match held {
            Some((revision, why)) => {
                // The row itself says why.
                self.dv_disk_visits
                    .got_nowhere(row, revision, CONVERSION_REST, &why);
            }
            None => self.dv_disk_visits.forget(&row),
        }
    }

    /// Whether a row already says that its filesystem refuses the move, and
    /// that is not to be asked again yet. It then needs no lease.
    async fn dv_conversion_stays_refused(&self, candidate: &DvConversionCandidate) -> bool {
        let Ok(Some(row)) = self.store.dv_conversion(candidate.file_id).await else {
            return false;
        };
        let said = match row.state {
            DvConversionState::Queued | DvConversionState::Running => {
                [DV_NOT_STARTED_WITHOUT_EXCLUSIVE_RENAME; 2]
            }
            _ => [DV_HELD_WITHOUT_EXCLUSIVE_RENAME, DV_HELD_BEGUN_ELSEWHERE],
        };
        if !row
            .error
            .is_some_and(|error| said.iter().any(|said| error.starts_with(said)))
        {
            return false;
        }
        let Ok(Some(file)) = self.store.get_file(candidate.file_id).await else {
            return false;
        };
        crate::dv_disk::film_filesystem(&file)
            .await
            .is_ok_and(|filesystem| self.dv_refusal_is_known(filesystem))
    }

    /// Leave a film queued whose conversion could not be published, before any
    /// work is done for it, and say why. It starts by itself in the pass that
    /// finds the filesystem able to move it.
    async fn hold_unstarted_dv_conversion(
        &self,
        candidate: &DvConversionCandidate,
        lease: &ActiveJobLease,
        starts_now: bool,
    ) -> bool {
        let (Ok(Some(file)), Ok(Some(ledger))) = (
            self.store.get_file(candidate.file_id).await,
            self.store.dv_conversion(candidate.file_id).await,
        ) else {
            return false;
        };
        if !matches!(
            ledger.state,
            DvConversionState::Queued | DvConversionState::Running
        ) {
            return false;
        }
        let loss = lease.loss_token();
        let reason = match self
            .an_unstarted_dv_film_can_move(&file, starts_now, &loss)
            .await
        {
            Ok(true) => None,
            Ok(false) => Some(DV_NOT_STARTED_WITHOUT_EXCLUSIVE_RENAME.to_owned()),
            Err(error) => Some(format!("Not started: {error}")),
        };
        if ledger.error != reason && !loss.is_cancelled() {
            if reason.as_deref() == Some(DV_NOT_STARTED_WITHOUT_EXCLUSIVE_RENAME) {
                // An earlier attempt may have left its large files.
                crate::dv_disk::cleanup_after_failure(&file, &loss).await;
            }
            if let Some(reason) = &reason {
                tracing::warn!(file_id = file.id, %reason, "Dolby Vision conversion not started");
            }
            if let Err(error) = lease
                .publisher(self.store.as_ref())
                .note_dv_conversion_held(file.id, reason.as_deref())
                .await
            {
                tracing::warn!(file_id = file.id, %error, "recording why a Dolby Vision conversion waits");
            }
        }
        reason.is_some()
    }

    /// Whether a row is already held for its library's mode, which only a pass
    /// that finds the mode changed takes back. It then needs no lease.
    async fn dv_conversion_stays_off(&self, candidate: &DvConversionCandidate) -> bool {
        candidate.state == DvConversionState::Verified
            && matches!(self.store.dv_conversion(candidate.file_id).await,
                Ok(Some(row)) if row.error.as_deref() == Some(DV_HELD_WHILE_OFF))
            && matches!(
                self.dv_disk_mode_is_off(candidate.library_id).await,
                Ok(true)
            )
    }

    /// Hold a verified conversion that has moved nothing and must wait for its
    /// library. `false` leaves the candidate to a slot, which decides again.
    async fn hold_unmoved_dv_conversion(
        &self,
        candidate: &DvConversionCandidate,
        lease: &ActiveJobLease,
    ) -> bool {
        if candidate.state != DvConversionState::Verified {
            return false;
        }
        let (Ok(Some(file)), Ok(Some(ledger))) = (
            self.store.get_file(candidate.file_id).await,
            self.store.dv_conversion(candidate.file_id).await,
        ) else {
            return false;
        };
        if !crate::dv_disk::verified_conversion(&file)
            .await
            .is_ok_and(|conversion| conversion.untouched)
        {
            return false;
        }
        let loss = lease.loss_token();
        let Ok(Some(waits)) = self
            .unmoved_dv_conversion_waits(candidate.library_id, &file, &loss)
            .await
        else {
            return false;
        };
        self.hold_dv_conversion(
            &lease.publisher(self.store.as_ref()),
            &file,
            ledger.error.as_deref(),
            &waits,
            &loss,
        )
        .await;
        true
    }

    /// Why a verified replacement's RPUs are out of date, if they are. An
    /// error means that this node cannot tell now.
    async fn verified_fit_refusal(
        &self,
        file_id: i64,
        el_type: Option<&str>,
        conversion: &crate::dv_disk::VerifiedConversion,
    ) -> Result<Option<&'static str>, String> {
        // Only an FEL film is converted under a fit, and a manifest that can
        // record one says so.
        if conversion.fit.is_none() && (conversion.publication_checked || el_type == Some("mel")) {
            return Ok(None);
        }
        let current = self
            .store
            .dv_refit_curves(file_id)
            .await
            .map_err(|error| format!("reading the current F+ fit: {error}"))?;
        let Some(current) = current.filter(|current| made_under_fit(conversion, current)) else {
            return Ok(Some(DV_FIT_SUPERSEDED));
        };
        #[cfg(target_os = "linux")]
        {
            let (helper_identity, _) = DiskRefitHelper::capture().await?;
            Ok((helper_identity != current.title.helper_identity).then_some(DV_FIT_SUPERSEDED))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = current;
            Err("waiting for a Linux host with the F+ helper".to_owned())
        }
    }

    async fn retire_dv_recovery_guard_intent(
        &self,
        publisher: &PublicationStore<'_>,
        file_id: i64,
    ) -> Result<(), StoreError> {
        let Some(guard) = publisher.dv_recovery_guard(file_id).await? else {
            return Ok(());
        };
        if publisher
            .retire_dv_recovery_guard_intent(file_id, &guard.guard_id)
            .await?
        {
            return Ok(());
        }
        Err(StoreError::Task(
            "ledger refused to retire the intent of a conversion that keeps its original"
                .to_owned(),
        ))
    }

    /// End a verified conversion that has moved nothing, so that a retry
    /// starts from the film as it is now.
    async fn end_untouched_dv_conversion(
        &self,
        publisher: &PublicationStore<'_>,
        file: &MediaFile,
        loss: &CancellationToken,
        reason: &str,
    ) -> Result<(), StoreError> {
        // The film may be missing because its user deleted it.
        let reason = match crate::dv_disk::original_only_aside(file).await {
            Some(original) => format!("{reason}. {original}"),
            None => reason.to_owned(),
        };
        // Without its intent the scratch needs no recovery, and is freed here.
        self.retire_dv_recovery_guard_intent(publisher, file.id)
            .await?;
        if !publisher
            .mark_dv_conversion_failed(file.id, &reason, clock_ms())
            .await?
        {
            return Err(StoreError::Task(
                "ledger refused the verified-to-failed transition".to_owned(),
            ));
        }
        crate::dv_disk::cleanup_after_failure(file, loss).await;
        tracing::warn!(file_id = file.id, %reason, "Dolby Vision conversion ended before publication");
        Ok(())
    }

    /// End a row whose rollback somebody forestalled with another film. That
    /// film and every original stay where they are.
    async fn end_replaced_dv_rollback(
        &self,
        publisher: &PublicationStore<'_>,
        file: &MediaFile,
        loss: &CancellationToken,
        reason: &str,
    ) -> Result<(), StoreError> {
        let reason = match crate::dv_disk::held_original(file).await.ok().flatten() {
            Some(original) => format!("{reason}. {original}"),
            None => reason.to_owned(),
        };
        let guarded = publisher.dv_recovery_guard(file.id).await?.is_some();
        if !publisher
            .mark_dv_conversion_failed(file.id, &reason, clock_ms())
            .await?
        {
            return Err(StoreError::Task(
                "ledger refused the verified-to-failed transition".to_owned(),
            ));
        }
        tracing::warn!(file_id = file.id, %reason, "Dolby Vision conversion ended after its rollback");
        // A scratch that stays, for its guard or its original, keeps only that.
        if let Err(error) = crate::dv_disk::drop_large_files(file, loss).await {
            tracing::warn!(file_id = file.id, %error, "freeing an ended Dolby Vision conversion");
        }
        if !guarded {
            crate::dv_disk::cleanup_after_failure(file, loss).await;
        }
        Ok(())
    }

    /// Leave a verified row for a later pass, and say why, with where its
    /// original is, in the log and on the row.
    async fn hold_dv_conversion(
        &self,
        publisher: &PublicationStore<'_>,
        file: &MediaFile,
        held_before: Option<&str>,
        reason: &str,
        loss: &CancellationToken,
    ) {
        let original = crate::dv_disk::held_original(file).await;
        self.dv_disk_visits
            .original_is_in_place(file.id, original == Ok(None));
        let reason = match original.ok().flatten() {
            Some(original) => format!("{reason}. {original}"),
            None => reason.to_owned(),
        };
        if held_before == Some(reason.as_str()) {
            tracing::debug!(file_id = file.id, %reason, "Dolby Vision conversion still held");
            return;
        }
        tracing::warn!(file_id = file.id, %reason, "Dolby Vision conversion held");
        if loss.is_cancelled() {
            return;
        }
        if let Err(error) = publisher
            .note_dv_conversion_held(file.id, Some(&reason))
            .await
        {
            tracing::warn!(file_id = file.id, %error, "recording why a Dolby Vision conversion is held");
        }
    }

    /// The film left the catalogue while its replacement was published. There
    /// is no row to commit, but the files still end as a commit leaves them.
    async fn end_removed_dv_publication(
        &self,
        publisher: &PublicationStore<'_>,
        file: &MediaFile,
        bytes_after: i64,
        loss: &CancellationToken,
    ) -> Result<(), StoreError> {
        crate::dv_disk::finalize_verified_original(
            file,
            self.coordinator.node_id(),
            bytes_after,
            loss,
        )
        .await
        .map_err(StoreError::Task)?;
        // The ledger row normally went with the film's.
        publisher
            .mark_dv_conversion_failed(
                file.id,
                "the film was removed from the library while it was converted",
                clock_ms(),
            )
            .await?;
        let cleaned = crate::dv_disk::cleanup_after_commit(file, loss).await;
        if let Some(error) = removed_dv_film_trouble(cleaned) {
            tracing::warn!(file_id = file.id, %error, "cleaning up after a Dolby Vision conversion whose film was removed");
        }
        tracing::info!(
            file_id = file.id,
            path = %file.path.display(),
            "Dolby Vision conversion finished for a film removed from the library"
        );
        Ok(())
    }

    async fn finish_dv_publication(
        &self,
        publisher: &PublicationStore<'_>,
        file: &MediaFile,
        published: crate::dv_disk::PublishedReplacement,
        loss: &CancellationToken,
    ) -> Result<(), StoreError> {
        let path = file.path.to_string_lossy();
        // `file` was read before a conversion that can take hours. A catalogue
        // repair may have moved it to another item since, and the upsert must
        // neither move it back nor recreate a row that was removed.
        let Some(current) = self.store.get_file(file.id).await? else {
            return self
                .end_removed_dv_publication(publisher, file, published.bytes_after, loss)
                .await;
        };
        publisher
            .upsert_file(
                current.item_id,
                &path,
                published.size,
                published.mtime,
                &published.probe,
            )
            .await?;
        let original_path = crate::dv_disk::finalize_verified_original(
            file,
            self.coordinator.node_id(),
            published.bytes_after,
            loss,
        )
        .await
        .map_err(StoreError::Task)?;
        if original_path != published.original_path {
            return Err(StoreError::Task(
                "finalized original path disagrees with the verified publication".to_owned(),
            ));
        }
        let committed = match (
            published.recovery_guard_id.as_deref(),
            published.recovery_guard_path.as_deref(),
        ) {
            (Some(guard_id), Some(_)) if original_path.is_none() => {
                publisher
                    .mark_dv_conversion_committed_with_guard(
                        file.id,
                        guard_id,
                        published.bytes_after,
                        clock_ms(),
                    )
                    .await?
            }
            (None, None) if original_path.is_some() => {
                if !self.dv_disk_keep_original().await
                    && self
                        .how_dv_films_move(file, loss)
                        .await
                        .is_ok_and(|moves| moves == FilmMoves::ByLinks)
                {
                    publisher
                        .note_dv_conversion_held(file.id, Some(DV_ORIGINAL_KEPT_ANYWAY))
                        .await?;
                }
                publisher
                    .mark_dv_conversion_committed(
                        file.id,
                        original_path.as_deref(),
                        published.bytes_after,
                        clock_ms(),
                    )
                    .await?
            }
            _ => {
                return Err(StoreError::Task(
                    "publication retention and recovery-guard facts are inconsistent".to_owned(),
                ));
            }
        };
        if !committed {
            if self.store.get_file(file.id).await?.is_none() {
                return self
                    .end_removed_dv_publication(publisher, file, published.bytes_after, loss)
                    .await;
            }
            return Err(StoreError::Task(
                "ledger refused the verified-to-committed transition".to_owned(),
            ));
        }
        if let Err(error) = crate::dv_disk::cleanup_after_commit(file, loss).await {
            // The look at the committed rows repeats this, and warns.
            tracing::debug!(file_id = file.id, %error, "cleaning up after a Dolby Vision commit");
        }
        tracing::info!(file_id = file.id, path = %path, "Dolby Vision conversion committed");
        Ok(())
    }

    async fn begin_dv_recovery_guard_intent(
        &self,
        publisher: &PublicationStore<'_>,
        file: &MediaFile,
    ) -> Result<(), StoreError> {
        let Some(intent) = crate::dv_disk::recovery_guard_intent(file)
            .await
            .map_err(StoreError::Task)?
        else {
            return Ok(());
        };
        if !publisher
            .begin_dv_recovery_guard(file.id, &intent.guard_id, &intent.recovery_path, clock_ms())
            .await?
        {
            return Err(StoreError::Task(
                "recovery-guard intent was not accepted for the verified conversion".to_owned(),
            ));
        }
        Ok(())
    }

    /// End a row whose rollback put the original back. The catalogue is put
    /// right first: a stop after that leaves a verified row whose manifest
    /// repeats the rollback, and with it this step.
    async fn finish_dv_safe_rollback(
        &self,
        capacity: &dyn crate::dv_disk::DvDiskCapacity,
        publisher: &PublicationStore<'_>,
        file: &MediaFile,
        loss: &CancellationToken,
        reason: &str,
    ) -> Result<(), StoreError> {
        // A film removed from the library has no row to put right.
        if let Some(current) = self.store.get_file(file.id).await? {
            let film = crate::dv_disk::rolled_back_film(
                capacity,
                file,
                &current,
                self.coordinator.node_id(),
                loss,
            )
            .await
            .map_err(StoreError::Task)?;
            if let Some(film) = film {
                publisher
                    .upsert_file(
                        current.item_id,
                        &file.path.to_string_lossy(),
                        film.size,
                        film.mtime,
                        &film.probe,
                    )
                    .await?;
            }
        }
        let guarded = publisher.dv_recovery_guard(file.id).await?.is_some();
        if !publisher
            .mark_dv_conversion_failed(file.id, reason, clock_ms())
            .await?
        {
            return Err(StoreError::Task(
                "ledger refused the safely-rolled-back transition".to_owned(),
            ));
        }
        if !guarded {
            crate::dv_disk::cleanup_after_failure(file, loss).await;
        }
        Ok(())
    }

    async fn fail_dv_conversion(
        &self,
        publisher: &PublicationStore<'_>,
        file: &MediaFile,
        loss: &tokio_util::sync::CancellationToken,
        error: &str,
    ) {
        if loss.is_cancelled() {
            return;
        }
        crate::dv_disk::cleanup_after_failure(file, loss).await;
        match publisher
            .mark_dv_conversion_failed(file.id, error, clock_ms())
            .await
        {
            Ok(true) => tracing::warn!(file_id = file.id, %error, "Dolby Vision conversion failed"),
            Ok(false) => {
                tracing::warn!(file_id = file.id, %error, "Dolby Vision failure was not recorded")
            }
            Err(store_error) => tracing::warn!(
                file_id = file.id,
                %error,
                %store_error,
                "recording Dolby Vision conversion failure"
            ),
        }
    }

    /// What the last genre-backfill pass did, if one has run since boot.
    pub async fn last_genre_backfill(&self) -> Option<GenreBackfillReport> {
        self.last_genre_backfill.lock().await.clone()
    }

    /// What the pre-transcode pass is working on, or `None` if none is.
    pub async fn producing_now(&self) -> Option<ProducingNow> {
        self.now_producing.lock().await.clone()
    }

    /// Persist an operator request before any source hashing begins. The
    /// request row is the acknowledgement boundary: once returned, a restart
    /// or leader change cannot forget the button press.
    pub async fn request_file_analysis(
        &self,
        file_id: i64,
        force_rebuild: bool,
        component: &str,
        trigger: &str,
    ) -> Result<(AnalysisRequest, bool), StoreError> {
        self.request_file_analysis_for_identity(file_id, force_rebuild, component, trigger, "")
            .await
    }

    /// Request one copy-video identity of a file, rather than whichever one
    /// happens to lack an index first.
    ///
    /// An empty `video_identity` is the old behaviour and stays the default:
    /// the resolver picks the next identity that needs building. Background
    /// discovery names one, so a file with three identities yields three
    /// requests instead of one that permanently tombstones the other two.
    pub async fn request_file_analysis_for_identity(
        &self,
        file_id: i64,
        force_rebuild: bool,
        component: &str,
        trigger: &str,
        video_identity: &str,
    ) -> Result<(AnalysisRequest, bool), StoreError> {
        if !matches!(
            component,
            "fragment_index" | "skip_markers" | "subtitle_source"
        ) {
            return Err(StoreError::Task(
                "unsupported analysis component".to_owned(),
            ));
        }
        if !matches!(trigger, "admin" | "background" | "playback") {
            return Err(StoreError::Task("unsupported analysis trigger".to_owned()));
        }
        if component == "subtitle_source" {
            if force_rebuild || !video_identity.is_empty() {
                return Err(StoreError::Task(
                    "subtitle_source has no forced or video-specific generation".to_owned(),
                ));
            }
            let file = self
                .store
                .get_file(file_id)
                .await?
                .ok_or_else(|| StoreError::Task("analysis file does not exist".to_owned()))?;
            let stamp = SubtitleSourceStamp {
                file_id,
                source_size: file.size,
                source_mtime: file.mtime,
                pipeline_version: crate::subtitle_source::subtitle_source_pipeline_version().await,
            };
            let live = crate::background_jobs::analysis_reconcile::live_engines_snapshot();
            let request = self
                .store
                .enqueue_or_promote_subtitle_source_with(
                    &stamp,
                    if trigger == "playback" {
                        "foreground"
                    } else {
                        "normal"
                    },
                    clock_ms(),
                    live.as_deref(),
                )
                .await?
                .ok_or_else(|| {
                    StoreError::Task("subtitle_source repair limit exhausted".to_owned())
                })?;
            return Ok((request, true));
        }
        let file = self
            .store
            .get_file(file_id)
            .await?
            .ok_or_else(|| StoreError::Task("analysis file does not exist".to_owned()))?;
        self.enqueue_source_analysis(&file, force_rebuild, component, trigger, video_identity)
            .await
    }

    pub fn request_playback_chapters(&self, file: &MediaFile) {
        const MAX_PENDING: usize = 8;
        if let Ok(mut pending) = self.playback_chapter_admissions.try_lock() {
            if pending.len() < MAX_PENDING && pending.insert((file.id, file.size, file.mtime)) {
                wake_fragment_analysis();
            }
        }
    }

    async fn admit_playback_chapters(&self) {
        let requests = self
            .playback_chapter_admissions
            .lock()
            .map(|mut pending| std::mem::take(&mut *pending))
            .unwrap_or_default();
        for (file_id, size, mtime) in requests {
            match self.store.get_file(file_id).await {
                Ok(Some(file)) if file.size == size && file.mtime == mtime => {
                    if let Err(error) = self
                        .enqueue_source_analysis(&file, false, "skip_markers", "background", "")
                        .await
                    {
                        tracing::debug!(file_id, %error, "could not enqueue legacy chapter analysis");
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::debug!(file_id, %error, "could not read source for chapter analysis")
                }
            }
        }
    }

    async fn enqueue_source_analysis(
        &self,
        file: &MediaFile,
        force_rebuild: bool,
        component: &str,
        trigger: &str,
        video_identity: &str,
    ) -> Result<(AnalysisRequest, bool), StoreError> {
        let now = clock_ms();
        let request_id = uuid::Uuid::new_v4().to_string();
        let pipeline_version = if component == "fragment_index" {
            crate::ffmpeg::fragment_index_engine_digest().await
        } else {
            crate::chapter_markers::CHAPTER_ANNOTATION_VERSION.to_owned()
        };
        let requested_generation = analysis_request_generation(
            file,
            component,
            &pipeline_version,
            video_identity,
            force_rebuild,
        );
        let live = crate::background_jobs::analysis_reconcile::live_engines_snapshot();
        let request = self
            .store
            .enqueue_analysis_request_with(
                &NewAnalysisRequest {
                    request_id: request_id.clone(),
                    file_id: file.id,
                    source_size: file.size,
                    source_mtime: file.mtime,
                    component: component.to_owned(),
                    pipeline_version,
                    video_identity: video_identity.to_owned(),
                    requested_generation,
                    priority: if force_rebuild { "forced" } else { "normal" }.to_owned(),
                    trigger: trigger.to_owned(),
                    force_rebuild,
                    target_node_id: if component == "skip_markers" {
                        String::new()
                    } else {
                        self.coordinator.node_id().to_owned()
                    },
                    not_before_ms: now,
                    created_at_ms: now,
                },
                live.as_deref(),
            )
            .await?;
        let joined = request.request_id != request_id;
        Ok((request, joined))
    }

    /// Whether Activity has paused the analysis group, or all background
    /// work: the replicated switches every analysis claim already honours
    /// (`analysis_lane_unpaused_sql`). Paused claims nothing in the
    /// background; a viewer waiting on a title is still served. An unreadable
    /// Store reports not paused, since this is a report and never a guard.
    pub async fn analysis_paused(&self) -> bool {
        let all = plurx_core::store::background_jobs::job_pause_key(None);
        let analysis = plurx_core::store::background_jobs::job_pause_key(Some("analysis"));
        self.store
            .get_settings(&[all.as_str(), analysis.as_str()])
            .await
            .is_ok_and(|values| values.values().any(|value| value == "true"))
    }

    /// The queue switch is an operator choice. Developer readiness facts are
    /// advisory; none of them silently overrides an enabled switch.
    pub(crate) async fn subtitle_source_queue_enabled(&self) -> bool {
        setting_enabled(
            self.store
                .get_setting(keys::SUBTITLE_CLUSTER_SOURCES)
                .await
                .unwrap_or(None),
        )
    }

    pub fn subtitle_backfill_enqueued_process(&self) -> u64 {
        self.subtitle_backfill_enqueued_process
            .load(Ordering::Relaxed)
    }

    pub(crate) fn start_probe_progress(
        self: &Arc<Self>,
        token: &plurx_core::store::background_jobs::JobToken,
        file_id: i64,
        total_bytes: u64,
    ) -> AnalysisProgressGuard {
        let guard = self.start_analysis_progress(
            (&token.job_id, ""),
            file_id,
            "media_probe",
            "probing",
            total_bytes,
            0,
        );
        guard.attach_attempt(token);
        guard
    }

    /// A Dolby Vision title job's row: stage and elapsed only. It reports no
    /// byte total, so no reader can derive a percentage from it.
    pub(crate) fn start_title_progress(
        self: &Arc<Self>,
        token: &plurx_core::store::background_jobs::JobToken,
        file_id: i64,
    ) -> AnalysisProgressGuard {
        let guard = self.start_analysis_progress(
            (&token.job_id, ""),
            file_id,
            "dolby_vision_title",
            dv_title_stage::STARTING,
            0,
            0,
        );
        guard.attach_attempt(token);
        guard
    }

    fn start_analysis_progress(
        self: &Arc<Self>,
        identity: (&str, &str),
        file_id: i64,
        component: &str,
        stage: &str,
        total_bytes: u64,
        total_media_ms: i64,
    ) -> AnalysisProgressGuard {
        let (job_id, target_node_id) = identity;
        let now = clock_ms();
        let registry_epoch = self
            .analysis_progress_epoch
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let mut progress = self
            .analysis_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let progress_key = (job_id.to_owned(), target_node_id.to_owned());
        if progress.len() >= MAX_ANALYSIS_PROGRESS && !progress.contains_key(&progress_key) {
            if let Some(oldest) = progress
                .iter()
                .min_by_key(|(_, value)| (value.updated_at_ms, value.started_at_ms))
                .map(|(key, _)| key.clone())
            {
                if let Some(value) = progress.remove(&oldest) {
                    self.analysis_metrics.discard(&value);
                }
            }
        }
        let replaced = progress.insert(
            progress_key,
            AnalysisProgress {
                job_id: job_id.to_owned(),
                durable_job_id: None,
                durable_fence: None,
                file_id,
                item_id: 0,
                title: String::new(),
                component: component.to_owned(),
                stage: stage.to_owned(),
                bytes_read: 0,
                total_bytes,
                media_ms_examined: 0,
                total_media_ms: total_media_ms.max(0),
                fragments_indexed: 0,
                pgs_tracks: 0,
                text_tracks: 0,
                pgs_bytes_written: 0,
                shared_read_identities: 0,
                copy_index_riding: false,
                copy_index_rows: 0,
                copy_index_abandoned: false,
                started_at_ms: now,
                updated_at_ms: now,
                elapsed_ms: 0,
                throughput_bps: 0,
                eta_ms: None,
                registry_epoch,
                rate_origin: None,
            },
        );
        if let Some(value) = replaced {
            self.analysis_metrics.discard(&value);
        }
        self.analysis_metrics.start(stage);
        AnalysisProgressGuard {
            jobs: Arc::clone(self),
            job_id: job_id.to_owned(),
            target_node_id: target_node_id.to_owned(),
            registry_epoch,
        }
    }

    fn update_analysis_progress(
        &self,
        job_id: &str,
        target_node_id: &str,
        stage: &str,
        bytes_read: u64,
        media_ms_examined: i64,
        fragments_indexed: usize,
    ) {
        let now = clock_ms();
        let mut progress = self
            .analysis_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(value) = progress.get_mut(&(job_id.to_owned(), target_node_id.to_owned())) else {
            return;
        };
        self.analysis_metrics.transition(&value.stage, stage);
        value.stage = stage.to_owned();
        value.bytes_read = if value.total_bytes > 0 {
            bytes_read.min(value.total_bytes)
        } else {
            bytes_read
        };
        value.media_ms_examined = if value.total_media_ms > 0 {
            media_ms_examined.max(0).min(value.total_media_ms)
        } else {
            media_ms_examined.max(0)
        };
        value.fragments_indexed = fragments_indexed;
        value.updated_at_ms = now;
        // A later stage that counts from zero again starts a new origin.
        if value
            .rate_origin
            .is_none_or(|(origin_bytes, _)| value.bytes_read < origin_bytes)
        {
            value.rate_origin = Some((value.bytes_read, now));
        }
    }

    /// The progress callback both index paths hand a pass — the queue worker
    /// and the local background loop — so their rows read the same: bytes,
    /// media time and fragments, and for a pass that is also keeping PGS
    /// tracks, how many and what it has written, so that work is attributable
    /// from inside the product while it runs.
    fn index_pass_reporter(
        self: &Arc<Self>,
        job_id: &str,
        target_node_id: &str,
    ) -> crate::fragindex::SharedIndexProgress {
        let jobs = Arc::clone(self);
        let (job_id, target_node_id) = (job_id.to_owned(), target_node_id.to_owned());
        Arc::new(move |progress: &crate::fragindex::PassProgress| {
            jobs.update_analysis_progress(
                &job_id,
                &target_node_id,
                "fragment_index",
                progress.bytes_read,
                progress.media_ms,
                progress.fragments,
            );
            jobs.update_analysis_ride_along(
                &job_id,
                &target_node_id,
                progress.pgs_tracks,
                progress.pgs_bytes_written,
            );
            jobs.update_analysis_copy_ride(
                &job_id,
                &target_node_id,
                progress.copy_index_riding,
                progress.copy_index_rows,
                progress.copy_index_abandoned,
            );
        })
    }

    /// Record on a running index pass's progress row that it is also
    /// observing the file's copy index, how many rows it has so far, and
    /// whether that observation was abandoned.
    fn update_analysis_copy_ride(
        &self,
        job_id: &str,
        target_node_id: &str,
        riding: bool,
        rows: usize,
        abandoned: bool,
    ) {
        let mut progress = self
            .analysis_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(value) = progress.get_mut(&(job_id.to_owned(), target_node_id.to_owned())) {
            value.copy_index_riding = riding;
            value.copy_index_rows = rows;
            value.copy_index_abandoned = abandoned;
        }
    }

    /// Record what a running index pass's PGS ride-along is doing on its
    /// progress row: how many tracks it keeps and the bytes written so far.
    fn update_analysis_ride_along(
        &self,
        job_id: &str,
        target_node_id: &str,
        pgs_tracks: usize,
        pgs_bytes_written: u64,
    ) {
        let mut progress = self
            .analysis_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(value) = progress.get_mut(&(job_id.to_owned(), target_node_id.to_owned())) {
            value.pgs_tracks = pgs_tracks;
            value.pgs_bytes_written = pgs_bytes_written;
        }
    }

    /// Mark a running row as one of `identities` built from one source read.
    fn set_analysis_shared_read(&self, job_id: &str, target_node_id: &str, identities: usize) {
        let mut progress = self
            .analysis_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(value) = progress.get_mut(&(job_id.to_owned(), target_node_id.to_owned())) {
            value.shared_read_identities = identities;
        }
    }

    fn update_analysis_subtitle_tracks(
        &self,
        job_id: &str,
        target_node_id: &str,
        pgs_tracks: usize,
        text_tracks: usize,
        bytes_written: u64,
    ) {
        let mut progress = self
            .analysis_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(value) = progress.get_mut(&(job_id.to_owned(), target_node_id.to_owned())) {
            value.pgs_tracks = pgs_tracks;
            value.text_tracks = text_tracks;
            value.pgs_bytes_written = bytes_written;
        }
    }

    fn set_analysis_progress_totals(
        &self,
        job_id: &str,
        target_node_id: &str,
        total_bytes: u64,
        total_media_ms: i64,
    ) {
        let mut progress = self
            .analysis_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(value) = progress.get_mut(&(job_id.to_owned(), target_node_id.to_owned())) else {
            return;
        };
        value.total_bytes = total_bytes;
        value.total_media_ms = total_media_ms.max(0);
        value.updated_at_ms = clock_ms();
    }

    fn remove_analysis_progress(&self, job_id: &str, target_node_id: &str, registry_epoch: u64) {
        let mut progress = self
            .analysis_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if progress
            .get(&(job_id.to_owned(), target_node_id.to_owned()))
            .is_some_and(|value| value.registry_epoch == registry_epoch)
        {
            if let Some(value) = progress.remove(&(job_id.to_owned(), target_node_id.to_owned())) {
                self.analysis_metrics.finish(&value);
                #[cfg(test)]
                self.finished_analysis_rows
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(value);
            }
        }
    }

    pub fn analysis_metrics_handle(&self) -> Arc<AnalysisRuntimeMetrics> {
        Arc::clone(&self.analysis_metrics)
    }

    pub fn analysis_progress_snapshot(&self) -> Vec<AnalysisProgress> {
        let now = clock_ms();
        let mut values = self
            .analysis_progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for value in &mut values {
            value.elapsed_ms = now.saturating_sub(value.started_at_ms).max(0);
            (value.throughput_bps, value.eta_ms) = analysis_rate(
                value.bytes_read,
                value.total_bytes,
                value.rate_origin.unwrap_or((0, value.started_at_ms)),
                now,
            );
        }
        values.sort_by(|left, right| {
            right
                .updated_at_ms
                .cmp(&left.updated_at_ms)
                .then(left.job_id.cmp(&right.job_id))
        });
        values.truncate(MAX_ANALYSIS_PROGRESS);
        values
    }

    /// Publish (or clear) the title the pass is on. The pass owns this; it is
    /// crate-visible so the HTTP layer's tests can put the server in the state
    /// an admin actually complains about.
    pub async fn set_producing(&self, now: Option<ProducingNow>) {
        *self.now_producing.lock().await = now;
    }

    /// Ask a running pass to stop. It finishes the title it is on — killing an
    /// encoder mid-segment would throw away the part it has made, and the
    /// producer is built to resume from published boundaries, not from the
    /// middle of one. Returns whether there was anything to stop.
    pub fn stop_producing(&self) -> bool {
        if !self.producing.load(Ordering::Relaxed) {
            return false;
        }
        self.stop_producing.store(true, Ordering::Relaxed);
        true
    }

    /// Whether [`Self::stop_producing`] has asked the running pass to stop.
    #[cfg(any(test, feature = "test-support"))]
    pub fn producer_stop_requested(&self) -> bool {
        self.stop_producing.load(Ordering::Relaxed)
    }

    /// Activity's Skip: abandon the title the pass is encoding or preparing
    /// now and go on to the next one. Unlike [`Self::stop_producing`] this
    /// does not wait for the title: its partial output is discarded and its
    /// job is cancelled (a later discovery pass or play may queue it again).
    /// Returns whether a title was in progress to skip.
    pub async fn skip_producing_title(&self) -> bool {
        if !self.producing.load(Ordering::Relaxed) || self.now_producing.lock().await.is_none() {
            return false;
        }
        let Ok(title) = self.producing_title.lock() else {
            return false;
        };
        match title.as_ref() {
            Some(token) if !token.is_cancelled() => {
                token.cancel();
                true
            }
            _ => false,
        }
    }

    /// A fresh skip token for the claim the pass is about to make.
    fn begin_producing_title(&self) -> tokio_util::sync::CancellationToken {
        let token = tokio_util::sync::CancellationToken::new();
        if let Ok(mut title) = self.producing_title.lock() {
            *title = Some(token.clone());
        }
        token
    }

    fn end_producing_title(&self) {
        if let Ok(mut title) = self.producing_title.lock() {
            *title = None;
        }
    }

    /// Publish a running title with its skip token, for tests that put the
    /// server in the state an admin presses Skip in.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn set_producing_for_test(
        &self,
        now: Option<ProducingNow>,
    ) -> Option<tokio_util::sync::CancellationToken> {
        self.producing.store(now.is_some(), Ordering::Relaxed);
        self.set_producing(now.clone()).await;
        if now.is_some() {
            Some(self.begin_producing_title())
        } else {
            self.end_producing_title();
            None
        }
    }

    /// Snapshot of all libraries' scan statuses, with live progress attached
    /// to any scan currently running.
    pub async fn all_statuses(&self) -> HashMap<i64, ScanStatus> {
        let mut map = self.statuses.lock().await.clone();
        let durable = self.durable_library_statuses().await;
        let live = self.live.lock().await;
        for (library, status) in durable {
            if !live.contains_key(&library) {
                map.insert(library, status);
            }
        }
        for (id, progress) in live.iter() {
            if let Some(status) = map.get_mut(id) {
                if status.running {
                    status.progress = Some(ProgressSnapshot::sample(progress));
                }
            }
        }
        map
    }

    /// Durably admit a library scan, joining compatible work already queued.
    /// `true` means accepted; an eligible worker may execute on another node.
    pub async fn trigger_scan(self: &Arc<Self>, library_id: i64) -> bool {
        self.trigger_scan_as(library_id, ScanTrigger::Manual).await
    }

    /// [`trigger_scan`], saying what asked for it.
    pub async fn trigger_scan_as(self: &Arc<Self>, library_id: i64, why: ScanTrigger) -> bool {
        self.trigger(library_id, false, why).await
    }

    /// Counters for `/metrics` and the system page.
    pub fn metrics(&self) -> &IntegrationMetrics {
        &self.metrics
    }

    /// Store-free counter handle for the Prometheus substate.
    pub fn metrics_handle(&self) -> Arc<IntegrationMetrics> {
        Arc::clone(&self.metrics)
    }

    /// Like [`trigger_scan`], but forces a full metadata refresh — re-enriches
    /// even already-matched items (backfills season posters onto older shows).
    pub async fn trigger_refresh(self: &Arc<Self>, library_id: i64) -> bool {
        self.trigger(library_id, true, ScanTrigger::Manual).await
    }

    /// [`trigger_refresh`], saying what asked for it.
    pub async fn trigger_refresh_as(self: &Arc<Self>, library_id: i64, why: ScanTrigger) -> bool {
        self.trigger(library_id, true, why).await
    }

    async fn run_targeted(
        &self,
        requests: &[ScanRequest],
        targeted: &library_work::Targeted<'_>,
        publisher: &PublicationStore<'_>,
    ) -> Result<
        (
            TargetedScan,
            Vec<plurx_core::store::scan_request_v2::PlacedReport>,
        ),
        TargetError,
    > {
        library_work::check_active()?;
        let req = requests.first().ok_or_else(|| {
            TargetError::Store(StoreError::Task(
                "targeted scan group contained no waiters".to_owned(),
            ))
        })?;
        self.metrics.count_scan(ScanTrigger::Targeted);
        let library = self
            .store
            .get_library(req.library_id)
            .await
            .map_err(TargetError::Store)?
            .ok_or_else(|| TargetError::OutsideRoots {
                path: req.path.display().to_string(),
                roots: Vec::new(),
            })?;
        tracing::info!(
            target: "plurxd::integrate",
            library = req.library_id,
            path = %req.path.display(),
            correlation_id = req.correlation_id.as_deref().unwrap_or("-"),
            source = req.source.as_deref().unwrap_or("-"),
            request = %req.id,
            waiters = requests.len(),
            "targeted scan requested"
        );
        let expected = targeted.expected;
        // Removed paths are looked at first: a chain that cannot be read
        // fails the whole request as `path_unreadable` before anything is
        // placed or removed, and an absent path is never mistaken for one.
        // A probe-only group is scoped again here: its folder may have gone
        // since admission, and every path it names lies under the nearest
        // folder that still exists.
        let scope = if targeted.probe_only {
            let (libraries, path) = (vec![library.clone()], req.path.clone());
            tokio::task::spawn_blocking(move || {
                plurx_core::scan::containment::nearest_existing(&libraries, &path)
            })
            .await
            .map_err(|error| {
                TargetError::Store(StoreError::Task(format!(
                    "path scoping task failed: {error}"
                )))
            })?
        } else {
            req.path.clone()
        };
        let mut removed =
            library_work::probe_removed_paths(&library, &scope, targeted.removed, false).await?;
        removed.extend(
            library_work::probe_removed_paths(&library, &scope, targeted.offloaded, true).await?,
        );
        // Files the caller says it just placed are probed whatever their
        // size and whole-second mtime say (contract v2 §5.1).
        let force_probe = library_work::canonical_expected(expected, &library, &scope).await;
        let canonical: HashSet<PathBuf> = force_probe
            .values()
            .filter_map(|path| match path {
                library_work::ExpectedPath::Canonical(path) => Some(path.clone()),
                _ => None,
            })
            .collect();
        // The first submitted claim for a canonical path wins placement.
        // Conflicting follow-up hints still get the usual visible diagnostic.
        let mut placements = std::collections::HashMap::new();
        let mut series_paths = std::collections::HashMap::<&str, HashSet<&Path>>::new();
        for &(request_id, raw, ref hint) in targeted.offload_hints {
            if let Some(library_work::ExpectedPath::Canonical(path)) = force_probe.get(raw) {
                placements
                    .entry(path.clone())
                    .or_insert_with(|| hint.clone());
                if hint.series_tmdb.is_some() {
                    series_paths.entry(request_id).or_default().insert(path);
                }
            }
        }
        let (mut out, detail) = scan::scan_path_targeted(
            publisher,
            &library,
            &scope,
            &scan::TargetedOptions {
                only: targeted
                    .probe_only
                    .then(|| canonical.iter().cloned().collect()),
                force_probe: canonical,
                single_series_tmdb: if expected.is_empty() {
                    requests.iter().find_map(|request| {
                        request
                            .ids
                            .as_ref()
                            .filter(|ids| ids.episodeish)
                            .and_then(|ids| ids.series_tmdb)
                    })
                } else {
                    None
                },
                offload_hints: placements,
            },
        )
        .await?;
        let mut files = library_work::placed_reports(expected, &force_probe, &out, &detail).await;
        // After placement: the new copy is indexed before the old one goes,
        // so the title never reads as missing in between.
        let expected_not_placed = files.iter().any(|file| {
            !matches!(
                file,
                plurx_core::store::scan_request_v2::PlacedReport::Placed { .. }
            )
        });
        files.extend(
            library_work::remove_paths(
                publisher,
                &library,
                removed,
                expected_not_placed,
                &mut out.report,
            )
            .await?,
        );
        for request in requests {
            library_work::check_active()?;
            if request
                .ids
                .as_ref()
                .is_some_and(|ids| ids.episodeish && ids.series_tmdb.is_some())
                && expected.is_empty()
            {
                // A season pack names one series. A folder of several shows
                // does not say which of them the ID belongs to.
                let mut shows = HashSet::new();
                for file in &out.items {
                    shows.extend(self.show_root(file.item_id).await);
                }
                if shows.len() > 1 {
                    out.report.add_problem("A series ID cannot be applied to an import that holds several shows. Supply expected_files.".to_owned());
                    continue;
                }
            }
            let mut selected = Vec::new();
            let items = if request.ids.as_ref().is_some_and(|ids| ids.episodeish)
                && !targeted.expected.is_empty()
            {
                let Some(paths) = series_paths.get(request.id.as_str()) else {
                    continue;
                };
                selected.extend(
                    out.items
                        .iter()
                        .filter(|file| paths.contains(Path::new(&file.path)))
                        .cloned(),
                );
                &selected
            } else {
                &out.items
            };
            for problem in self.apply_ids(request, items, publisher).await {
                out.report.add_problem(problem);
            }
        }

        // The rows exist; without this they would have no artwork until
        // somebody pressed Scan. Bounded to what this request placed (and the
        // seasons/shows/folders above it) because Curator is holding the HTTP
        // connection open on this call — enriching the whole library here
        // would turn a per-episode import notification into a per-episode
        // full-library metadata pass.
        let placed: Vec<i64> = out.items.iter().map(|p| p.item_id).collect();
        let targets = self.enrich_targets(&placed).await;
        // A new episode often lands under a show that was enriched months
        // ago. The ordinary `force = false` queue quite correctly omits that
        // show, but episode/season enrichment is reached *through* the show,
        // so omitting it also strands every newly placed child without art.
        // Force only this bounded TV tree; `only` still prevents a targeted
        // notification from becoming a whole-library refresh.
        let refresh_existing_show = library.kind == LibraryKind::Shows && !library.anime;
        let repairs = if refresh_existing_show {
            // A first import still needs its newly created show/season cards.
            // On later imports, healthy ancestors are routes only. `placed`
            // names file-owning rows, so add only blank ancestors here.
            let mut repairs = placed.clone();
            let mut seen: HashSet<i64> = repairs.iter().copied().collect();
            for target in &targets {
                if seen.contains(target) {
                    continue;
                }
                match self.store.get_item(*target).await {
                    Ok(Some(item)) if needs_artwork_retry(&item) => {
                        seen.insert(*target);
                        repairs.push(*target);
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => tracing::warn!(
                        item_id = *target,
                        "targeted scan ancestor disappeared before enrichment"
                    ),
                    Err(e) => tracing::warn!(
                        item_id = *target,
                        error = %e,
                        "targeted scan could not inspect ancestor artwork"
                    ),
                }
            }
            repairs
        } else {
            placed.clone()
        };
        library_work::check_active()?;
        let outcome = self
            .enrich(
                publisher,
                &library,
                refresh_existing_show,
                Some(&targets),
                Some(&repairs),
                None,
            )
            .await;
        outcome.report_provider_outage(&mut out.report);
        for request in requests {
            library_work::check_active()?;
            self.apply_book_hints(request, &out.items, publisher).await;
        }
        tracing::info!(
            target: "plurxd::integrate",
            library = req.library_id,
            items = targets.len(),
            matched = outcome.enrich.map(|r| r.matched).unwrap_or(0),
            correlation_id = req.correlation_id.as_deref().unwrap_or("-"),
            "targeted scan enriched what it placed"
        );
        library_work::check_active()?;
        Ok((out, files))
    }

    /// Which item ids a targeted scan should enrich, given what it placed.
    ///
    /// Not the placed ids alone: `scan_path` returns the rows that own the
    /// *files*, which for a show are episodes — and episodes are not what
    /// `items_needing_metadata` selects, so filtering on them would enrich
    /// precisely nothing. The identity of an episode lives on its show, and a
    /// home video's poster is what its folder inherits, so every ancestor
    /// comes along too.
    async fn enrich_targets(&self, item_ids: &[i64]) -> Vec<i64> {
        let mut targets: Vec<i64> = Vec::new();
        let mut seen: HashSet<i64> = HashSet::new();
        for id in item_ids {
            let mut current = *id;
            // Depth guard, not a shape assumption: library → show → season →
            // episode is three levels, home folders can nest deeper, and a
            // cycle in parent_id would otherwise hang the request.
            for _ in 0..16 {
                // Deduplicate the output, not the walk. A prior start may
                // have reached this row with too little depth budget left to
                // reach all of its ancestors; stopping here would make the
                // missing ancestor depend on filesystem traversal order.
                if seen.insert(current) {
                    targets.push(current);
                }
                match self.store.get_item(current).await {
                    Ok(Some(item)) => match item.parent_id {
                        Some(parent) => current = parent,
                        None => break,
                    },
                    // A row that vanished between the scan and here is not
                    // worth failing the request over; it simply gets no
                    // enrichment, exactly as if it had not been placed.
                    Ok(None) => {
                        tracing::warn!(item_id = current, "enrichment target disappeared");
                        break;
                    }
                    Err(e) => {
                        tracing::warn!(item_id = current, error = %e, "reading enrichment target");
                        break;
                    }
                }
            }
        }
        targets
    }

    /// The one enrichment path. Both scans call it; neither has its own copy.
    ///
    /// It is a method rather than two blocks because it used to be two
    /// blocks — or rather one, in `run_scan`, with `run_targeted` silently
    /// having none. Peer-ingested items got a row and never got artwork, and
    /// nothing about either function's shape said they were supposed to
    /// agree. Now they physically cannot drift apart: there is one place that
    /// knows a home library enriches locally, an anime library from AniList,
    /// and everything else from TMDB, and adding a fourth kind is one edit.
    ///
    /// `force` re-fetches already-matched items; `routes` narrows the provider
    /// entry points while `repairs` names the rows the caller actually wants
    /// changed. They differ when a season/episode needs its show only as the
    /// route into TMDB. `None` remains the whole-library behavior.
    async fn enrich(
        &self,
        publisher: &PublicationStore<'_>,
        library: &Library,
        force: bool,
        routes: Option<&[i64]>,
        repairs: Option<&[i64]>,
        repair_fence: Option<&ArtworkRepairFence>,
    ) -> EnrichOutcome {
        let mut outcome = EnrichOutcome::default();
        // Home libraries have no provider: their enrichment is local artwork.
        // Books currently keep file-derived identity and embedded media facts;
        // there is no provider to call. Anime uses AniList; movie/show
        // libraries use TMDB when a key is configured.
        // Recordings have a provider that already answered: the guide, at the
        // moment the capture was scheduled, written into the sidecar the scan
        // reads. Falling through this chain would reach TMDB, and a local
        // bulletin called *Eyewitness News* matches a dozen things there and
        // is none of them.
        if library.kind == LibraryKind::Recordings {
            return outcome;
        }
        if library.kind == LibraryKind::Home {
            outcome.local_art = Some(
                metadata::local::enrich_home_library_with_publication(
                    publisher,
                    &self.artwork_dir,
                    library.id,
                    force,
                    routes,
                )
                .await,
            );
        } else if library.kind == LibraryKind::Books {
            // File-derived EPUB facts are the standalone fallback. A paired
            // Curator handoff is applied after this pass and is source-ranked
            // above it by the store, so later scheduled scans cannot regress
            // explicit author/work/edition identity.
            outcome.books = Some(
                metadata::book::enrich_library_with_publication(
                    publisher,
                    &self.artwork_dir,
                    library.id,
                    force,
                    routes,
                )
                .await,
            );
        } else if library.anime {
            let client = AniListClient::new()
                .with_budget(publisher.provider_budget(Arc::clone(&self.store)));
            outcome.enrich = Some(
                metadata::enrich_anime_library_with_publication(
                    publisher,
                    &client,
                    &self.artwork_dir,
                    library.id,
                    force,
                    routes,
                    repair_fence,
                )
                .await,
            );
        } else {
            match self.store.get_setting(keys::TMDB_API_KEY).await {
                Ok(Some(key)) if !key.is_empty() => {
                    let tmdb = self
                        .tmdb_client(key)
                        .with_budget(publisher.provider_budget(Arc::clone(&self.store)));
                    outcome.enrich = Some(
                        metadata::enrich_library_for_targets_with_publication(
                            publisher,
                            &tmdb,
                            &self.artwork_dir,
                            Some(library.id),
                            force,
                            routes,
                            repairs.or(routes),
                            repair_fence,
                        )
                        .await,
                    );
                }
                Ok(_) => tracing::info!("no TMDB key configured; skipping enrichment"),
                Err(e) => tracing::warn!(error = %e, "reading TMDB key"),
            }
        }
        outcome
    }

    pub fn tmdb_client(&self, key: String) -> TmdbClient {
        #[cfg(test)]
        if let Some((base, image_base)) = &self.tmdb_base {
            return TmdbClient::new(key.as_str()).with_base(base, image_base);
        }
        TmdbClient::new(key)
    }

    /// Re-fetch artwork for one item and its ancestors, ignoring every "we
    /// already did this" marker. The per-item counterpart to a library
    /// refresh, for when a poster is wrong or missing on exactly one thing.
    pub async fn refresh_item_artwork(&self, item_id: i64) -> Result<EnrichOutcome, StoreError> {
        self.refresh_item_artwork_inner(item_id, None).await
    }

    /// Leader-arbitrated repair path. Every replicated provider mutation is
    /// conditioned on this owner/term proof inside its database statement.
    pub async fn refresh_item_artwork_fenced(
        &self,
        item_id: i64,
        repair_fence: &ArtworkRepairFence,
    ) -> Result<EnrichOutcome, StoreError> {
        self.refresh_item_artwork_inner(item_id, Some(repair_fence))
            .await
    }

    async fn refresh_item_artwork_inner(
        &self,
        item_id: i64,
        repair_fence: Option<&ArtworkRepairFence>,
    ) -> Result<EnrichOutcome, StoreError> {
        if repair_fence.is_some_and(|fence| fence.item_id != item_id) {
            return Err(StoreError::Task(
                "artwork repair fence does not name the requested item".to_owned(),
            ));
        }
        let Some(item) = self.store.get_item(item_id).await? else {
            return Ok(EnrichOutcome::default());
        };
        let Some(library) = self.store.get_library(item.library_id).await? else {
            return Ok(EnrichOutcome::default());
        };
        let Some(lease) = self.acquire_job("provider:artwork".to_owned()).await? else {
            return Err(StoreError::Task(
                "artwork provider pass is active on another cluster node".to_owned(),
            ));
        };
        let lost = lease.loss_token();
        let publisher = lease.publisher(self.store.as_ref());
        let outcome = tokio::select! {
            outcome = async {
                if library.kind == LibraryKind::Books
                    && item.book_metadata_source.as_deref()
                        == Some(BookMetadataSource::Curator.as_str())
                {
                    let expected = item.poster_path.iter().cloned().collect::<Vec<_>>();
                    let _ = metadata::book::materialize_curator_cover(
                        &publisher,
                        &self.artwork_dir,
                        item_id,
                        &expected,
                        repair_fence,
                    )
                    .await;
                    Ok(EnrichOutcome::default())
                } else {
                    // Episodes route through their show, but only the requested
                    // item may publish under its repair fence.
                    let targets = self.enrich_targets(&[item_id]).await;
                    let repairs = [item_id];
                    Ok(self
                        .enrich(
                            &publisher,
                            &library,
                            true,
                            Some(&targets),
                            Some(&repairs),
                            repair_fence,
                        )
                        .await)
                }
            } => outcome,
            () = lost.cancelled() => Err(StoreError::Task(
                "cluster artwork lease was lost".to_owned()
            )),
        };
        drop(publisher);
        let _ = lease.release().await;
        outcome
    }

    pub async fn reanalyze_files(
        &self,
        files: &[plurx_core::domain::MediaFile],
    ) -> Result<plurx_core::scan::ReprobeReport, ReprobeError> {
        let lease = match self.claim_job("repair:probe".to_owned()).await? {
            crate::job_lease::ClusterJobClaim::Acquired(lease) => lease,
            crate::job_lease::ClusterJobClaim::NotEligible => {
                return Err(ReprobeError::NotEligible)
            }
            crate::job_lease::ClusterJobClaim::Held { owner_node_id } => {
                let held_here = owner_node_id == self.coordinator.node_id();
                return Err(ReprobeError::Busy {
                    owner_node_id,
                    held_here,
                });
            }
        };
        let lost = lease.loss_token();
        let publisher = lease.publisher(self.store.as_ref());
        let result = tokio::select! {
            result = scan::reprobe_files_with_publication(&publisher, files) => {
                result.map_err(ReprobeError::Store)
            }
            () = lost.cancelled() => Err(ReprobeError::LeaseLost),
        };
        drop(publisher);
        let _ = lease.release().await;
        result
    }

    /// Recreate Home/Books bytes from media mounted on this voter without
    /// publishing catalogue fields. Books includes EPUB and audiobook covers;
    /// `None` means the library is provider-backed and therefore requires the
    /// cluster-wide source fence.
    pub async fn materialize_local_item_artwork(
        &self,
        item_id: i64,
        expected: &[String],
    ) -> Result<Option<bool>, StoreError> {
        let Some(item) = self.store.get_item(item_id).await? else {
            return Ok(Some(false));
        };
        let Some(library) = self.store.get_library(item.library_id).await? else {
            return Ok(Some(false));
        };
        match library.kind {
            LibraryKind::Home => Ok(Some(
                metadata::local::materialize_item_artwork(
                    self.store.as_ref(),
                    &self.artwork_dir,
                    item_id,
                    expected,
                )
                .await,
            )),
            LibraryKind::Books if matches!(item.kind, ItemKind::Book | ItemKind::Audiobook) => {
                metadata::book::materialize_item_cover(
                    self.store.as_ref(),
                    &self.artwork_dir,
                    item_id,
                    expected,
                    &self.book_cover_workers,
                )
                .await
            }
            LibraryKind::Books => Ok(None),
            // A recording's artwork would be the guide's programme image,
            // whose host is not on the approved artwork allowlist. Widening
            // that list is an SSRF decision of its own, not a side effect of
            // adding a library kind.
            LibraryKind::Recordings => Ok(None),
            LibraryKind::Movies | LibraryKind::Shows => Ok(None),
        }
    }

    /// Apply caller-supplied ids to what the scan placed.
    ///
    /// Best-effort by design: a failure here must not fail the scan. The
    /// files are indexed and playable either way, and a missing id degrades
    /// to the fuzzy title match plurx would have done anyway.
    async fn apply_ids(
        &self,
        req: &ScanRequest,
        items: &[PlacedFile],
        publisher: &PublicationStore<'_>,
    ) -> Vec<String> {
        let Some(ids) = req.ids.as_ref().filter(|i| !i.is_empty()) else {
            return Vec::new();
        };
        let mut problems = Vec::new();
        let mut seen = HashSet::new();
        for placed in items {
            if ids.episodeish {
                let Some(series_tmdb) = ids.series_tmdb else {
                    continue;
                };
                let Some(show_id) = self.show_root(placed.item_id).await else {
                    continue;
                };
                if !seen.insert(show_id) {
                    continue;
                }
                match publisher
                    .apply_series_tmdb_hint(req.library_id, show_id, series_tmdb)
                    .await
                {
                    Ok(SeriesHintOutcome::Applied | SeriesHintOutcome::AlreadyEqual) => {
                        tracing::info!(
                            target: "plurxd::integrate",
                            item = show_id,
                            tmdb = series_tmdb,
                            correlation_id = req.correlation_id.as_deref().unwrap_or("-"),
                            "applied caller-supplied series id"
                        );
                    }
                    Ok(SeriesHintOutcome::Conflict { current_tmdb_id }) => {
                        tracing::warn!(
                            target: "plurxd::integrate",
                            item = show_id,
                            current_tmdb = current_tmdb_id,
                            requested_tmdb = series_tmdb,
                            correlation_id = req.correlation_id.as_deref().unwrap_or("-"),
                            "caller-supplied series id conflicts with known metadata"
                        );
                        problems.push(format!(
                            "series TMDB hint {series_tmdb} conflicts with existing ID {current_tmdb_id} on show {show_id}; the existing ID was kept"
                        ));
                    }
                    Ok(SeriesHintOutcome::MissingOrWrongKind) => tracing::warn!(
                        target: "plurxd::integrate",
                        item = show_id,
                        tmdb = series_tmdb,
                        correlation_id = req.correlation_id.as_deref().unwrap_or("-"),
                        "series hint target is missing, outside the library, or not a show"
                    ),
                    Err(e) => tracing::warn!(
                        target: "plurxd::integrate",
                        item = show_id, error = %e,
                        correlation_id = req.correlation_id.as_deref().unwrap_or("-"),
                        "could not apply caller-supplied series id"
                    ),
                }
                continue;
            }

            if !seen.insert(placed.item_id) {
                continue;
            }
            let patch = MetadataPatch {
                tmdb_id: ids.tmdb,
                imdb_id: ids.imdb.clone(),
                ..Default::default()
            };
            match publisher.apply_metadata(placed.item_id, &patch).await {
                Ok(_) => tracing::info!(
                    target: "plurxd::integrate",
                    item = placed.item_id,
                    tmdb = patch.tmdb_id.unwrap_or(0),
                    correlation_id = req.correlation_id.as_deref().unwrap_or("-"),
                    "applied caller-supplied ids"
                ),
                Err(e) => tracing::warn!(
                    target: "plurxd::integrate",
                    item = placed.item_id, error = %e,
                    correlation_id = req.correlation_id.as_deref().unwrap_or("-"),
                    "could not apply caller-supplied ids; falling back to title matching"
                ),
            }
        }
        problems
    }

    /// Apply Curator's exact work/edition relation after local EPUB
    /// enrichment. Source precedence is also enforced in the store, so this
    /// ordering is defense in depth rather than a convention later scans can
    /// accidentally reverse.
    async fn apply_book_hints(
        &self,
        req: &ScanRequest,
        placed: &[PlacedFile],
        publisher: &PublicationStore<'_>,
    ) {
        let Some(hints) = req.book.as_ref() else {
            return;
        };
        let mut seen = HashSet::new();
        for file in placed {
            if !seen.insert(file.item_id) {
                continue;
            }
            let item = match self.store.get_item(file.item_id).await {
                Ok(Some(item)) if item.kind == hints.medium => item,
                Ok(_) => continue,
                Err(error) => {
                    tracing::warn!(item = file.item_id, error = %error, "reading Curator book target");
                    continue;
                }
            };
            let expected = item.poster_path.iter().cloned().collect::<Vec<_>>();
            let current_provider_cover = if item.book_metadata_source.as_deref()
                == Some(BookMetadataSource::Curator.as_str())
            {
                match metadata::book::has_curator_cover_origin(
                    self.store.as_ref(),
                    item.id,
                    item.book_edition_id.as_deref().unwrap_or_default(),
                    &expected,
                )
                .await
                {
                    Ok(value) => value,
                    Err(error) => {
                        tracing::warn!(item = item.id, %error, "reading current Curator cover origin");
                        continue;
                    }
                }
            } else {
                false
            };
            let mut prepared_cover = None;
            if let Some(url) = hints.cover_url.as_deref() {
                match metadata::book::fetch_curator_cover(item.id, url).await {
                    Ok(cover) => {
                        let target = self.artwork_dir.join(cover.filename());
                        match metadata::reserve_artwork_publication(target) {
                            Ok(reservation) => prepared_cover = Some((cover, reservation, url)),
                            Err(error) => tracing::warn!(
                                item = item.id,
                                %error,
                                "reserving Curator cover publication"
                            ),
                        }
                    }
                    Err(error) => {
                        tracing::warn!(item = item.id, error = %error, "fetching Curator book cover");
                    }
                }
            }
            if !curator_pairing_can_advance(
                item.book_edition_id.as_deref(),
                current_provider_cover,
                &hints.edition_id,
                prepared_cover.is_some(),
            ) {
                tracing::warn!(
                    item = item.id,
                    current_edition = item.book_edition_id.as_deref().unwrap_or("-"),
                    requested_edition = %hints.edition_id,
                    "retaining Curator edition because its replacement cover is unavailable"
                );
                continue;
            }
            let (poster_path, required_origin) = if let Some((cover, reservation, url)) =
                prepared_cover.take()
            {
                let filename = cover.filename().to_owned();
                if let Err(error) =
                    metadata::book::publish_curator_cover(&self.artwork_dir, cover, reservation)
                        .await
                {
                    tracing::warn!(item = item.id, %error, "publishing Curator book cover");
                    continue;
                }
                let key =
                    metadata::book::curator_cover_origin_key(item.id, &hints.edition_id, &filename);
                let Some(origin) = metadata::book::curator_cover_origin_value(
                    &hints.edition_id,
                    Some(url),
                    Some(&filename),
                ) else {
                    tracing::warn!(
                        item = item.id,
                        "validated Curator cover origin became invalid"
                    );
                    continue;
                };
                if let Err(error) = publisher.put_setting_if_absent(&key, &origin).await {
                    tracing::warn!(item = item.id, %error, "persisting Curator cover origin");
                    continue;
                }
                (Some(filename), Some((key, origin)))
            } else {
                (None, None)
            };
            let patch = BookMetadataPatch {
                title: hints.title.clone(),
                author: hints.author.clone(),
                work_id: Some(hints.work_id.clone()),
                edition_id: Some(hints.edition_id.clone()),
                poster_path,
                source: BookMetadataSource::Curator,
                required_origin,
            };
            match publisher
                .apply_book_metadata_if_current(&item, &patch, None)
                .await
            {
                Ok(true) => {
                    tracing::info!(
                        target: "plurxd::integrate",
                        item = item.id,
                        work = %hints.work_id,
                        edition = %hints.edition_id,
                        correlation_id = req.correlation_id.as_deref().unwrap_or("-"),
                        "applied Curator book metadata"
                    );
                }
                Ok(false) => tracing::info!(
                    target: "plurxd::integrate",
                    item = item.id,
                    correlation_id = req.correlation_id.as_deref().unwrap_or("-"),
                    "Curator pairing lost a concurrent update; retaining the newer item"
                ),
                Err(error) => tracing::warn!(
                    target: "plurxd::integrate",
                    item = item.id,
                    error = %error,
                    correlation_id = req.correlation_id.as_deref().unwrap_or("-"),
                    "could not apply Curator book metadata"
                ),
            }
        }
    }

    /// Walk up to the item that carries a show's identity: an episode's ids
    /// belong to its series, not to the episode row.
    async fn show_root(&self, item_id: i64) -> Option<i64> {
        let mut current = self.store.get_item(item_id).await.ok()??;
        for _ in 0..4 {
            match current.parent_id {
                Some(parent) => current = self.store.get_item(parent).await.ok()??,
                None => break,
            }
        }
        Some(current.id)
    }

    async fn run_scan(
        &self,
        library_id: i64,
        progress: Arc<ScanProgress>,
        force_metadata: bool,
        lease: &ActiveJobLease,
    ) -> Result<TargetedScan, StoreError> {
        let mut status = ScanStatus {
            running: true,
            started_at: Some(now()),
            ..Default::default()
        };

        let library = match self.store.get_library(library_id).await {
            Ok(Some(lib)) => lib,
            Ok(None) => {
                self.finish(library_id, error_status("library not found"))
                    .await;
                return Err(StoreError::Task("library not found".into()));
            }
            Err(e) => {
                tracing::warn!(
                    library = library_id,
                    stage = "load_library",
                    error = %e,
                    "library scan failed"
                );
                self.finish(library_id, error_status(&e.to_string())).await;
                return Err(e);
            }
        };

        let publisher = lease.publisher(self.store.as_ref());
        match scan::scan_library_with_publication_and_prune_percent(
            &publisher,
            &library,
            Some(&progress),
            self.scan_prune_percent,
        )
        .await
        {
            Ok(report) => {
                status.last_scan = Some(report);
            }
            Err(e) => {
                tracing::warn!(
                    library = library_id,
                    stage = "catalogue_scan",
                    error = %e,
                    "library scan failed"
                );
                self.finish(library_id, error_status(&e.to_string())).await;
                return Err(e);
            }
        }

        // Publish the scan result before enrichment starts, so the UI shows
        // real counts (and any problems) while metadata is still fetching.
        {
            let mut statuses = self.statuses.lock().await;
            if let Some(entry) = statuses.get_mut(&library_id) {
                entry.last_scan = status.last_scan.clone();
                entry.phase = Some("enriching".to_owned());
            }
        }

        // `None`: the whole library, which is what a full scan means. The
        // provider-choosing lives in `enrich` so the targeted path cannot
        // have a different idea of it.
        let outcome = self
            .enrich(&publisher, &library, force_metadata, None, None, None)
            .await;
        if let Some(scan) = status.last_scan.as_mut() {
            outcome.report_provider_outage(scan);
        }
        status.last_enrich = outcome.enrich;
        status.last_local_art = outcome.local_art;

        status.running = false;
        status.finished_at = Some(now());
        // Stamp the schedule from the *end* of the run, not the start: a scan
        // that takes 40 minutes on a 1-hour interval would otherwise be due
        // again 20 minutes later, and a library slower than its own interval
        // would scan without pause.
        if let Err(e) = publisher
            .mark_library_scanned(library_id, force_metadata)
            .await
        {
            tracing::warn!(
                error = %e,
                library = library_id,
                stage = "stamp_completion",
                "recording the library scan completion time failed"
            );
            self.finish(library_id, error_status(&e.to_string())).await;
            return Err(e);
        }
        notify_catalogue_mutation();
        let result = TargetedScan {
            report: status.last_scan.clone().unwrap_or_default(),
            items: Vec::new(),
        };
        self.finish(library_id, status).await;
        Ok(result)
    }

    /// The scheduler: ask [`crate::schedule::due_jobs`] once a minute, dispatch
    /// what it says, stamp what it ran.
    ///
    /// A minute is the resolution because the intervals are minutes and nothing
    /// here is urgent; the cost is one small query per tick. Scheduled and
    /// manual runs go through the same `trigger_*` methods, so a scheduled scan
    /// can't stack on top of a running one — `trigger` refuses, and the next
    /// tick tries again.
    ///
    /// The scheduler is cluster-wide work: every job it dispatches is one the
    /// cluster expects exactly one node to run. The eligibility check therefore
    /// sits on the tick, not on the spawn — a node that is a learner now may be
    /// a voter in ten minutes, and this loop has to start scheduling then
    /// without a restart. The individual leases are gated too, but skipping the
    /// tick keeps a learner from doing the reads and the log noise as well.
    ///
    /// The cluster integration feature exposes a process-
    /// local cadence override so real-daemon tests can wait on scheduler-owned
    /// prerequisites without adding a full minute to every fixture.
    pub async fn schedule_loop(self: Arc<Self>, transcode: Arc<TranscodeManager>) {
        self.close_interrupted_runs().await;
        self.scan_on_startup().await;
        #[cfg(feature = "cluster-integration-tests")]
        let interval = std::env::var("PLURX_TEST_SCHEDULER_TICK_MS")
            .ok()
            .and_then(|raw| raw.parse::<u64>().ok())
            .filter(|milliseconds| (10..=60_000).contains(milliseconds))
            .map_or(Duration::from_secs(60), Duration::from_millis);
        #[cfg(not(feature = "cluster-integration-tests"))]
        let interval = Duration::from_secs(60);
        let mut ticker = tokio::time::interval(interval);
        loop {
            ticker.tick().await;
            self.schedule_tick(&transcode).await;
        }
    }

    /// One scheduler tick, gate included.
    ///
    /// Split out from the loop above so the gate is reachable without waiting
    /// a minute for the interval. Returns whether the tick dispatched: the
    /// answer is what a test can hold on to, and it is the whole difference
    /// between a learner that quietly does nothing and one that schedules the
    /// cluster's jobs a second time.
    async fn schedule_tick(self: &Arc<Self>, transcode: &Arc<TranscodeManager>) -> bool {
        // Any node may collect expired source leases, learner or voter; the
        // collection is garbage only (capacity frees at expiry plus grace).
        self.collect_expired_source_leases().await;
        if !self.may_run_cluster_jobs().await {
            tracing::debug!("skipping a scheduler tick: this node is not a committed voter");
            return false;
        }
        self.apply_storage_domains().await;
        if let Err(error) = self.prepare_predictions().await {
            tracing::warn!(%error, "predictive preparation deferred");
        }
        if let Err(error) = self.prepare_hot_copies().await {
            tracing::warn!(%error, "hot artifact placement deferred");
        }
        if let Err(e) = self.run_due_jobs(transcode).await {
            tracing::warn!(error = %e, "scheduler tick failed");
        }
        true
    }

    /// Scan every library once at boot, if the operator asked for it.
    ///
    /// The interval schedule alone can't cover a server that was *off* while
    /// files landed: its clock only starts when the process does, so a machine
    /// powered up at noon on a daily schedule ignores everything added
    /// overnight until midnight. Off by default, like every other job.
    ///
    /// The delay is not politeness — a scan competes with the first plays of
    /// the morning for the same disks — and it is also what keeps a crash-loop
    /// from turning into a scan-loop against the media volume.
    async fn scan_on_startup(self: &Arc<Self>) {
        const SETTLE: std::time::Duration = std::time::Duration::from_secs(30);
        match self.store.get_setting(keys::JOB_SCAN_ON_STARTUP).await {
            Ok(Some(v)) if v.trim() == "1" => {}
            _ => return,
        }
        tokio::time::sleep(SETTLE).await;
        // After the settle, not before: the answer that matters is the one at
        // the moment work would start.
        if !self.may_run_cluster_jobs().await {
            tracing::debug!("startup scan skipped: this node is not a committed voter");
            return;
        }
        let libraries = match self.store.list_libraries().await {
            Ok(libraries) => libraries,
            Err(e) => {
                tracing::warn!(error = %e, "startup scan skipped: cannot list libraries");
                return;
            }
        };
        let run = self.begin_run(RunTrigger::Startup);
        let mut queued = 0;
        for library in libraries {
            if self.trigger_scan_as(library.id, ScanTrigger::Startup).await {
                queued += 1;
                tracing::info!(library = library.id, name = %library.name, "startup scan started");
            }
        }
        self.record_startup_scan(run, queued).await;
    }

    /// Independent durable consumers: discovery keeps its existing cadence,
    /// while admitted work is retried with bounded, jittered read-only polling.
    pub async fn background_work_loop(self: Arc<Self>, transcode: Arc<TranscodeManager>) {
        self.background_work_loop_with_ready(transcode, None).await;
    }

    async fn background_work_loop_with_ready(
        self: Arc<Self>,
        transcode: Arc<TranscodeManager>,
        ready: Option<tokio::sync::oneshot::Sender<()>>,
    ) {
        use plurx_core::store::background_jobs::JobKind;
        let preparation = box_background_work(|| async {
            let mut pacing = crate::background_jobs::IdlePoll::new();
            loop {
                let kinds = [
                    JobKind::TranscodePrepare,
                    JobKind::CopyOutputPrepare,
                    JobKind::EncodedOutputPrepare,
                ];
                let before = crate::background_jobs::accepted_claims(&kinds);
                // Each lane opens on its own setting: speculative work on the
                // discovery schedule, viewer-demand output preparation on its
                // Developer switch. An unreadable switch closes the output
                // lane for this tick.
                let (lanes, _) = read_preparation_lanes(&self.applied).await;
                let lanes = self.executable_lanes(lanes).await;
                if !lanes.is_empty() {
                    Arc::clone(&self)
                        .work_pretranscode_queue(Arc::clone(&transcode), lanes)
                        .await;
                }
                let progressed = crate::background_jobs::accepted_claims(&kinds) != before;
                tokio::time::sleep(pacing.delay(progressed)).await;
            }
        });
        // Beside the passes, not between them: a pass can wait for the heavy
        // lane as long as the job ahead of it runs.
        let preparation_drain = box_background_work(|| async {
            loop {
                // The disabled output kinds are drained on every node whether
                // or not anything here can execute them. An unreadable switch
                // skips the drain: an error is not the operator saying off.
                if read_preparation_lanes(&self.applied).await.1 {
                    // It cancels queued rows, so it acts on the Store's
                    // switch, not the view the lanes open on.
                    self.drain_output_preparation_from_store().await;
                }
                // Draining lists queued rows, a replicated read; once a minute
                // is prompt enough for a switch an operator just turned off.
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
        let fragments = box_background_work(|| async {
            let mut pacing = crate::background_jobs::IdlePoll::new();
            let mut wake = crate::background_work::subscribe_fragment_analysis();
            if let Some(ready) = ready {
                let _ = ready.send(());
            }
            loop {
                let kinds = [
                    JobKind::FragmentIndexBuild,
                    JobKind::ArtifactHydrate,
                    JobKind::SplitTrueHdPrepare,
                    JobKind::AudioPacketPrepare,
                ];
                let before = crate::background_jobs::accepted_claims(&kinds);
                #[cfg(unix)]
                if !self.split_truehd_working.swap(true, Ordering::AcqRel) {
                    let jobs = Arc::clone(&self);
                    let transcode = Arc::clone(&transcode);
                    tokio::spawn(async move {
                        let _guard = SplitTrueHdWorkingGuard(Arc::clone(&jobs));
                        if let Err(error) = crate::copy_analysis::truehd_work::work_one(
                            Arc::clone(&jobs.store),
                            Arc::clone(&jobs.job_authority),
                            &transcode,
                            jobs.coordinator.node_id(),
                        )
                        .await
                        {
                            tracing::warn!(%error, "claiming soundtrack preparation");
                        }
                    });
                }
                // Copy-range observations are metadata-owned Analysis work of
                // their own, independent of the optional cluster cache build.
                if self
                    .job_authority
                    .may_execute_job(JobKind::FragmentIndexPublish)
                    .await
                {
                    let jobs = Arc::clone(&self);
                    let transcode = Arc::clone(&transcode);
                    tokio::spawn(async move {
                        let policy = lane_analysis_retry_policy(&jobs.applied).await;
                        let context = crate::copy_analysis::CopyAnalysisContext {
                            store: Arc::clone(&jobs.store),
                            node_id: jobs.coordinator.node_id().to_owned(),
                            cache_dir: transcode.runtime_cache_dir().to_path_buf(),
                            checkpoint_root: jobs.source_checkpoint_dir.clone(),
                            lease_ms: policy.lease_ms,
                            renew_every: policy.renew_every(),
                            retry_ms: policy.backoff_base_ms,
                            retry_max_ms: policy.backoff_max_ms,
                            metrics: jobs.analysis_metrics.clone(),
                            copy_memory: transcode.admissions().copy_memory(),
                        };
                        crate::copy_analysis::work_copy_observations(
                            &jobs.copy_analysis,
                            Arc::new(context),
                        )
                        .await;
                    });
                }
                let may_build = self
                    .job_authority
                    .may_execute_job(JobKind::FragmentIndexBuild)
                    .await;
                let pending_chapters = self
                    .playback_chapter_admissions
                    .lock()
                    .is_ok_and(|pending| !pending.is_empty());
                if ((may_build || pending_chapters)
                    && !self.cluster_analysis_working.load(Ordering::Acquire))
                    || (may_build && !self.cluster_index_working.load(Ordering::Acquire))
                {
                    // Keep listening for viewer wakeups while a source read or
                    // artifact build owns its own fenced pass. The independent
                    // local guards above and in the worker coalesce duplicate
                    // wakes without blocking this dispatch loop for minutes.
                    let jobs = Arc::clone(&self);
                    let transcode = Arc::clone(&transcode);
                    tokio::spawn(async move {
                        jobs.work_cluster_fragment_index_queue(transcode).await;
                    });
                }
                let progressed = crate::background_jobs::accepted_claims(&kinds) != before;
                tokio::select! {
                    _ = wake.recv() => {},
                    () = tokio::time::sleep(pacing.delay(progressed)) => {},
                }
            }
        });
        let libraries = box_background_work(|| async {
            loop {
                let progressed = self.drive_library_queue(&transcode).await;
                if progressed {
                    continue;
                }
                tokio::select! {
                    () = self.library_wake.notified() => {},
                    () = tokio::time::sleep(self.library_readiness.poll_interval()) => {},
                }
            }
        });
        let subtitles = box_background_work(|| async {
            let mut pacing = crate::background_jobs::IdlePoll::new();
            loop {
                let progressed = self.work_subtitle_queue(&transcode).await;
                tokio::time::sleep(pacing.delay(progressed)).await;
            }
        });
        tokio::join!(
            preparation,
            preparation_drain,
            fragments,
            libraries,
            subtitles
        );
    }

    async fn collect_expired_source_leases(&self) {
        if let Err(error) = self.store.reap_expired_source_leases(clock_ms()).await {
            tracing::warn!(%error, "collecting expired source leases");
        }
        crate::source_custody::source_pressure_changed().notify_waiters();
    }

    async fn apply_storage_domains(&self) {
        use plurx_core::store::background_jobs_resources::StorageDomainApply;
        match self.store.apply_pending_storage_domains(clock_ms()).await {
            Ok(StorageDomainApply::Applied { revision }) => {
                tracing::info!(revision, "saved storage domains are now in effect");
            }
            Ok(StorageDomainApply::Superseded { revision }) => {
                tracing::info!(
                    revision,
                    "saved storage domains superseded by another mapping change"
                );
            }
            Ok(StorageDomainApply::Waiting { .. } | StorageDomainApply::NothingPending) => {}
            Err(error) => tracing::warn!(%error, "storage domain application unavailable"),
        }
    }

    async fn maintain_background_queue(self: Arc<Self>) {
        if self.background_upkeep_running.swap(true, Ordering::AcqRel) {
            return;
        }
        let _guard = BackgroundUpkeepGuard(Arc::clone(&self));
        if !self.may_run_cluster_jobs().await {
            return;
        }
        // A dead worker's job otherwise stays `running` until a claimer
        // happens to reach it in candidate order. The sweep revokes leases on
        // this node's clock, so it runs only where the rest of queue upkeep
        // does (committed voters, behind `may_run_cluster_jobs`). Its grace
        // equals the source lease grace, so a swept job's last reader no
        // longer counts against any claim.
        if let Err(error) = self.store.requeue_expired_running_jobs(clock_ms()).await {
            tracing::warn!(%error, "requeueing expired-lease background jobs");
        }
        if let Err(error) = self.store.maintain_jobs(clock_ms()).await {
            tracing::warn!(%error, "durable queue upkeep unavailable");
        }
        self.apply_storage_domains().await;
        if let Err(error) = self.store.import_legacy_jobs(clock_ms()).await {
            tracing::warn!(%error, "durable queue legacy import unavailable");
        }
    }

    async fn run_due_jobs(
        self: &Arc<Self>,
        transcode: &Arc<TranscodeManager>,
    ) -> Result<(), plurx_core::error::StoreError> {
        // Receipt expiry and cancelled-owner cleanup continue even when every
        // background feature preference is off. The Store skips idle writes.
        let upkeep = Arc::clone(self);
        tokio::spawn(async move {
            upkeep.maintain_background_queue().await;
        });
        let libraries = self.store.list_libraries().await?;
        let (vod_index_mins, last_vod_index) = self.analysis_discovery().await;
        let global = GlobalSchedule {
            probe_retry_mins: self.job_interval(keys::JOB_PROBE_RETRY_MINS).await,
            last_probe_retry: self.job_stamp(keys::JOB_LAST_PROBE_RETRY).await,
            // The one job whose absent setting is not "off". A default of 0
            // here would ship the exact bug this job exists to fix: every
            // item whose poster download failed would sit there with a blank
            // card until someone found a button to press, which is the state
            // that made the job necessary in the first place.
            artwork_retry_mins: self
                .job_interval_or(
                    keys::JOB_ARTWORK_RETRY_MINS,
                    keys::ARTWORK_RETRY_DEFAULT_MINS,
                )
                .await,
            last_artwork_retry: self.job_stamp(keys::JOB_LAST_ARTWORK_RETRY).await,
            transcode_cleanup_mins: self.job_interval(keys::JOB_TRANSCODE_CLEANUP_MINS).await,
            last_transcode_cleanup: self
                .job_stamp(&self.local_job_key(keys::JOB_LAST_TRANSCODE_CLEANUP))
                .await,
            last_telemetry_prune: self
                .job_stamp(&self.local_job_key(keys::JOB_LAST_TELEMETRY_PRUNE))
                .await,
            cache_produce_mins: self.job_interval(keys::JOB_CACHE_PRODUCE_MINS).await,
            last_cache_produce: self.job_stamp(keys::JOB_LAST_CACHE_PRODUCE).await,
            vod_index_mins,
            last_vod_index,
        };
        for job in due_jobs(now(), &libraries, global) {
            match job {
                DueJob::Scan(id) => {
                    if self.trigger_scan_as(id, ScanTrigger::Scheduled).await {
                        tracing::info!(library = id, "scheduled scan queued");
                    }
                }
                DueJob::Refresh(id) => {
                    if self.trigger_refresh_as(id, ScanTrigger::Scheduled).await {
                        tracing::info!(library = id, "scheduled metadata refresh queued");
                    }
                }
                // Server-wide jobs are stamped before dispatch so one failure
                // cannot retry every minute forever.
                DueJob::RetryProbes => {
                    if let Some(lease) = self.acquire_job("repair:probe".to_owned()).await? {
                        let run = self.begin_run(RunTrigger::Scheduled);
                        self.run_probe_retry(lease, run).await?;
                    }
                }
                DueJob::RetryArtwork => {
                    // Unlike probe retry, this can perform hundreds of paced
                    // provider calls. Keep it off the scheduler task so scans
                    // and disk cleanup remain dispatchable while it runs.
                    let state = Arc::clone(self);
                    tokio::spawn(async move { state.artwork_retry_pass().await });
                }
                DueJob::CleanupTranscode => {
                    // A Run now still sweeping is this tick's work done; a
                    // second record would only replace its result.
                    if let Some(running) = self.mark_running(MaintenanceJob::TranscodeCleanup) {
                        let run = self.begin_run(RunTrigger::Scheduled);
                        self.run_transcode_cleanup(transcode, run, running).await;
                    }
                }
                DueJob::PruneTelemetry => {
                    let removed = self.prune_telemetry(now()).await?;
                    self.stamp_local(keys::JOB_LAST_TELEMETRY_PRUNE).await;
                    if removed > 0 {
                        tracing::info!(removed, "pruned aged playback telemetry");
                    }
                }
                DueJob::BuildFragmentIndexes => {
                    // Node-local work on node-local files, so the lease is
                    // only about not running two passes on THIS node — the
                    // single-flight guard inside does the rest.
                    let state = Arc::clone(self);
                    let transcode = Arc::clone(transcode);
                    tokio::spawn(async move {
                        state.build_fragment_indexes(transcode).await;
                    });
                }
                DueJob::ProduceCache => {
                    // Candidate generation is the singleton half. It only
                    // ranks and enqueues; every node's worker below competes
                    // for distinct execution rows.
                    let state = Arc::clone(self);
                    let transcode = Arc::clone(transcode);
                    tokio::spawn(async move {
                        state.enqueue_pretranscode_pass(transcode).await;
                    });
                }
            }
        }

        // Discovery's tick also acts as a local wake hint. The independent
        // durable consumer handles restart/retry latency between these ticks;
        // both paths share the same physical worker guard.
        if global.cache_produce_mins > 0 {
            let state = Arc::clone(self);
            let transcode = Arc::clone(transcode);
            tokio::spawn(async move {
                // Not narrowed by job authority, as before the lanes existed:
                // this pass also runs the node's local cachekeep sweep, which
                // a node owes its own cache whatever rows it may execute.
                // `claim_pretranscode` still checks authority per kind.
                let lanes = read_preparation_lanes(&state.applied).await.0;
                if !lanes.is_empty() {
                    Arc::clone(&state)
                        .work_pretranscode_queue(transcode, lanes)
                        .await;
                }
            });
        }

        // Discovery stays on the configured library cadence, but execution is
        // an active shared queue: every scheduler tick lets voters compete for
        // the two cluster-wide media-read slots. A request miss can therefore
        // enqueue an exact key without waiting for another discovery pass.
        {
            let state = Arc::clone(self);
            let transcode = Arc::clone(transcode);
            tokio::spawn(async move {
                state.work_cluster_fragment_index_queue(transcode).await;
            });
        }

        // Permanent conversion is an active durable queue. Discovery honors
        // each library's `auto` policy; manual rows use the same worker and do
        // not wait for a separate cadence.
        // Orphan recovery guards are filesystem lifecycle state, not a media
        // conversion. Always dispatch the bounded worker so it can retire one
        // orphan even when this node has no usable dovi_tool/mkvmerge; the
        // worker returns before discovery/conversion when tools are absent.
        let state = Arc::clone(self);
        let capacity: Arc<dyn crate::dv_disk::DvDiskCapacity> = Arc::clone(transcode) as _;
        tokio::spawn(async move {
            #[cfg(test)]
            let observer = Arc::clone(&state);
            state.work_dv_disk_queue(capacity).await;
            #[cfg(test)]
            observer.dv_disk_tick_finished.notify_one();
        });

        // Not a `DueJob`: there is no interval to decide about. It runs on
        // every tick while it is armed and stops by disarming itself, which
        // is the whole of its schedule — putting that through `due_jobs`
        // would be a scheduling decision that isn't one.
        if metadata::genres::is_armed(self.store.as_ref()).await {
            let state = Arc::clone(self);
            tokio::spawn(async move { state.genre_backfill_pass().await });
        }
        // Also not a `DueJob`, and deliberately not hung off the VOD index
        // tick: `vod_index_mins = 0` is an operator-offered "Paused", and a
        // schema migration whose data half a preference can switch off is a
        // library that silently keeps a column of nulls.
        {
            let state = Arc::clone(self);
            tokio::spawn(async move { state.backfill_dolby_vision_facts().await });
        }
        {
            let state = Arc::clone(self);
            tokio::spawn(async move { state.backfill_video_codec_tags().await });
        }
        {
            let state = Arc::clone(self);
            tokio::spawn(async move { state.backfill_field_order().await });
        }
        {
            let state = Arc::clone(self);
            tokio::spawn(async move { state.backfill_audio_sample_entries().await });
        }
        {
            let state = Arc::clone(self);
            tokio::spawn(async move { state.backfill_luminance_facts().await });
        }
        {
            let state = Arc::clone(self);
            tokio::spawn(async move { state.backfill_frame_luminance().await });
        }
        {
            let state = Arc::clone(self);
            tokio::spawn(async move { state.backfill_unsignalled_transfer().await });
        }
        {
            let state = Arc::clone(self);
            tokio::spawn(async move { state.backfill_hdr10plus_frames().await });
        }
        {
            let state = Arc::clone(self);
            tokio::spawn(async move { state.observe_hdr10plus_authored().await });
        }
        {
            let state = Arc::clone(self);
            tokio::spawn(async move { state.backfill_dv_packet_sample().await });
        }
        Ok(())
    }

    /// Run one bounded artwork-retry batch outside the scheduler task.
    async fn artwork_retry_pass(self: Arc<Self>) {
        if self.retrying_artwork.swap(true, Ordering::Relaxed) {
            tracing::debug!("an artwork retry pass is already running; skipping this one");
            return;
        }
        let guard = ArtworkRetryGuard(Arc::clone(&self));
        match self.acquire_job("provider:artwork".to_owned()).await {
            Ok(Some(lease)) => {
                let run = self.begin_run(RunTrigger::Scheduled);
                self.run_artwork_retry(lease, guard, run).await;
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(error = %error, "artwork retry lease failed"),
        }
    }

    /// One bounded pass over the titles whose logo is not known yet, run after
    /// each artwork retry by the node that did it. Its own lease: a pass can
    /// take minutes, and the artwork one would keep Fix Match and Refresh
    /// artwork out for all of them. Neither needs keeping out, since a logo is
    /// recorded only while the title still has the TMDB id it was asked for.
    pub(super) async fn title_logo_pass(self: Arc<Self>) {
        if self.fetching_title_logos.swap(true, Ordering::Relaxed) {
            tracing::debug!("a title logo pass is already running; skipping this one");
            return;
        }
        let _guard = TitleLogoGuard(Arc::clone(&self));
        let lease = match self.acquire_job("provider:title-logos".to_owned()).await {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "title logo lease failed");
                return;
            }
        };
        let lost = lease.loss_token();
        let publisher = lease.publisher(self.store.as_ref());
        let result = tokio::select! {
            result = self.sweep_title_logos(&publisher) => result,
            () = lost.cancelled() => Err(StoreError::Task(
                "cluster title logo lease was lost".to_owned(),
            )),
        };
        if let Err(error) = result {
            tracing::warn!(%error, "title logo pass failed");
        }
        drop(publisher);
        let _ = lease.release().await;
    }

    /// Ask TMDB for the logo of titles it has not been asked about: a library
    /// enriched before logos existed, a new match by any node, and answers old
    /// enough to check again.
    async fn sweep_title_logos(&self, publisher: &PublicationStore<'_>) -> Result<(), StoreError> {
        let Some(key) = self
            .store
            .get_setting(keys::TMDB_API_KEY)
            .await?
            .filter(|key| !key.is_empty())
        else {
            return Ok(());
        };
        let titles = self
            .store
            .title_logo_candidates(now(), TITLE_LOGO_BATCH)
            .await?;
        if titles.is_empty() {
            return Ok(());
        }
        tokio::fs::create_dir_all(&self.artwork_dir)
            .await
            .map_err(|error| StoreError::Task(format!("artwork directory: {error}")))?;
        let tmdb = self
            .tmdb_client(key)
            .with_budget(publisher.provider_budget(Arc::clone(&self.store)));
        let stored =
            metadata::title_logo::fetch_title_logos(publisher, &tmdb, &self.artwork_dir, &titles)
                .await;
        tracing::info!(asked = titles.len(), stored, "title logo sweep finished");
        Ok(())
    }

    /// Delete a bounded amount of expired telemetry. Ten small batches keep a
    /// long-disabled node from monopolizing SQLite when retention is re-armed;
    /// another daily pass continues the backlog without an unbounded delete.
    async fn prune_telemetry(&self, now_secs: i64) -> Result<u64, StoreError> {
        const BATCH: i64 = 1_000;
        const MAX_BATCHES: usize = 10;
        let retain_days = self
            .job_interval_or(
                keys::TELEMETRY_RETAIN_DAYS,
                keys::TELEMETRY_RETAIN_DEFAULT_DAYS,
            )
            .await;
        let mut removed = 0;
        if retain_days > 0 {
            let before_ms = now_secs
                .saturating_sub(retain_days.saturating_mul(24 * 60 * 60))
                .saturating_mul(1_000);
            for _ in 0..MAX_BATCHES {
                let batch = self.store.prune_playback_events(before_ms, BATCH).await?;
                removed += batch;
                if batch < BATCH as u64 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        }
        let prior_before_ms = now_secs
            .saturating_sub(keys::NETWORK_PRIOR_RETAIN_DAYS * 24 * 60 * 60)
            .saturating_mul(1_000);
        for _ in 0..MAX_BATCHES {
            let batch = self
                .store
                .prune_network_priors(prior_before_ms, BATCH)
                .await?;
            removed += batch;
            if batch < BATCH as u64 {
                break;
            }
            tokio::task::yield_now().await;
        }
        Ok(removed)
    }

    /// One paced, resumable pass of the genre backfill (S3).
    ///
    /// Spawned rather than run inline for the reason the producer is: a pass
    /// is up to [`metadata::genres::BATCH`] paced provider calls, and the tick
    /// it would otherwise block is what starts scans and sweeps. The guard is
    /// what makes "every tick" safe — a pass still going when the next minute
    /// arrives is not joined by a second one reading the same cursor.
    async fn genre_backfill_pass(self: Arc<Self>) {
        if self.backfilling_genres.swap(true, Ordering::Relaxed) {
            tracing::debug!("a genre backfill pass is already running; skipping this one");
            return;
        }
        let _guard = GenreBackfillGuard(Arc::clone(&self));
        let lease = match self.acquire_job("provider:genres".to_owned()).await {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(error = %error, "genre backfill lease failed");
                return;
            }
        };
        let lost = lease.loss_token();
        let publisher = lease.publisher(self.store.as_ref());

        // No key configured is not a reason to skip the pass: anime libraries
        // enrich from AniList, which needs none, and those titles are exactly
        // as entitled to genres as the rest.
        let tmdb = match self.store.get_setting(keys::TMDB_API_KEY).await {
            Ok(Some(key)) if !key.is_empty() => Some(
                TmdbClient::new(key)
                    .with_budget(publisher.provider_budget(Arc::clone(&self.store))),
            ),
            Ok(_) => None,
            Err(e) => {
                tracing::warn!(error = %e, "genre backfill: reading TMDB key");
                None
            }
        };
        let anilist =
            AniListClient::new().with_budget(publisher.provider_budget(Arc::clone(&self.store)));
        let report = tokio::select! {
            report = metadata::genres::backfill_pass_with_publication(
                &publisher,
                tmdb.as_ref(),
                &anilist,
                metadata::genres::PACE,
            ) => report,
            () = lost.cancelled() => {
                tracing::warn!("genre backfill stopped after losing its cluster lease");
                None
            },
        };
        if let Some(report) = report {
            for problem in &report.problems {
                tracing::error!(problem = %problem, "genre backfill problem");
            }
            *self.last_genre_backfill.lock().await = Some(report);
        }
        drop(publisher);
        let _ = lease.release().await;
    }

    /// Singleton half of speculative production: rank likely titles and put
    /// their immutable source generations on the distributed queue.
    async fn enqueue_pretranscode_pass(self: Arc<Self>, transcode: Arc<TranscodeManager>) {
        let lease = match self.acquire_job("candidate:pretranscode".to_owned()).await {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(error = %error, "pre-transcode candidate lease failed");
                return;
            }
        };
        let publisher = lease.publisher(self.store.as_ref());
        self.stamp(keys::JOB_LAST_CACHE_PRODUCE, &publisher).await;
        let _running = self.mark_running(MaintenanceJob::CacheProduce);
        let run = self.begin_run(RunTrigger::Scheduled);
        self.record_cache_produce(&run, &publisher, None).await;
        let lost = lease.loss_token();
        use crate::produce;
        let discoveries = match self.prediction_discoveries().await {
            Ok(discoveries) => discoveries,
            Err(error) => {
                tracing::warn!(%error, "candidate generator could not read demand");
                self.record_cache_produce(&run, &publisher, Some(Err(error.to_string())))
                    .await;
                drop(publisher);
                let _ = lease.release().await;
                return;
            }
        };
        let mut candidates = Vec::with_capacity(PRODUCE_MAX_PER_PASS);
        for prediction in discoveries {
            let discovery = prediction.discovery;
            let file = if let Some(file_id) = prediction.file_id {
                self.store.get_file(file_id).await.ok().flatten()
            } else {
                self.store
                    .files_for_item(discovery.item_id)
                    .await
                    .ok()
                    .and_then(|files| files.into_iter().next())
            };
            let Some(file) = file else {
                continue;
            };
            if !produce::worth_producing(&file) {
                continue;
            }
            candidates.push((
                produce::Candidate {
                    file_id: file.id,
                    item_id: discovery.item_id,
                    title: discovery.title,
                    reason: discovery.reason,
                },
                file,
            ));
            if candidates.len() == PRODUCE_MAX_PER_PASS {
                break;
            }
        }
        let total = candidates.len();
        let mut enqueued = 0_u64;
        let mut skipped = 0_u64;
        let mut reasons = std::collections::BTreeMap::<&'static str, u64>::new();
        let policy = match transcode.try_pretranscode_policy_snapshot().await {
            Ok(policy) => policy,
            Err(error) => {
                tracing::warn!(%error, "candidate generation could not read transcode policy");
                self.record_cache_produce(&run, &publisher, Some(Err(error.to_string())))
                    .await;
                drop(publisher);
                let _ = lease.release().await;
                return;
            }
        };
        for (i, (c, file)) in candidates.into_iter().enumerate() {
            if lost.is_cancelled() {
                tracing::warn!("candidate generation stopped after losing its cluster lease");
                skipped += (total - i) as u64;
                reasons.insert("lease_lost", (total - i) as u64);
                break;
            }
            let height = policy.target_height(&file);
            let decoder = match file.video_codec.as_deref() {
                Some("h264" | "avc") => "h264",
                Some("hevc" | "h265" | "hevc10") => "hevc",
                Some("vp8") => "vp8",
                Some("vp9") => "vp9",
                Some("av1") => "av1",
                Some("mpeg4") => "mpeg4",
                Some("mpeg2video") => "mpeg2video",
                _ => {
                    skipped += 1;
                    *reasons.entry("unsupported_decoder_contract").or_default() += 1;
                    continue;
                }
            };
            // Dolby Vision needs an RPU-aware renderer capability, not the
            // ordinary HDR tone-map bit. Keep it on the live path until the
            // queue contract can express that exact proof.
            if file.hdr.as_deref() == Some("dolby_vision") {
                skipped += 1;
                *reasons
                    .entry("dolby_renderer_contract_pending")
                    .or_default() += 1;
                continue;
            }
            let Some(duration_ms) = file.duration_ms.filter(|duration| *duration > 0) else {
                skipped += 1;
                *reasons.entry("missing_duration").or_default() += 1;
                continue;
            };
            let Some(peak_kbps) = crate::transcode::ladder(file.height)
                .into_iter()
                .find(|rung| rung.height == height)
                .map(|rung| rung.peak_kbps)
            else {
                skipped += 1;
                *reasons.entry("missing_output_contract").or_default() += 1;
                continue;
            };
            const GENERATION_OVERHEAD_BYTES: i64 = 64 * 1024 * 1024;
            let artifact_bytes = duration_ms
                .saturating_mul(i64::from(peak_kbps))
                .saturating_div(8);
            // Retained parts plus one complete copied generation are the
            // portable worst case on filesystems without hard-link support.
            let scratch_bytes = artifact_bytes
                .saturating_mul(2)
                .saturating_add(GENERATION_OVERHEAD_BYTES);
            let mut hasher = Sha256::new();
            for value in [
                file.id.to_string(),
                file.size.to_string(),
                file.mtime.to_string(),
                height.to_string(),
                policy.generation.clone(),
            ] {
                hasher.update((value.len() as u64).to_be_bytes());
                hasher.update(value.as_bytes());
            }
            let requirements = PretranscodeRequirements {
                version: PretranscodeRequirements::VERSION,
                decoder: decoder.to_owned(),
                acceptable_encoder_families: policy.acceptable_encoder_families(),
                output_contract: "hls-mpegts-v1".to_owned(),
                tone_map: file.hdr.is_some(),
                output_grade: "sdr".to_owned(),
                scratch_bytes,
            };
            let created_at_ms = clock_ms();
            let priority_base = match c.reason {
                produce::REASON_IN_PROGRESS => 300,
                produce::REASON_NEXT_UP => 200,
                _ => 100,
            };
            let job = NewPretranscodeJob {
                id: uuid::Uuid::new_v4().to_string(),
                dedupe_key: hex::encode(hasher.finalize()),
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
                target_height: height,
                policy_generation: policy.generation.clone(),
                requirements_json: serde_json::to_string(&requirements)
                    .expect("bounded pre-transcode requirements serialize"),
                reason: produce::queue_reason(c.reason)
                    .expect("ranked discovery reasons have stable queue identifiers")
                    .to_owned(),
                priority: priority_base + i64::try_from(total.saturating_sub(i)).unwrap_or(0),
                not_before_ms: created_at_ms,
                created_at_ms,
            };
            match publisher.enqueue_durable_pretranscode(&job).await {
                Ok(true) => {
                    enqueued += 1;
                    tracing::info!(
                        job = job.id,
                        file = file.id,
                        title = %c.title,
                        reason = c.reason,
                        height,
                        "queued speculative transcode"
                    );
                }
                Ok(false) => {
                    skipped += 1;
                    *reasons.entry("already_active_or_ready").or_default() += 1;
                }
                Err(error) => {
                    skipped += 1;
                    *reasons.entry("enqueue_failed").or_default() += 1;
                    tracing::warn!(title = %c.title, %error, "could not queue speculative transcode");
                    if lost.is_cancelled() {
                        break;
                    }
                }
            }
        }
        crate::telemetry::emit(
            Arc::clone(&self.store),
            PlaybackEvent {
                at_unix_ms: clock_ms(),
                event: "producer_candidates".to_owned(),
                extra: Some(
                    serde_json::json!({
                        "enqueued": enqueued,
                        "skipped": skipped,
                        "reasons": reasons,
                    })
                    .to_string(),
                ),
                ..PlaybackEvent::default()
            },
        );
        self.record_cache_produce(
            &run,
            &publisher,
            Some(Ok(RunResult::CacheProduce { enqueued, skipped })),
        )
        .await;
        drop(publisher);
        let _ = lease.release().await;
    }

    /// Non-singleton half: every idle compatible node drains distinct queue
    /// rows through the existing preemptible producer.
    /// Build fragment indexes for files that have none.
    ///
    /// Bounded three ways on purpose, because this reads whole files off the
    /// same disks a playback reads from and buys a viewer nothing today:
    /// [`INDEX_MAX_PER_PASS`] files, [`INDEX_WINDOW`] of wall clock, and
    /// [`INDEX_FILE_BUDGET`] per file. It also declines to start while the
    /// pre-transcode worker is busy, for the same reason that worker declines
    /// to start while a foreground session is.
    ///
    /// VOD is the only segmented presentation, so a missing current index is
    /// an explicit `vod_index_pending` refusal. Empty or preempted passes must
    /// therefore remain due instead of consuming the full cadence before the
    /// scanner has published the files they need to examine.
    /// Forget node-local VOD rows whose file no longer exists.
    ///
    /// Bounded per tick rather than exhaustive: the rows are small, nothing
    /// depends on them going promptly, and a sweep that walked a whole library
    /// would compete with the indexing pass it runs in front of. Ordered by
    /// file id so consecutive ticks make progress rather than re-examining the
    /// same window.
    ///
    /// Failure is not worth interrupting the tick for. These rows are a leak,
    /// not a correctness problem -- an index whose file is gone stops matching
    /// on identity long before anyone could serve from it.
    async fn sweep_orphaned_vod_rows(&self) {
        const SWEEP_WINDOW: i64 = 512;

        let held = match self.store.vod_row_file_ids(SWEEP_WINDOW).await {
            Ok(ids) if !ids.is_empty() => ids,
            Ok(_) => return,
            Err(error) => {
                tracing::warn!(error = %error, "listing node-local VOD rows to sweep");
                return;
            }
        };
        let alive = match self.store.surviving_file_ids(&held).await {
            Ok(alive) => alive,
            Err(error) => {
                tracing::warn!(error = %error, "checking which indexed files still exist");
                return;
            }
        };

        let mut indexes = 0usize;
        let mut plans = 0usize;
        for file_id in held.iter().filter(|id| !alive.contains(id)) {
            match self.store.forget_fragment_index(*file_id).await {
                Ok(true) => indexes += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(file = file_id, error = %error, "forgetting a stale index");
                }
            }
            match self.store.forget_rendition_plans(*file_id).await {
                Ok(count) => plans += count,
                Err(error) => {
                    tracing::warn!(file = file_id, error = %error, "forgetting stale plans");
                }
            }
        }
        if indexes > 0 || plans > 0 {
            tracing::info!(
                indexes,
                plans,
                examined = held.len(),
                "swept node-local VOD rows for files that are gone"
            );
        }
    }

    /// Fill in the Dolby Vision columns from the probe JSON already stored for
    /// each file (PLAYBACK-CAPS-V2-PLAN §4.3).
    ///
    /// The incremental scanner skips unchanged files, so without this an
    /// existing library would never gain the columns short of a destructive
    /// re-add — the same reason `hdr_format` needed a backfill when it was
    /// added. No ffprobe runs: every fact comes out of JSON that was captured
    /// at scan time and has been sitting in the row ever since.
    ///
    /// Walks a node-local cursor, strictly forward, and stamps itself done
    /// when a window comes back empty. The cursor is what makes it terminate:
    /// some rows can never be fixed here — a Dolby Vision codec tag whose
    /// stored probe carries no configuration record needs a real re-probe,
    /// which is an operator action rather than a boot side-effect — and
    /// without a cursor they would sit at the front of every window forever,
    /// re-read every tick, hiding every fixable row behind them.
    ///
    /// The label moves with the columns only when it would actually change. A
    /// label naming no profile is wrong rather than merely sparse, and leaving
    /// it keeps the file unclaimable by every client — but `hdr_format` is an
    /// input to `copy_video_args`, so rewriting one re-keys that file's
    /// fragment index and orphans what was built. Comparing first makes the
    /// common case structurally free instead of empirically free.
    ///
    /// `bl_compat_id` is now an input to `copy_video_args` too — it is what
    /// `transcode::dolby_vision_has_compatible_base` reads before the label —
    /// and this backfill writes the columns unconditionally. That is free only
    /// while the stored label is the one `scan::probe::dolby_vision_label`
    /// derives from those same columns, so the two answers move together and
    /// a rewritten column cannot change the argv on its own. `probe.rs`'s
    /// `the_derived_label_is_the_label_the_scan_used_to_write` is what holds
    /// that; if the label's marker mapping and the compatibility-id set ever
    /// drift apart, this becomes a re-key of every Dolby Vision row.
    async fn backfill_dolby_vision_facts(self: Arc<Self>) {
        const BACKFILL_PER_TICK: i64 = 256;

        match self.store.get_setting(keys::JOB_DV_BACKFILL_DONE).await {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "reading the Dolby Vision backfill stamp");
                return;
            }
        }
        // One node at a time. The rows are replicated, so every voter running
        // this simultaneously would be N times the Raft writes for one
        // outcome — and a learner, which may not run cluster jobs at all,
        // would be doing them uninvited.
        let lease = match self.acquire_job("catalogue:dv-facts".to_owned()).await {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "Dolby Vision backfill lease failed");
                return;
            }
        };
        let _lease = lease;
        let cursor_key = self.local_job_key(keys::JOB_DV_BACKFILL_CURSOR);
        let cursor = self
            .store
            .get_setting(&cursor_key)
            .await
            .ok()
            .flatten()
            .and_then(|value| value.trim().parse::<i64>().ok())
            .unwrap_or(0);
        let pending = match self
            .store
            .files_missing_dolby_vision(cursor, BACKFILL_PER_TICK)
            .await
        {
            Ok(pending) => pending,
            Err(error) => {
                tracing::warn!(%error, "listing files for the Dolby Vision backfill");
                return;
            }
        };
        if pending.is_empty() {
            // Nothing left ahead of the cursor. Stamped rather than left to
            // re-ask, because the only rows that could still appear behind it
            // are ones a future scan writes, and a scan writes the columns
            // itself.
            if let Err(error) = self
                .store
                .put_setting(keys::JOB_DV_BACKFILL_DONE, "1")
                .await
            {
                tracing::warn!(%error, "stamping the Dolby Vision backfill as complete");
            } else {
                tracing::info!("dv backfill: complete");
            }
            return;
        }
        let mut updated = 0usize;
        let mut relabelled = 0usize;
        let mut without_record = 0usize;
        let mut walked = cursor;
        for (file_id, probe_json, stored_label) in pending {
            walked = walked.max(file_id);
            let facts = serde_json::from_str::<serde_json::Value>(&probe_json)
                .ok()
                .map(|value| plurx_core::scan::probe::parse_probe_json(&value));
            let Some(probe) = facts.filter(|probe| !probe.dolby_vision.is_empty()) else {
                // The row says Dolby Vision and its stored JSON has no
                // configuration record to prove it. Nothing here can fix that;
                // the cursor walks past so it cannot block the rest.
                without_record += 1;
                continue;
            };
            // Only when it would actually change. See the doc comment: this is
            // what keeps the re-index cost at zero rather than merely small.
            let label = probe
                .hdr_format
                .as_deref()
                .filter(|derived| Some(*derived) != stored_label.as_deref());
            if label.is_some() {
                relabelled += 1;
            }
            if let Err(error) = self
                .store
                .set_file_dolby_vision(file_id, probe.dolby_vision, label)
                .await
            {
                tracing::warn!(file_id, %error, "writing backfilled Dolby Vision facts");
                // Do NOT walk past a row this pass failed to write: a
                // transient store error must leave it due, not skipped.
                walked = walked.min(file_id.saturating_sub(1));
                break;
            }
            updated += 1;
        }
        if walked > cursor {
            if let Err(error) = self
                .store
                .put_setting(&cursor_key, &walked.to_string())
                .await
            {
                tracing::warn!(%error, "advancing the Dolby Vision backfill cursor");
            }
        }
        if updated > 0 || without_record > 0 {
            tracing::info!(
                updated,
                relabelled,
                without_record,
                cursor = walked,
                "dv backfill: filled Dolby Vision columns from stored probe data"
            );
        }
    }

    /// Recover the first playable video's sample-entry label from the probe
    /// JSON already stored with each catalogue row.
    ///
    /// The scanner writes this column for new and changed files. This bounded
    /// job exists for unchanged libraries: it never opens media or launches
    /// ffprobe, and it fences every write with the exact path, size, mtime and
    /// probe snapshot that produced the recovered tag.
    async fn backfill_video_codec_tags(self: Arc<Self>) {
        const BACKFILL_PER_TICK: i64 = 256;

        match self
            .store
            .get_setting(keys::JOB_VIDEO_CODEC_TAG_BACKFILL_DONE)
            .await
        {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "reading the video codec tag backfill stamp");
                return;
            }
        }
        let lease = match self
            .acquire_job("catalogue:video-codec-tag".to_owned())
            .await
        {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "video codec tag backfill lease failed");
                return;
            }
        };
        let _lease = lease;
        let cursor_key = self.local_job_key(keys::JOB_VIDEO_CODEC_TAG_BACKFILL_CURSOR);
        let cursor = self
            .store
            .get_setting(&cursor_key)
            .await
            .ok()
            .flatten()
            .and_then(|value| value.trim().parse::<i64>().ok())
            .unwrap_or(0);
        let pending = match self
            .store
            .files_missing_video_codec_tag(cursor, BACKFILL_PER_TICK)
            .await
        {
            Ok(pending) => pending,
            Err(error) => {
                tracing::warn!(%error, "listing files for the video codec tag backfill");
                return;
            }
        };
        if pending.is_empty() {
            if let Err(error) = self
                .store
                .put_setting(keys::JOB_VIDEO_CODEC_TAG_BACKFILL_DONE, "1")
                .await
            {
                tracing::warn!(%error, "stamping the video codec tag backfill as complete");
            } else {
                tracing::info!("video codec tag backfill: complete");
            }
            return;
        }

        let mut updated = 0usize;
        let mut unknown = 0usize;
        let mut fenced = 0usize;
        let mut walked = cursor;
        for candidate in pending {
            walked = walked.max(candidate.id);
            let recovered = serde_json::from_str::<serde_json::Value>(&candidate.probe_json)
                .ok()
                .map(|value| plurx_core::scan::probe::parse_probe_json(&value))
                .and_then(|probe| probe.video_codec_tag);
            let Some(tag) = recovered else {
                unknown += 1;
                continue;
            };
            match self.store.set_file_video_codec_tag(&candidate, &tag).await {
                Ok(true) => updated += 1,
                Ok(false) => fenced += 1,
                Err(error) => {
                    tracing::warn!(
                        file_id = candidate.id,
                        %error,
                        "writing a backfilled video codec tag"
                    );
                    walked = walked.min(candidate.id.saturating_sub(1));
                    break;
                }
            }
        }
        if walked > cursor {
            if let Err(error) = self
                .store
                .put_setting(&cursor_key, &walked.to_string())
                .await
            {
                tracing::warn!(%error, "advancing the video codec tag backfill cursor");
            }
        }
        tracing::info!(
            updated,
            unknown,
            fenced,
            cursor = walked,
            "video codec tag backfill: considered stored probe rows"
        );
    }

    async fn backfill_field_order(self: Arc<Self>) {
        const BACKFILL_PER_TICK: i64 = 256;

        match self
            .store
            .get_setting(keys::JOB_FIELD_ORDER_BACKFILL_DONE)
            .await
        {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "reading the field-order backfill stamp");
                return;
            }
        }
        let lease = match self.acquire_job("catalogue:field-order".to_owned()).await {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "field-order backfill lease failed");
                return;
            }
        };
        let _lease = lease;
        let cursor_key = self.local_job_key(keys::JOB_FIELD_ORDER_BACKFILL_CURSOR);
        let cursor = self
            .store
            .get_setting(&cursor_key)
            .await
            .ok()
            .flatten()
            .and_then(|value| value.trim().parse::<i64>().ok())
            .unwrap_or(0);
        let page = match plurx_core::store::field_order_backfill_page(
            self.store.as_ref(),
            cursor,
            BACKFILL_PER_TICK,
        )
        .await
        {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(%error, "field-order backfill page failed");
                return;
            }
        };
        if page.complete {
            tracing::info!("field-order backfill: complete");
            return;
        }
        if let Some((file_id, error)) = &page.write_error {
            tracing::warn!(file_id, %error, "writing a backfilled field order");
        }
        if page.cursor > cursor {
            if let Err(error) = self
                .store
                .put_setting(&cursor_key, &page.cursor.to_string())
                .await
            {
                tracing::warn!(%error, "advancing the field-order backfill cursor");
            }
        }
        tracing::info!(
            updated = page.updated,
            fenced = page.fenced,
            cursor = page.cursor,
            "field-order backfill: considered stored probe rows"
        );
    }

    /// Give each probed row's audio streams the ISO-BMFF sample-entry label
    /// its stored probe document carries.
    ///
    /// The scanner writes the label for new and changed files. The playback
    /// decision reads it to keep a file whose audio entry misnames its
    /// essence off direct play, and an unchanged file is never rescanned, so
    /// without this walk such a title would keep its broken direct play. It
    /// never opens media or launches ffprobe; the page and its fenced write
    /// are `plurx_core::store::audio_sample_entry_backfill_page`.
    async fn backfill_audio_sample_entries(self: Arc<Self>) {
        const BACKFILL_PER_TICK: i64 = 256;

        match self
            .store
            .get_setting(keys::JOB_AUDIO_SAMPLE_ENTRY_BACKFILL_DONE)
            .await
        {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "reading the audio sample-entry backfill stamp");
                return;
            }
        }
        let lease = match self
            .acquire_job("catalogue:audio-sample-entry".to_owned())
            .await
        {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "audio sample-entry backfill lease failed");
                return;
            }
        };
        let _lease = lease;
        let cursor_key = self.local_job_key(keys::JOB_AUDIO_SAMPLE_ENTRY_BACKFILL_CURSOR);
        let cursor = self
            .store
            .get_setting(&cursor_key)
            .await
            .ok()
            .flatten()
            .map(|value| plurx_core::store::AudioSampleEntryBackfillCursor::parse(&value))
            .unwrap_or_default();
        let page = match plurx_core::store::audio_sample_entry_backfill_page(
            self.store.as_ref(),
            cursor,
            BACKFILL_PER_TICK,
        )
        .await
        {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(%error, "audio sample-entry backfill page failed");
                return;
            }
        };
        if page.complete {
            tracing::info!("audio sample-entry backfill: complete");
            return;
        }
        if let Some((file_id, error)) = &page.write_error {
            tracing::warn!(file_id, %error, "writing backfilled audio sample entries");
        }
        // The cursor also moves back: a pass that met work starts over.
        if page.cursor != cursor {
            if let Err(error) = self
                .store
                .put_setting(&cursor_key, &page.cursor.to_string())
                .await
            {
                tracing::warn!(%error, "moving the audio sample-entry backfill cursor");
            }
        }
        tracing::info!(
            updated = page.updated,
            unchanged = page.unchanged,
            fenced = page.fenced,
            cursor = %page.cursor,
            "audio sample-entry backfill: considered stored probe rows"
        );
    }

    /// Classify existing HDR rows from their retained stream document. This
    /// never opens media: rows whose document carries no luminance record —
    /// HEVC that keeps MDCV/CLL only as SEI, the common case — are stamped
    /// `none`. An unchanged file is never rescanned, so nothing else would
    /// revisit them; [`Self::backfill_frame_luminance`] reads their first
    /// frame once this walk is complete.
    async fn backfill_luminance_facts(self: Arc<Self>) {
        const BACKFILL_PER_TICK: i64 = 256;
        if !matches!(
            self.store
                .get_setting(keys::JOB_LUMINANCE_BACKFILL_DONE)
                .await,
            Ok(None)
        ) {
            return;
        }
        let Ok(Some(_lease)) = self.acquire_job("catalogue:luminance".to_owned()).await else {
            return;
        };
        let cursor_key = self.local_job_key(keys::JOB_LUMINANCE_BACKFILL_CURSOR);
        let cursor = self
            .store
            .get_setting(&cursor_key)
            .await
            .ok()
            .flatten()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let pending = match self
            .store
            .files_missing_luminance(cursor, BACKFILL_PER_TICK)
            .await
        {
            Ok(pending) => pending,
            Err(error) => {
                tracing::warn!(%error, "listing files for the luminance backfill");
                return;
            }
        };
        if pending.is_empty() {
            match self
                .store
                .put_setting(keys::JOB_LUMINANCE_BACKFILL_DONE, "1")
                .await
            {
                Ok(()) => tracing::info!("luminance backfill: complete"),
                Err(error) => tracing::warn!(%error, "stamping the luminance backfill complete"),
            }
            return;
        }
        let mut walked = cursor;
        let mut updated = 0usize;
        let mut fenced = 0usize;
        for candidate in pending {
            walked = walked.max(candidate.id);
            let recovered = stored_luminance(&candidate.probe_json);
            let source = if recovered.max_cll.is_some()
                || recovered.max_fall.is_some()
                || recovered.mastering_max_luminance.is_some()
            {
                "stream"
            } else {
                "none"
            };
            match self
                .store
                .set_file_luminance(
                    &candidate,
                    recovered.max_cll,
                    recovered.max_fall,
                    recovered.mastering_max_luminance,
                    source,
                )
                .await
            {
                Ok(true) => updated += 1,
                Ok(false) => fenced += 1,
                Err(error) => {
                    tracing::warn!(file_id = candidate.id, %error, "writing backfilled luminance facts");
                    walked = walked.min(candidate.id.saturating_sub(1));
                    break;
                }
            }
        }
        if walked > cursor {
            if let Err(error) = self
                .store
                .put_setting(&cursor_key, &walked.to_string())
                .await
            {
                tracing::warn!(%error, "advancing the luminance backfill cursor");
            }
        }
        tracing::info!(
            updated,
            fenced,
            cursor = walked,
            "luminance backfill: considered stored probe rows"
        );
    }

    /// Read the first frame of every HDR row the stored-document walk left
    /// `none`, with the scanner's own bounded probe.
    ///
    /// Without this, a title mastered at 4,000 nits whose metadata lives only
    /// in frame side data tone-maps against the 1,000-nit policy default for
    /// as long as its file is unchanged: the scanner runs this read only when
    /// it probes a file, and it probes only new or changed files.
    ///
    /// What it does not cover: a row the scanner writes `none` *after* this
    /// walk has passed its id. The scanner writes `none` only once it has
    /// already attempted this same frame read on that file, at scan time, so
    /// such a row is not one that never had the read — it is one whose read
    /// found nothing or failed then, and it waits for the file's next change
    /// like every other scan-time probe fact. This walk exists for the rows
    /// that never had a frame read at all: those the stored-document walk
    /// classified from a retained stream document.
    async fn backfill_frame_luminance(self: Arc<Self>) {
        self.backfill_frame_luminance_with(
            |path| async move {
                plurx_core::scan::probe::first_frame_luminance(
                    &path,
                    "catalogue luminance backfill",
                )
                .await
            },
            plurx_core::scan::probe::self_check,
        )
        .await;
    }

    /// [`Self::backfill_frame_luminance`] with the frame read supplied, so
    /// the walk's state transitions are testable without media.
    ///
    /// One small page per tick, because each candidate opens and decodes
    /// media. The cursor only moves past a row on evidence about that row;
    /// anything that says "this node cannot read right now" stops the page
    /// where it is, so an unavailable library or a broken ffprobe is retried
    /// rather than walked to `done` having read nothing. Per candidate:
    ///
    /// - stored document not PQ/HLG without a stream luminance record (the
    ///   scanner's own eligibility for this read; the stored-document walk
    ///   stamps every unclassified HDR row, including a Dolby Vision stream
    ///   whose base layer is neither): skipped;
    /// - file on disk is not the catalogued size/mtime: skipped, because the
    ///   rescan that change triggers runs this same read;
    /// - file cannot be stat'ed: its library root is checked with the
    ///   scanner's root-availability read. Root available → the file is gone
    ///   or a dangling link, a stale row the next scan reconciles: skipped.
    ///   Root unavailable (share unmounted, media not on this node) → stop;
    /// - frame carries luminance: written as `frame`, fenced to the exact row
    ///   snapshot and to the row still being `none`;
    /// - frame carries none: stays `none`, cursor moves on;
    /// - ffprobe refused the file (a [`plurx_core::error::ProbeError::is_file_verdict`]): stays
    ///   `none`, cursor moves on — a new probe document is what earns it
    ///   another read (open question 2 of the tone-map plan). A page in
    ///   which more than one read was attempted and every one was refused
    ///   asks ffprobe's own self-check (see [`settle_refused_page`]): if it
    ///   passes, the refusals are verdicts on those files and the cursor moves
    ///   past them; only a failing self-check holds the cursor, at the first
    ///   refused row;
    /// - ffprobe could not run or did not finish (not a verdict): stop;
    /// - the store write fails: stop.
    ///
    /// The `done` stamp therefore follows a walk in which every row passed
    /// was skipped on its own facts, read, or refused by a reader that
    /// passed its own self-check — the rows it leaves `none` are the ones a
    /// frame read cannot improve until their file changes.
    async fn backfill_frame_luminance_with<F, Fut, G, GFut>(&self, read_frame: F, self_check: G)
    where
        F: Fn(PathBuf) -> Fut,
        Fut: std::future::Future<
            Output = Result<
                Option<plurx_core::scan::probe::FrameLuminance>,
                plurx_core::error::ProbeError,
            >,
        >,
        G: FnOnce() -> GFut,
        GFut: std::future::Future<Output = bool>,
    {
        const FRAME_READS_PER_TICK: i64 = 16;
        // Rows become `none` through the stored-document walk; starting
        // before it finishes would let this cursor pass ids it later stamps.
        if !matches!(
            self.store
                .get_setting(keys::JOB_LUMINANCE_BACKFILL_DONE)
                .await,
            Ok(Some(_))
        ) {
            return;
        }
        match self
            .store
            .get_setting(keys::JOB_LUMINANCE_FRAME_BACKFILL_DONE)
            .await
        {
            Ok(None) => {}
            Ok(Some(_)) => return,
            Err(error) => {
                tracing::warn!(%error, "reading the luminance frame backfill stamp");
                return;
            }
        }
        let lease = match self
            .acquire_job("catalogue:luminance-frame".to_owned())
            .await
        {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "luminance frame backfill lease failed");
                return;
            }
        };
        let lost = lease.loss_token();
        let cursor_key = self.local_job_key(keys::JOB_LUMINANCE_FRAME_BACKFILL_CURSOR);
        let cursor = self
            .store
            .get_setting(&cursor_key)
            .await
            .ok()
            .flatten()
            .and_then(|value| value.trim().parse::<i64>().ok())
            .unwrap_or(0);
        let page = match self
            .store
            .files_without_luminance_facts(cursor, FRAME_READS_PER_TICK)
            .await
        {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(%error, "listing files for the luminance frame backfill");
                let _ = lease.release().await;
                return;
            }
        };
        if page.is_empty() {
            match self
                .store
                .put_setting(keys::JOB_LUMINANCE_FRAME_BACKFILL_DONE, "1")
                .await
            {
                Ok(()) => tracing::info!("luminance frame backfill: complete"),
                Err(error) => {
                    tracing::warn!(%error, "stamping the luminance frame backfill complete");
                }
            }
            let _ = lease.release().await;
            return;
        }
        let roots: Vec<PathBuf> = match self.store.list_libraries().await {
            Ok(libraries) => libraries
                .into_iter()
                .flat_map(|library| library.paths)
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "listing library roots for the luminance frame backfill");
                let _ = lease.release().await;
                return;
            }
        };

        let mut walked = cursor;
        let mut tally = FrameBackfillTally::default();
        let mut before_first_refusal = None;
        for candidate in page {
            if lost.is_cancelled() {
                break;
            }
            if stored_luminance(&candidate.probe_json)
                .luminance_source
                .as_deref()
                != Some("none")
            {
                tally.ineligible += 1;
                walked = candidate.id;
                continue;
            }
            let path = PathBuf::from(&candidate.path);
            match scan::file_stat(&path).await {
                Ok(identity) if identity == (candidate.size, candidate.mtime) => {}
                Ok(_) => {
                    tally.changed += 1;
                    walked = candidate.id;
                    continue;
                }
                Err(error) => {
                    let root = roots
                        .iter()
                        .filter(|root| path.starts_with(root))
                        .max_by_key(|root| root.as_os_str().len());
                    // A row under no configured root belongs to no library
                    // the scanner walks; there is no mount to wait for.
                    let root_available = match root {
                        Some(root) => scan::library_root_available(root).await,
                        None => true,
                    };
                    if root_available {
                        tally.gone += 1;
                        walked = candidate.id;
                        continue;
                    }
                    tracing::info!(
                        file_id = candidate.id,
                        %error,
                        "luminance frame backfill: library root unavailable here; retrying next tick"
                    );
                    break;
                }
            }
            match read_frame(path).await {
                Ok(Some(frame)) => match self
                    .store
                    .set_file_frame_luminance(
                        &candidate,
                        frame.max_cll,
                        frame.max_fall,
                        frame.mastering_max_luminance,
                    )
                    .await
                {
                    Ok(true) => tally.observed += 1,
                    Ok(false) => tally.fenced += 1,
                    Err(error) => {
                        tracing::warn!(
                            file_id = candidate.id,
                            %error,
                            "writing first-frame luminance facts"
                        );
                        break;
                    }
                },
                Ok(None) => tally.absent += 1,
                Err(error) if error.is_file_verdict() => {
                    tally.refused += 1;
                    before_first_refusal.get_or_insert(walked);
                    tracing::warn!(
                        file_id = candidate.id,
                        %error,
                        "ffprobe refused the first frame; the row stays none"
                    );
                }
                Err(error) => {
                    tracing::warn!(
                        file_id = candidate.id,
                        %error,
                        "luminance frame backfill: ffprobe could not read here; retrying next tick"
                    );
                    break;
                }
            }
            walked = candidate.id;
        }
        walked = settle_refused_page(
            "luminance frame backfill",
            &tally,
            walked,
            before_first_refusal.unwrap_or(cursor),
            self_check,
        )
        .await;
        if walked > cursor {
            if let Err(error) = self
                .store
                .put_setting(&cursor_key, &walked.to_string())
                .await
            {
                tracing::warn!(%error, "advancing the luminance frame backfill cursor");
            }
        }
        let _ = lease.release().await;
        tracing::info!(
            observed = tally.observed,
            absent = tally.absent,
            refused = tally.refused,
            fenced = tally.fenced,
            changed = tally.changed,
            gone = tally.gone,
            ineligible = tally.ineligible,
            cursor = walked,
            "luminance frame backfill: read first frames"
        );
    }

    /// Re-probe catalogued SDR titles whose stored stream document left the
    /// transfer to the bitstream (lab F4, 2026-10-11).
    ///
    /// The scanner now asks the first frame when a 10-bit-or-deeper HEVC, AV1
    /// or VP9 stream (or a BT.2020 one) reports its transfer `unknown`, so a
    /// PQ or HLG title whose HDR lives only in its VUI/SEI is catalogued HDR.
    /// A scan is incremental on size and mtime, so the rows catalogued before
    /// that are never probed again; this walk gives each of them the same
    /// bounded first-frame read, once per leaf probe pipeline digest. The
    /// child appears on the Activity page as "catalogue HDR re-probe of
    /// titles whose stream left the transfer unsignalled", with a stop beside
    /// it.
    async fn backfill_unsignalled_transfer(self: Arc<Self>) {
        // A node that cannot name its FFprobe cannot say which classification
        // it would complete the walk for.
        let Some(digest) = plurx_core::scan::probe::pipeline_digest().await else {
            return;
        };
        self.backfill_unsignalled_transfer_with(
            &digest,
            |path| async move {
                plurx_core::scan::probe::first_frame_document(&path, UNSIGNALLED_TRANSFER_PURPOSE)
                    .await
            },
            plurx_core::scan::probe::self_check,
        )
        .await;
    }

    /// [`Self::backfill_unsignalled_transfer`] with the pipeline digest and
    /// the frame read supplied, so the walk is testable without media.
    ///
    /// It follows [`Self::backfill_frame_luminance_with`] row for row: one
    /// cluster lease (`catalogue:unsignalled-transfer`) so one node walks; at
    /// most [`UNSIGNALLED_TRANSFER_READS_PER_TICK`] reads per tick; the cursor
    /// moves past a row only on evidence about that row (ineligible document,
    /// changed or vanished file, a frame read, or a refusal by an ffprobe that
    /// passes its own self-check) and stops where this node cannot read
    /// (library root unavailable, ffprobe could not run or finish or fails its
    /// self-check, a store write failed).
    /// A frame that says PQ or HLG writes the HDR columns fenced to the exact
    /// row snapshot and to the row still being SDR; any other frame leaves
    /// the row as it is. The completion stamp holds the digest it completed
    /// for, so another classification version or FFprobe build walks again.
    async fn backfill_unsignalled_transfer_with<F, Fut, G, GFut>(
        &self,
        digest: &str,
        read_frame: F,
        self_check: G,
    ) where
        F: Fn(PathBuf) -> Fut,
        Fut: std::future::Future<Output = Result<serde_json::Value, plurx_core::error::ProbeError>>,
        G: FnOnce() -> GFut,
        GFut: std::future::Future<Output = bool>,
    {
        const PAGE: i64 = 256;
        match self
            .store
            .get_setting(keys::JOB_UNSIGNALLED_TRANSFER_BACKFILL_DONE)
            .await
        {
            Ok(Some(done)) if done == digest => return,
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "reading the unsignalled-transfer re-probe stamp");
                return;
            }
        }
        let lease = match self
            .acquire_job("catalogue:unsignalled-transfer".to_owned())
            .await
        {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "unsignalled-transfer re-probe lease failed");
                return;
            }
        };
        let lost = lease.loss_token();
        let cursor_key = self.local_job_key(keys::JOB_UNSIGNALLED_TRANSFER_BACKFILL_CURSOR);
        let cursor = self
            .store
            .get_setting(&cursor_key)
            .await
            .ok()
            .flatten()
            .and_then(|value| {
                let (for_digest, id) = value.trim().rsplit_once(':')?;
                (for_digest == digest).then(|| id.parse::<i64>().ok())?
            })
            .unwrap_or(0);
        let page = match self
            .store
            .files_with_unsignalled_transfer(cursor, PAGE)
            .await
        {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(%error, "listing files for the unsignalled-transfer re-probe");
                let _ = lease.release().await;
                return;
            }
        };
        if page.is_empty() {
            match self
                .store
                .put_setting(keys::JOB_UNSIGNALLED_TRANSFER_BACKFILL_DONE, digest)
                .await
            {
                Ok(()) => tracing::info!(digest, "unsignalled-transfer re-probe: complete"),
                Err(error) => {
                    tracing::warn!(%error, "stamping the unsignalled-transfer re-probe complete");
                }
            }
            let _ = lease.release().await;
            return;
        }
        let roots: Vec<PathBuf> = match self.store.list_libraries().await {
            Ok(libraries) => libraries
                .into_iter()
                .flat_map(|library| library.paths)
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "listing library roots for the unsignalled-transfer re-probe");
                let _ = lease.release().await;
                return;
            }
        };

        let mut walked = cursor;
        let mut tally = FrameBackfillTally::default();
        let mut before_first_refusal = None;
        let mut reads = 0usize;
        for candidate in page {
            if lost.is_cancelled() || reads >= UNSIGNALLED_TRANSFER_READS_PER_TICK {
                break;
            }
            if !plurx_core::scan::probe::stored_document_leaves_transfer_to_bitstream(
                &candidate.probe_json,
            ) {
                tally.ineligible += 1;
                walked = candidate.id;
                continue;
            }
            let path = PathBuf::from(&candidate.path);
            match scan::file_stat(&path).await {
                Ok(identity) if identity == (candidate.size, candidate.mtime) => {}
                Ok(_) => {
                    tally.changed += 1;
                    walked = candidate.id;
                    continue;
                }
                Err(error) => {
                    let root = roots
                        .iter()
                        .filter(|root| path.starts_with(root))
                        .max_by_key(|root| root.as_os_str().len());
                    let root_available = match root {
                        Some(root) => scan::library_root_available(root).await,
                        None => true,
                    };
                    if root_available {
                        tally.gone += 1;
                        walked = candidate.id;
                        continue;
                    }
                    tracing::info!(
                        file_id = candidate.id,
                        %error,
                        "unsignalled-transfer re-probe: library root unavailable here; retrying next tick"
                    );
                    break;
                }
            }
            reads += 1;
            match read_frame(path).await {
                Ok(frame) => {
                    match plurx_core::scan::probe::classify_frame_dynamic_range(
                        &candidate.probe_json,
                        &frame,
                    ) {
                        Some(observed) => match self
                            .store
                            .set_file_frame_dynamic_range(&candidate, &observed)
                            .await
                        {
                            Ok(true) => {
                                tally.observed += 1;
                                tracing::info!(
                                    file_id = candidate.id,
                                    hdr = %observed.hdr,
                                    "unsignalled-transfer re-probe: the first frame is HDR; recatalogued"
                                );
                            }
                            Ok(false) => tally.fenced += 1,
                            Err(error) => {
                                tracing::warn!(
                                    file_id = candidate.id,
                                    %error,
                                    "writing the first frame's HDR classification"
                                );
                                break;
                            }
                        },
                        None => tally.absent += 1,
                    }
                }
                Err(error) if error.is_file_verdict() => {
                    tally.refused += 1;
                    before_first_refusal.get_or_insert(walked);
                    tracing::warn!(
                        file_id = candidate.id,
                        %error,
                        "ffprobe refused the first frame; the row stays SDR"
                    );
                }
                Err(error) => {
                    tracing::warn!(
                        file_id = candidate.id,
                        %error,
                        "unsignalled-transfer re-probe: ffprobe could not read here; retrying next tick"
                    );
                    break;
                }
            }
            walked = candidate.id;
        }
        walked = settle_refused_page(
            "unsignalled-transfer re-probe",
            &tally,
            walked,
            before_first_refusal.unwrap_or(cursor),
            self_check,
        )
        .await;
        if walked > cursor {
            if let Err(error) = self
                .store
                .put_setting(&cursor_key, &format!("{digest}:{walked}"))
                .await
            {
                tracing::warn!(%error, "advancing the unsignalled-transfer re-probe cursor");
            }
        }
        let _ = lease.release().await;
        tracing::info!(
            recatalogued = tally.observed,
            still_sdr = tally.absent,
            refused = tally.refused,
            fenced = tally.fenced,
            changed = tally.changed,
            gone = tally.gone,
            ineligible = tally.ineligible,
            cursor = walked,
            "unsignalled-transfer re-probe: read first frames"
        );
    }

    async fn observe_hdr10plus_authored(self: Arc<Self>) {
        self.observe_hdr10plus_authored_with(|path| async move {
            plurx_core::scan::probe::first_frame_document(&path, HDR10PLUS_AUTHORED_PURPOSE).await
        })
        .await;
    }

    /// Record whether each Dolby Vision title with an HDR10 base carries
    /// HDR10+ of its own, from the scanner's bounded first-frame read.
    ///
    /// A Dolby Vision file is labelled by its Dolby Vision record, so the
    /// scan's HDR10+ relabel never reaches a hybrid: without this its HDR10
    /// copies reported no HDR10+, its re-encodes dropped it, and generation
    /// wrote plurx's own messages over it. Generation waits for this
    /// observation (`hdr10plus_generated::CANDIDATES`), so every title is
    /// checked before it could be scanned.
    ///
    /// One cluster lease (`catalogue:hdr10plus-authored`), at most
    /// [`HDR10PLUS_AUTHORED_READS_PER_TICK`] reads and
    /// [`HDR10PLUS_GENERATION_PAGES_PER_TICK`] pages a tick. The store's
    /// candidate query skips every title observed for its current identity,
    /// so no completion stamp is kept; a replaced file is a candidate again.
    /// A title this node cannot read (changed and not yet rescanned, an
    /// offline root, a read that fails or decodes no frame) records nothing
    /// and is paged past, held back on this node for
    /// [`HDR10PLUS_AUTHORED_BACK_OFF`] when the read itself gave no answer.
    /// Each tick resumes where the last one stopped
    /// ([`Hdr10PlusAuthoredWalk`]) and wraps at the end, so any number
    /// of unreadable titles only slows the titles behind them.
    async fn observe_hdr10plus_authored_with<F, Fut>(&self, read_frame: F)
    where
        F: Fn(PathBuf) -> Fut,
        Fut: std::future::Future<Output = Result<serde_json::Value, plurx_core::error::ProbeError>>,
    {
        const PAGE: i64 = 64;
        let lease = match self
            .acquire_job("catalogue:hdr10plus-authored".to_owned())
            .await
        {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "authored HDR10+ lease failed");
                return;
            }
        };
        let lost = lease.loss_token();
        let cursor = &self.hdr10plus_authored.cursor;
        let start = cursor.load(std::sync::atomic::Ordering::Relaxed);
        let mut after = start;
        let mut wrapped = start == 0;
        let mut reads = 0usize;
        let (mut authored, mut plain, mut skipped) = (0usize, 0usize, 0usize);
        // Pages past titles this tick cannot read, within a bounded tick.
        'pages: for _ in 0..HDR10PLUS_AUTHORED_PAGES_PER_TICK {
            let candidates = match self.store.hdr10plus_authored_candidates(after, PAGE).await {
                Ok(candidates) => candidates,
                Err(error) => {
                    tracing::warn!(%error, "listing titles for the authored HDR10+ check");
                    break;
                }
            };
            if candidates.is_empty() {
                after = 0;
                if wrapped {
                    break;
                }
                wrapped = true;
                continue;
            }
            for candidate in candidates {
                if lost.is_cancelled() || reads >= HDR10PLUS_AUTHORED_READS_PER_TICK {
                    break 'pages;
                }
                // Back past the start after wrapping: every title was offered.
                if wrapped && start > 0 && candidate.id > start {
                    after = start;
                    break 'pages;
                }
                after = candidate.id;
                if self
                    .hdr10plus_authored
                    .backing_off(authored_version(&candidate))
                {
                    skipped += 1;
                    continue;
                }
                let path = PathBuf::from(&candidate.path);
                match scan::file_stat(&path).await {
                    Ok(identity) if identity == (candidate.size, candidate.mtime) => {}
                    // Changed or unreachable: the next library scan settles it.
                    _ => {
                        skipped += 1;
                        continue;
                    }
                }
                reads += 1;
                let carries = match read_frame(path).await {
                    Ok(frame) => {
                        match plurx_core::scan::probe::first_frame_carries_hdr10plus(&frame) {
                            Some(carries) => carries,
                            // A clean exit with no decoded frame is no answer:
                            // recording "none" would let generation over it.
                            None => {
                                tracing::warn!(
                                file_id = candidate.id,
                                "authored HDR10+ check: no frame was decoded; holding the title back"
                            );
                                self.hdr10plus_authored
                                    .back_off(authored_version(&candidate));
                                skipped += 1;
                                continue;
                            }
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            file_id = candidate.id,
                            %error,
                            verdict = error.is_file_verdict(),
                            "authored HDR10+ check: the first frame could not be read; holding the title back"
                        );
                        self.hdr10plus_authored
                            .back_off(authored_version(&candidate));
                        skipped += 1;
                        continue;
                    }
                };
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |at| at.as_millis() as i64);
                match self
                    .store
                    .put_hdr10plus_authored(&candidate, carries, now)
                    .await
                {
                    Ok(true) if carries => {
                        authored += 1;
                        tracing::info!(
                            file_id = candidate.id,
                            "authored HDR10+ check: the HDR10 base carries ST 2094-40 of its own"
                        );
                    }
                    Ok(true) => plain += 1,
                    // Rescanned since it was listed: the next pass reads it.
                    Ok(false) => skipped += 1,
                    Err(error) => {
                        tracing::warn!(%error, file_id = candidate.id, "recording an authored HDR10+ check");
                        break 'pages;
                    }
                }
            }
        }
        cursor.store(after, std::sync::atomic::Ordering::Relaxed);
        let _ = lease.release().await;
        if authored + plain + skipped > 0 {
            tracing::info!(authored, plain, skipped, "authored HDR10+ check: tick");
        }
    }

    /// Ask the first frame of every title catalogued plain HDR10 (HEVC or
    /// AV1) whether it carries HDR10+ (E-3EDECE2CA6).
    ///
    /// HDR10+ is per-frame metadata that FFprobe's stream read never lists,
    /// so every HDR10+ title scanned before the scanner asked its frames is
    /// labelled "HDR10". A scan is incremental on size and mtime and never
    /// revisits those rows; this walk gives each the scanner's own bounded
    /// first-frame read, once per leaf probe pipeline digest. The child
    /// appears on the Activity page as "catalogue HDR10+ re-probe of titles
    /// catalogued plain HDR10", with a stop beside it.
    async fn backfill_hdr10plus_frames(self: Arc<Self>) {
        let Some(digest) = plurx_core::scan::probe::pipeline_digest().await else {
            return;
        };
        self.backfill_hdr10plus_frames_with(
            &digest,
            |path| async move {
                plurx_core::scan::probe::first_frame_document(&path, HDR10PLUS_FRAME_PURPOSE).await
            },
            plurx_core::scan::probe::self_check,
        )
        .await;
    }

    /// [`Self::backfill_hdr10plus_frames`] with the pipeline digest and the
    /// frame read supplied, so the walk is testable without media.
    ///
    /// The same rules as [`Self::backfill_unsignalled_transfer_with`]: one
    /// cluster lease (`catalogue:hdr10plus-frames`), at most
    /// [`HDR10PLUS_FRAME_READS_PER_TICK`] reads per tick, a cursor that moves
    /// past a row only on evidence about it, and a completion stamp holding
    /// the digest it completed for. A frame that carries ST 2094-40 relabels
    /// the row "HDR10+", fenced to the exact row snapshot and to the row
    /// still being plain HDR10; any other frame leaves the row as it is.
    async fn backfill_hdr10plus_frames_with<F, Fut, G, GFut>(
        &self,
        digest: &str,
        read_frame: F,
        self_check: G,
    ) where
        F: Fn(PathBuf) -> Fut,
        Fut: std::future::Future<Output = Result<serde_json::Value, plurx_core::error::ProbeError>>,
        G: FnOnce() -> GFut,
        GFut: std::future::Future<Output = bool>,
    {
        const PAGE: i64 = 256;
        match self
            .store
            .get_setting(keys::JOB_HDR10PLUS_FRAME_BACKFILL_DONE)
            .await
        {
            Ok(Some(done)) if done == digest => return,
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "reading the HDR10+ re-probe stamp");
                return;
            }
        }
        let lease = match self
            .acquire_job("catalogue:hdr10plus-frames".to_owned())
            .await
        {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "HDR10+ re-probe lease failed");
                return;
            }
        };
        let lost = lease.loss_token();
        let cursor_key = self.local_job_key(keys::JOB_HDR10PLUS_FRAME_BACKFILL_CURSOR);
        let cursor = self
            .store
            .get_setting(&cursor_key)
            .await
            .ok()
            .flatten()
            .and_then(|value| {
                let (for_digest, id) = value.trim().rsplit_once(':')?;
                (for_digest == digest).then(|| id.parse::<i64>().ok())?
            })
            .unwrap_or(0);
        let page = match self.store.files_with_plain_hdr10(cursor, PAGE).await {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(%error, "listing files for the HDR10+ re-probe");
                let _ = lease.release().await;
                return;
            }
        };
        if page.is_empty() {
            match self
                .store
                .put_setting(keys::JOB_HDR10PLUS_FRAME_BACKFILL_DONE, digest)
                .await
            {
                Ok(()) => tracing::info!(digest, "HDR10+ re-probe: complete"),
                Err(error) => tracing::warn!(%error, "stamping the HDR10+ re-probe complete"),
            }
            let _ = lease.release().await;
            return;
        }
        let roots: Vec<PathBuf> = match self.store.list_libraries().await {
            Ok(libraries) => libraries
                .into_iter()
                .flat_map(|library| library.paths)
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "listing library roots for the HDR10+ re-probe");
                let _ = lease.release().await;
                return;
            }
        };

        let mut walked = cursor;
        let mut tally = FrameBackfillTally::default();
        let mut before_first_refusal = None;
        let mut reads = 0usize;
        for candidate in page {
            if lost.is_cancelled() || reads >= HDR10PLUS_FRAME_READS_PER_TICK {
                break;
            }
            if !plurx_core::scan::probe::stored_document_may_carry_hdr10plus(&candidate.probe_json)
            {
                tally.ineligible += 1;
                walked = candidate.id;
                continue;
            }
            let path = PathBuf::from(&candidate.path);
            match scan::file_stat(&path).await {
                Ok(identity) if identity == (candidate.size, candidate.mtime) => {}
                Ok(_) => {
                    tally.changed += 1;
                    walked = candidate.id;
                    continue;
                }
                Err(error) => {
                    let root = roots
                        .iter()
                        .filter(|root| path.starts_with(root))
                        .max_by_key(|root| root.as_os_str().len());
                    let root_available = match root {
                        Some(root) => scan::library_root_available(root).await,
                        None => true,
                    };
                    if root_available {
                        tally.gone += 1;
                        walked = candidate.id;
                        continue;
                    }
                    tracing::info!(
                        file_id = candidate.id,
                        %error,
                        "HDR10+ re-probe: library root unavailable here; retrying next tick"
                    );
                    break;
                }
            }
            reads += 1;
            match read_frame(path).await {
                Ok(frame) => {
                    if plurx_core::scan::probe::frame_shows_hdr10plus(&candidate.probe_json, &frame)
                    {
                        match self.store.set_file_hdr10plus(&candidate).await {
                            Ok(true) => {
                                tally.observed += 1;
                                tracing::info!(
                                    file_id = candidate.id,
                                    "HDR10+ re-probe: the first frame carries ST 2094-40; relabelled"
                                );
                            }
                            Ok(false) => tally.fenced += 1,
                            Err(error) => {
                                tracing::warn!(
                                    file_id = candidate.id,
                                    %error,
                                    "writing the first frame's HDR10+ label"
                                );
                                break;
                            }
                        }
                    } else {
                        tally.absent += 1;
                    }
                }
                Err(error) if error.is_file_verdict() => {
                    tally.refused += 1;
                    before_first_refusal.get_or_insert(walked);
                    tracing::warn!(
                        file_id = candidate.id,
                        %error,
                        "ffprobe refused the first frame; the row stays plain HDR10"
                    );
                }
                Err(error) => {
                    tracing::warn!(
                        file_id = candidate.id,
                        %error,
                        "HDR10+ re-probe: ffprobe could not read here; retrying next tick"
                    );
                    break;
                }
            }
            walked = candidate.id;
        }
        walked = settle_refused_page(
            "HDR10+ re-probe",
            &tally,
            walked,
            before_first_refusal.unwrap_or(cursor),
            self_check,
        )
        .await;
        if walked > cursor {
            if let Err(error) = self
                .store
                .put_setting(&cursor_key, &format!("{digest}:{walked}"))
                .await
            {
                tracing::warn!(%error, "advancing the HDR10+ re-probe cursor");
            }
        }
        let _ = lease.release().await;
        tracing::info!(
            relabelled = tally.observed,
            still_hdr10 = tally.absent,
            refused = tally.refused,
            fenced = tally.fenced,
            changed = tally.changed,
            gone = tally.gone,
            ineligible = tally.ineligible,
            cursor = walked,
            "HDR10+ re-probe: read first frames"
        );
    }

    /// Give catalogued record-less HEVC titles the scanner's Dolby Vision
    /// packet sample (E-5738724726, following E-EFC7AF4022 / #2679).
    ///
    /// Leaf probe v3 promotes a stream with no Dolby Vision record when its
    /// first frame carries an RPU and a bounded packet sample verifies one
    /// profile. A scan is incremental on size and mtime, so titles catalogued
    /// before v3 stay plain HDR10 or HLG until their file changes. This walk
    /// gives each of them the same reads, once per leaf probe pipeline digest.
    /// The child appears on the Activity page as "catalogue Dolby Vision
    /// re-probe of record-less HEVC titles", with a stop beside it.
    async fn backfill_dv_packet_sample(self: Arc<Self>) {
        let Some(digest) = plurx_core::scan::probe::pipeline_digest().await else {
            return;
        };
        self.backfill_dv_packet_sample_with(
            &digest,
            |path, probe_json| async move {
                plurx_core::scan::probe::read_packet_sample(
                    &path,
                    &probe_json,
                    DV_PACKET_SAMPLE_PURPOSE,
                )
                .await
            },
            plurx_core::scan::probe::self_check,
        )
        .await;
    }

    /// [`Self::backfill_dv_packet_sample`] with the pipeline digest and the
    /// reads supplied, so the walk is testable without media.
    ///
    /// The same rules as [`Self::backfill_hdr10plus_frames_with`]: one
    /// cluster lease (`catalogue:dv-packet-sample`), at most
    /// [`DV_PACKET_SAMPLE_READS_PER_TICK`] reads per tick, a cursor that moves
    /// past a row only on evidence about it, and a completion stamp holding
    /// the digest it completed for. A verified sample that earns a promotion
    /// grafts it beside the document's other grafts and writes the Dolby
    /// Vision and first-frame columns a v3 scan would, fenced to the row's
    /// source identity and probe publication and to the row still carrying
    /// no Dolby Vision; any other outcome leaves the row as it is. The write
    /// is an ordinary probe publication (`scanned_at`), so the title pass
    /// sees the promoted row as it would after a rescan, at most this many
    /// rows a tick. A row's `scanned_at` also moves it to the front of the
    /// subtitle backfill's newest-first order, as a rescan would.
    ///
    /// A read this node could not finish holds the cursor, as in the sibling
    /// walks, so a file whose reads always time out here is retried each
    /// tick rather than skipped.
    async fn backfill_dv_packet_sample_with<F, Fut, G, GFut>(
        &self,
        digest: &str,
        read_graft: F,
        self_check: G,
    ) where
        F: Fn(PathBuf, String) -> Fut,
        Fut: std::future::Future<
            Output = Result<
                Option<plurx_core::scan::probe::PacketSampleRead>,
                plurx_core::error::ProbeError,
            >,
        >,
        G: FnOnce() -> GFut,
        GFut: std::future::Future<Output = bool>,
    {
        const PAGE: i64 = 256;
        match self
            .store
            .get_setting(keys::JOB_DV_PACKET_SAMPLE_BACKFILL_DONE)
            .await
        {
            Ok(Some(done)) if done == digest => return,
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "reading the Dolby Vision packet-sample stamp");
                return;
            }
        }
        let lease = match self
            .acquire_job("catalogue:dv-packet-sample".to_owned())
            .await
        {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "Dolby Vision packet-sample lease failed");
                return;
            }
        };
        let lost = lease.loss_token();
        let cursor_key = self.local_job_key(keys::JOB_DV_PACKET_SAMPLE_BACKFILL_CURSOR);
        let cursor = self
            .store
            .get_setting(&cursor_key)
            .await
            .ok()
            .flatten()
            .and_then(|value| {
                let (for_digest, id) = value.trim().rsplit_once(':')?;
                (for_digest == digest).then(|| id.parse::<i64>().ok())?
            })
            .unwrap_or(0);
        let page = match self
            .store
            .files_awaiting_dv_packet_sample(cursor, PAGE)
            .await
        {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(%error, "listing files for the Dolby Vision packet sample");
                let _ = lease.release().await;
                return;
            }
        };
        if page.is_empty() {
            match self
                .store
                .put_setting(keys::JOB_DV_PACKET_SAMPLE_BACKFILL_DONE, digest)
                .await
            {
                Ok(()) => tracing::info!(digest, "Dolby Vision packet sample: complete"),
                Err(error) => {
                    tracing::warn!(%error, "stamping the Dolby Vision packet sample complete");
                }
            }
            let _ = lease.release().await;
            return;
        }
        let roots: Vec<PathBuf> = match self.store.list_libraries().await {
            Ok(libraries) => libraries
                .into_iter()
                .flat_map(|library| library.paths)
                .collect(),
            Err(error) => {
                tracing::warn!(%error, "listing library roots for the Dolby Vision packet sample");
                let _ = lease.release().await;
                return;
            }
        };

        let mut walked = cursor;
        let mut tally = FrameBackfillTally::default();
        let mut before_first_refusal = None;
        let mut reads = 0usize;
        for candidate in page {
            if lost.is_cancelled() || reads >= DV_PACKET_SAMPLE_READS_PER_TICK {
                break;
            }
            if !plurx_core::scan::probe::stored_document_may_carry_in_band_dolby_vision(
                &candidate.probe_json,
            ) {
                tally.ineligible += 1;
                walked = candidate.id;
                continue;
            }
            let path = PathBuf::from(&candidate.path);
            match scan::file_stat(&path).await {
                Ok(identity) if identity == (candidate.size, candidate.mtime) => {}
                Ok(_) => {
                    tally.changed += 1;
                    walked = candidate.id;
                    continue;
                }
                Err(error) => {
                    let root = roots
                        .iter()
                        .filter(|root| path.starts_with(root))
                        .max_by_key(|root| root.as_os_str().len());
                    let root_available = match root {
                        Some(root) => scan::library_root_available(root).await,
                        None => true,
                    };
                    if root_available {
                        tally.gone += 1;
                        walked = candidate.id;
                        continue;
                    }
                    tracing::info!(
                        file_id = candidate.id,
                        %error,
                        "Dolby Vision packet sample: library root unavailable here; retrying next tick"
                    );
                    break;
                }
            }
            reads += 1;
            match read_graft(path, candidate.probe_json.clone()).await {
                Ok(read) => match read.and_then(|read| {
                    plurx_core::scan::probe::promote_from_packet_sample(
                        &candidate.probe_json,
                        &read,
                    )
                }) {
                    Some(promotion) => match self
                        .store
                        .set_file_packet_sample_dolby_vision(&candidate, &promotion, now())
                        .await
                    {
                        Ok(true) => {
                            tally.observed += 1;
                            tracing::info!(
                                file_id = candidate.id,
                                label = %promotion.hdr_format,
                                "Dolby Vision packet sample: verified in-band Dolby Vision; recatalogued"
                            );
                        }
                        Ok(false) => tally.fenced += 1,
                        Err(error) => {
                            tracing::warn!(
                                file_id = candidate.id,
                                %error,
                                "writing the packet sample's Dolby Vision classification"
                            );
                            break;
                        }
                    },
                    None => tally.absent += 1,
                },
                Err(error) if error.is_file_verdict() => {
                    tally.refused += 1;
                    before_first_refusal.get_or_insert(walked);
                    tracing::warn!(
                        file_id = candidate.id,
                        %error,
                        "ffprobe refused the Dolby Vision reads; the row keeps its stream verdict"
                    );
                }
                Err(error) => {
                    tracing::warn!(
                        file_id = candidate.id,
                        %error,
                        "Dolby Vision packet sample: ffprobe could not read here; retrying next tick"
                    );
                    break;
                }
            }
            walked = candidate.id;
        }
        walked = settle_refused_page(
            "Dolby Vision packet sample",
            &tally,
            walked,
            before_first_refusal.unwrap_or(cursor),
            self_check,
        )
        .await;
        if walked > cursor {
            if let Err(error) = self
                .store
                .put_setting(&cursor_key, &format!("{digest}:{walked}"))
                .await
            {
                tracing::warn!(%error, "advancing the Dolby Vision packet-sample cursor");
            }
        }
        let _ = lease.release().await;
        tracing::info!(
            recatalogued = tally.observed,
            unchanged = tally.absent,
            refused = tally.refused,
            fenced = tally.fenced,
            changed = tally.changed,
            gone = tally.gone,
            ineligible = tally.ineligible,
            cursor = walked,
            "Dolby Vision packet sample: read record-less HEVC titles"
        );
    }

    /// One bounded page of the subtitle-source store's sweep.
    ///
    /// Its own rule and cursor: `sweep_local_orphans` considers only index
    /// blobs, and the subtitle cache's LRU never sees this directory. A catalog
    /// read that fails stops the page and keeps the cursor, exactly as the
    /// index sweep does, so the same directories are asked about next tick.
    /// Remove the extracted subtitle sidecars of files that are gone — a
    /// deleted library's included. Bounded per tick like the other sweeps.
    async fn sweep_orphaned_subtitle_sidecars(&self, transcode: &TranscodeManager) {
        const SIDECAR_SWEEP_PAGE: usize = 512;
        let cursor = *self.subtitle_sidecar_sweep_cursor.lock().await;
        match crate::subtitles::sweep_orphaned_sidecars(
            self.store.as_ref(),
            transcode.subtitle_cache_dir(),
            cursor,
            SIDECAR_SWEEP_PAGE,
        )
        .await
        {
            Ok(outcome) => {
                if outcome.removed > 0 {
                    tracing::info!(
                        removed = outcome.removed,
                        "removed the subtitle sidecars of deleted files"
                    );
                }
                *self.subtitle_sidecar_sweep_cursor.lock().await = outcome.next;
            }
            Err(error) => tracing::warn!(%error, "sweeping orphaned subtitle sidecars"),
        }
    }

    async fn sweep_subtitle_sources(&self, transcode: &TranscodeManager) {
        let root = crate::subtitle_source::store_root(transcode.runtime_cache_dir());
        let cursor = self.subtitle_source_sweep_cursor.lock().await.clone();
        match crate::subtitle_source::sweep(
            self.store.as_ref(),
            self.coordinator.node_id(),
            &root,
            cursor.as_deref(),
            crate::subtitle_source::SWEEP_PAGE,
            crate::subtitle_source::MAX_STORE_BYTES,
        )
        .await
        {
            Ok(outcome) => {
                if outcome.removed + outcome.evicted + outcome.deferred + outcome.unnamed > 0 {
                    tracing::info!(
                        removed = outcome.removed,
                        evicted = outcome.evicted,
                        deferred = outcome.deferred,
                        unnamed = outcome.unnamed,
                        "reconciled stored subtitle sources"
                    );
                }
                if let Some(footprint) = outcome.footprint {
                    crate::subtitle_source::record_footprint(footprint);
                }
                *self.subtitle_source_sweep_cursor.lock().await = Some(outcome.next);
            }
            Err(error) => {
                tracing::warn!(%error, "reconciling stored subtitle sources");
            }
        }
        // Stages a crashed or killed pass left behind. A live pass's stage is
        // minutes old at most; an hour is a leftover.
        let stale = crate::subtitle_ride_along::sweep_stale_stages(
            &root,
            crate::subtitle_ride_along::STALE_STAGE_AGE,
        )
        .await;
        if stale > 0 {
            tracing::info!(stale, "removed abandoned PGS ride-along stages");
        }
    }

    /// Judge and publish a pass's PGS tracks — both paths, cluster and not.
    ///
    /// Called after the build future has returned, so a preemption can no
    /// longer race the verdict, and only after the pass's freshness checks:
    /// `source_still_matches` is the caller's reading of the held source
    /// (the cluster worker's `source_still_matches`, the non-cluster fence's
    /// `unchanged()`), and the catalog check here is the cluster worker's
    /// `still_current`. A pass that raced a rescan must not recreate a
    /// directory the store's sweep just removed. A failed publish is logged
    /// and leaves the store as it was, so the next pass rides again.
    pub(crate) async fn settle_ride_along(
        &self,
        file: &MediaFile,
        pending: crate::subtitle_ride_along::PendingRideAlong,
        source_still_matches: bool,
    ) -> Option<crate::subtitle_source::Manifest> {
        use crate::subtitle_ride_along::{record_discard, Discard};

        let file_id = pending.file_id();
        if !source_still_matches {
            tracing::info!(
                file_id,
                "the source moved during the pass; its PGS ride-along is discarded"
            );
            record_discard(Discard::SourceMoved);
            return None;
        }
        let still_current = self
            .store
            .get_file(file.id)
            .await
            .ok()
            .flatten()
            .is_some_and(|current| current.size == file.size && current.mtime == file.mtime);
        if !still_current {
            tracing::info!(
                file_id,
                "the catalog moved during the pass; its PGS ride-along is discarded"
            );
            record_discard(Discard::CatalogMoved);
            return None;
        }
        // The gate read the switch when the pass began. Turned off since, the
        // consumers already ignore the store; publishing now would add tracks
        // under a switch that says off, so the switch stops the pass it was
        // turned off during, not only the next one.
        if !crate::subtitle_source::enabled(self.store.as_ref()).await {
            tracing::info!(
                file_id,
                "stored subtitle tracks were turned off during the pass; its PGS ride-along is discarded"
            );
            record_discard(Discard::SwitchOff);
            return None;
        }
        // The publication row must carry a portable sampled digest. The
        // object version used by the fragment-index source memo includes this
        // host's device and inode, so it cannot identify bytes on a peer.
        let memo = match crate::fragment_index_cluster::inspect_source(file).await {
            Ok(version) => self
                .store
                .fragment_index_source(self.coordinator.node_id(), file.id, &version)
                .await
                .ok()
                .flatten(),
            Err(_) => None,
        };
        let attested = match crate::fragment_index_cluster::attest_source(
            self.coordinator.node_id(),
            file,
            memo.as_ref(),
            &|_| {},
        )
        .await
        {
            Ok(attested) => attested,
            Err(reason) => {
                tracing::warn!(file_id, %reason, "attesting subtitle ride-along source");
                record_discard(Discard::SourceMoved);
                return None;
            }
        };
        if !crate::fragment_index_cluster::source_still_matches(
            &attested.handle,
            &attested.observation,
        )
        .unwrap_or(false)
            || crate::fragment_index_cluster::inspect_source(file)
                .await
                .ok()
                .as_deref()
                != Some(attested.observation.object_version.as_str())
        {
            record_discard(Discard::SourceMoved);
            return None;
        }
        // Persist the already verified observation, allowing read-only status
        // to bind publication receipts to this object without rehashing media.
        if let Err(error) = self
            .store
            .record_fragment_index_source(&attested.observation)
            .await
        {
            tracing::warn!(file_id, %error, "recording subtitle source observation");
            return None;
        }
        let harvest = pending.judge().await;
        let verdicts: Vec<_> = harvest
            .outcomes()
            .iter()
            .map(|outcome| (outcome.ordinal, outcome.verdict))
            .collect();
        if !crate::fragment_index_cluster::source_still_matches(
            &attested.handle,
            &attested.observation,
        )
        .unwrap_or(false)
            || crate::fragment_index_cluster::inspect_source(file)
                .await
                .ok()
                .as_deref()
                != Some(attested.observation.object_version.as_str())
        {
            record_discard(Discard::SourceMoved);
            return None;
        }
        match harvest
            .publish_with_cluster(
                self.store.as_ref(),
                self.coordinator.node_id(),
                &attested.observation.source_sha256,
                None,
            )
            .await
        {
            Ok(manifest) => {
                tracing::info!(file_id, ?verdicts, "published the pass's PGS tracks");
                Some(manifest)
            }
            Err(error) => {
                tracing::warn!(file_id, %error, "publishing the pass's PGS tracks");
                None
            }
        }
    }

    /// Offer an index pass's Dolby Vision title aggregate to the title's
    /// demand — both paths, cluster and not, after the caller's freshness
    /// checks. A refusal or failure leaves the demand to the title job.
    pub(crate) async fn settle_dv_title(
        &self,
        file: &MediaFile,
        pending: crate::fragindex::PendingDvTitle,
    ) {
        let output = plurx_core::store::dv_title_jobs::AnalysisTitleOutput {
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            scanner_digest: pending.scanner_digest,
            scanner_generation: crate::dv_tools::TITLE_SCANNER_GENERATION,
            stats: pending.stats,
        };
        match self.store.publish_dv_title_from_analysis(output).await {
            Ok(outcome) => tracing::info!(
                file_id = file.id,
                ?outcome,
                "the index pass offered its Dolby Vision title aggregate"
            ),
            Err(error) => tracing::warn!(
                file_id = file.id,
                %error,
                "publishing the index pass's Dolby Vision title aggregate"
            ),
        }
    }

    /// The copy source a pass over `attested` observes for `video`: the
    /// catalogue namespace and the source as playback observes it on this
    /// node, under its own generation.
    async fn pass_copy_source(
        &self,
        file: &MediaFile,
        video: plurx_core::transcode::CopyVideoOptions,
        attested: &crate::fragment_index_cluster::AttestedSource,
        node_id: &str,
    ) -> Option<(
        String,
        plurx_core::store::analysis_coordination::AnalysisCoordinationSource,
    )> {
        let observation = &attested.observation;
        if observation.file_id != file.id
            || observation.node_id != node_id
            || observation.source_size != file.size
            || observation.source_mtime != file.mtime
        {
            return None;
        }
        let namespace = self.store.instance_id().await.ok()?;
        let source = crate::copy_analysis::source_for_copy(
            &namespace,
            file,
            &crate::fragindex::identity_for(file, video).argv_fingerprint,
            crate::fragment_index_cluster::local_object_version(
                &attested.observation.object_version,
            ),
            node_id,
        )
        .ok()?;
        Some((namespace, source))
    }

    /// Whether this job's pass also observes its lead identity's copy index.
    /// It does when this node runs the Analysis worker the rows are handed
    /// to, the pass can name its read (this claim and the source custody it
    /// holds, for this file and object), and one read of the source's head
    /// finds no healthy, current index the ride would only repeat.
    async fn pass_may_ride(
        &self,
        file: &MediaFile,
        video: plurx_core::transcode::CopyVideoOptions,
        attested: &crate::fragment_index_cluster::AttestedSource,
        fence: &crate::background_jobs::JobFence,
        node_id: &str,
    ) -> bool {
        use crate::copy_analysis::{record_ride_declined, RideDeclined};
        if !cfg!(unix) {
            return false;
        }
        if !self
            .job_authority
            .may_execute_job(plurx_core::store::background_jobs::JobKind::FragmentIndexPublish)
            .await
        {
            record_ride_declined(file.id, RideDeclined::JobAuthority);
            return false;
        }
        let Some((namespace, source)) = self.pass_copy_source(file, video, attested, node_id).await
        else {
            record_ride_declined(file.id, RideDeclined::SourceMismatch);
            return false;
        };
        if crate::copy_analysis::IndexPassCustody::held_by(
            fence,
            source.file_id,
            &source.object_version,
        )
        .await
        .is_none()
        {
            record_ride_declined(file.id, RideDeclined::Custody);
            return false;
        }
        let Ok(key) = plurx_core::store::copy_index_v3_source_key(&namespace, &source) else {
            record_ride_declined(file.id, RideDeclined::SourceMismatch);
            return false;
        };
        match self.store.copy_index_v3_variant(&key, node_id).await {
            Ok(Some(variant)) if variant.readable().is_some() => {
                record_ride_declined(file.id, RideDeclined::HeadCurrent);
                false
            }
            Ok(_) => true,
            Err(error) => {
                tracing::debug!(file_id = file.id, %error, "reading the copy index head before a pass; no ride");
                record_ride_declined(file.id, RideDeclined::HeadUnreadable);
                false
            }
        }
    }

    /// Hand the Analysis worker the whole-title copy rows an index pass
    /// observed of its lead identity, after the caller's freshness checks and
    /// while the pass's claim is still held. The claim and the custody it
    /// holds, bound to this file and object, are the rows' authority; the
    /// worker takes the coordination claim itself, seals and publishes. The
    /// pass waits for room in the worker's inbox, until its claim is lost.
    /// Anything missing drops the rows: a demand or a later pass builds the
    /// same index.
    async fn settle_copy_ride(
        &self,
        file: &MediaFile,
        attested: &crate::fragment_index_cluster::AttestedSource,
        fence: &crate::background_jobs::JobFence,
        node_id: &str,
        pending: crate::copy_analysis::PendingCopyRide,
    ) {
        let dropped = |reason: &str| {
            tracing::info!(
                file_id = file.id,
                reason,
                "the index pass's copy index observation was not handed over"
            );
        };
        let Some((namespace, source)) = self
            .pass_copy_source(file, pending.video, attested, node_id)
            .await
        else {
            return dropped("the copy source could not be derived");
        };
        let Some(custody) = crate::copy_analysis::IndexPassCustody::held_by(
            fence,
            source.file_id,
            &source.object_version,
        )
        .await
        else {
            return dropped("the pass no longer holds its claim");
        };
        // Rows cut by an engine that changed under this process would be
        // published under the retired engine's digest.
        if !crate::ffmpeg::fragment_index_engine_is_current().await {
            return dropped("the fragment-index engine changed; restart is required");
        }
        let observation = crate::copy_analysis::PassCopyObservation {
            file: Arc::new(file.clone()),
            catalog_namespace: namespace,
            source,
            custody,
            recipe: crate::copy_analysis::CopyRecipe::playback_default(file, pending.video),
            rows: pending.rows,
        };
        if !self
            .copy_analysis
            .deliver_pass(observation, &fence.loss_token())
            .await
        {
            dropped("the pass lost its claim before the Analysis worker took the rows");
        }
    }

    async fn build_fragment_indexes(self: Arc<Self>, transcode: Arc<TranscodeManager>) {
        if self.indexing.swap(true, Ordering::Relaxed) {
            return;
        }
        let _running = IndexingGuard(Arc::clone(&self));
        // Before building anything, give back what belongs to files that are
        // gone. Node-local rows and a replicated `files` table share no
        // transaction, so a hook inside `delete_files` could only ever clean
        // the node that ran the delete -- and never a node that was down at
        // the time. Each node asking, on its own tick, converges everywhere.
        self.sweep_orphaned_vod_rows().await;
        // Node-local like the rows above, and on both the cluster and the
        // non-cluster path: every node reconciles its own store on its own
        // tick, whether or not it holds a discovery slot.
        self.sweep_subtitle_sources(&transcode).await;
        self.sweep_orphaned_subtitle_sidecars(&transcode).await;

        // Every node sweeps its own rows above; discovery is cluster work.
        // Building happens in the durable analysis queue, which every node
        // works and which Activity pauses, drains or runs as one group. A
        // paused group looks for nothing: rows queued under the pause could
        // not be claimed, and would only age toward expiry. The discovery
        // stamp is left alone, so Run makes the next tick look at once.
        if self.may_run_cluster_jobs().await && !self.analysis_paused().await {
            self.discover_subtitle_sources(Arc::clone(&transcode)).await;
            self.discover_cluster_fragment_indexes(transcode).await;
        }
    }

    /// Fill cold subtitle sources only while this node is idle. The cluster
    /// lease fences competing discovery passes; the request store still owns
    /// exact per-stamp de-duplication with a viewer's foreground enqueue.
    pub(crate) async fn discover_subtitle_sources(
        self: &Arc<Self>,
        transcode: Arc<TranscodeManager>,
    ) {
        const BACKFILL_PER_TICK: i64 = 8;
        // Backfill is maintenance: it uses capacity left over (JOB-QUEUE
        // §5.1). Workers drain a few dozen of these a day, at the speed the
        // shared source storage allows, so queueing the whole uncovered
        // library only fills the shared analysis ceiling that fragment-index
        // discovery and viewers also need. Keep a short runway and top it up.
        const BACKFILL_QUEUE_DEPTH: i64 = 32;
        if !self.subtitle_source_queue_enabled().await
            || !setting_enabled(
                self.store
                    .get_setting(keys::SUBTITLE_BACKFILL)
                    .await
                    .unwrap_or(None),
            )
            || !transcode.pretranscode_worker_idle()
            || !self.may_run_cluster_jobs().await
        {
            return;
        }
        let lease = match self
            .acquire_job("media:subtitle-source:backfill".to_owned())
            .await
        {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "acquiring subtitle-source backfill lease");
                return;
            }
        };
        let lost = lease.loss_token();
        let now = clock_ms();
        // This pass stamps its rows with this node's engine. Once that engine
        // is no longer current the live inventory leaves it out, so its own
        // rows would look stranded and escape the cap: count every row then.
        let live = if crate::ffmpeg::fragment_index_engine_is_current().await {
            crate::background_jobs::analysis_reconcile::live_engines_snapshot()
        } else {
            None
        };
        let room = match self.store.subtitle_backfill_queued(live.as_deref()).await {
            Ok(queued) => BACKFILL_QUEUE_DEPTH.saturating_sub(queued),
            Err(error) => {
                tracing::warn!(%error, "counting queued subtitle-source backfill");
                0
            }
        };
        let candidates = if room > 0 {
            self.store
                .subtitle_backfill_candidates(i64::MAX, i64::MAX, now, room.min(BACKFILL_PER_TICK))
                .await
        } else {
            Ok(Vec::new())
        };
        let pipeline_version = crate::subtitle_source::subtitle_source_pipeline_version().await;
        let mut enqueued = 0_i64;
        let mut considered = 0_i64;
        match candidates {
            Ok(candidates) => {
                for candidate in candidates {
                    if lost.is_cancelled() || !transcode.pretranscode_worker_idle() {
                        break;
                    }
                    considered += 1;
                    let file = match self.store.get_file(candidate.file_id).await {
                        Ok(Some(file))
                            if file.size == candidate.source_size
                                && file.mtime == candidate.source_mtime =>
                        {
                            file
                        }
                        _ => continue,
                    };
                    if crate::subtitle_source::is_mpegts_container(&file) {
                        continue;
                    }
                    let stamp = SubtitleSourceStamp {
                        file_id: file.id,
                        source_size: file.size,
                        source_mtime: file.mtime,
                        pipeline_version: pipeline_version.clone(),
                    };
                    match self
                        .store
                        .enqueue_or_promote_subtitle_source_with(
                            &stamp,
                            "normal",
                            clock_ms(),
                            crate::background_jobs::analysis_reconcile::live_engines_snapshot()
                                .as_deref(),
                        )
                        .await
                    {
                        Ok(Some(request)) if request.state == "queued" => {
                            enqueued += 1;
                            self.subtitle_backfill_enqueued_process
                                .fetch_add(1, Ordering::Relaxed);
                            crate::telemetry::record_subtitle_source(
                                crate::telemetry::SubtitleSourceMetric::RequestBackground,
                            );
                        }
                        Ok(_) => {}
                        Err(error) => tracing::warn!(
                            file_id = file.id,
                            %error,
                            "enqueuing subtitle-source backfill"
                        ),
                    }
                }
            }
            Err(error) => tracing::warn!(%error, "discovering subtitle-source backfill"),
        }
        if let Err(error) = lease.release().await {
            tracing::warn!(%error, "releasing subtitle-source backfill lease");
        }
        if considered > 0 {
            tracing::info!(
                considered,
                enqueued,
                "subtitle-source backfill pass finished"
            );
        }
    }

    async fn discover_cluster_fragment_indexes(self: &Arc<Self>, transcode: Arc<TranscodeManager>) {
        let mut permit = None;
        for slot in 0..2 {
            match self
                .acquire_job(format!("media:fragment-index:{slot}"))
                .await
            {
                Ok(Some(lease)) => {
                    permit = Some(lease);
                    break;
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(slot, %error, "acquiring fragment-index discovery slot");
                }
            }
        }
        let Some(permit) = permit else { return };
        let permit_lost = permit.loss_token();
        self.discover_cluster_fragment_indexes_with_permit(transcode, &permit_lost)
            .await;
        if let Err(error) = permit.release().await {
            tracing::warn!(%error, "releasing fragment-index discovery slot");
        }
    }

    /// Catalog retention consumes its own success interval, including no-op
    /// passes. The shared lease/stamp coordinates both discovery permits and
    /// all voters; a busy discovery must not invent cursor progress.
    async fn prune_fragment_index_catalog(
        &self,
        cache_root: &std::path::Path,
        permit_lost: &tokio_util::sync::CancellationToken,
    ) {
        const CLEANUP_MINS: i64 = 15;
        const RETAIN_MS: i64 = 30 * 24 * 60 * 60 * 1_000;
        let key = keys::JOB_LAST_FRAGMENT_INDEX_CLEANUP;
        if permit_lost.is_cancelled()
            || !crate::schedule::due(now(), self.job_stamp(key).await, CLEANUP_MINS)
        {
            return;
        }
        let lease = match self
            .acquire_job("media:fragment-index:cleanup".to_owned())
            .await
        {
            Ok(Some(lease)) => lease,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "acquiring fragment-index cleanup lease");
                return;
            }
        };
        // Another permit may have completed while this one waited for a lease.
        if !permit_lost.is_cancelled()
            && !lease.loss_token().is_cancelled()
            && crate::schedule::due(now(), self.job_stamp(key).await, CLEANUP_MINS)
        {
            match self
                .store
                .prune_cluster_fragment_indexes(clock_ms().saturating_sub(RETAIN_MS), 128)
                .await
            {
                Ok(cache_keys) => {
                    // Stamp success before local I/O. Zero removed rows still
                    // used the maintenance interval; discovery stays due.
                    if !lease.loss_token().is_cancelled() {
                        self.stamp(key, &lease.publisher(self.store.as_ref())).await;
                    }
                    for cache_key in cache_keys {
                        crate::fragment_index_cluster::remove_local_blob(cache_root, &cache_key)
                            .await;
                    }
                }
                Err(error) => tracing::warn!(%error, "pruning fragment-index catalog generations"),
            }
        }
        if let Err(error) = lease.release().await {
            tracing::warn!(%error, "releasing fragment-index cleanup lease");
        }
    }

    async fn discover_cluster_fragment_indexes_with_permit(
        self: &Arc<Self>,
        transcode: Arc<TranscodeManager>,
        permit_lost: &tokio_util::sync::CancellationToken,
    ) {
        let node_id = self.coordinator.node_id().to_owned();
        if !crate::ffmpeg::fragment_index_engine_is_current().await {
            tracing::warn!(
                "cluster fragment indexing requires a daemon restart after engine change"
            );
            return;
        }
        let cache_root = crate::fragment_index_cluster::cache_root(transcode.runtime_cache_dir());
        self.prune_fragment_index_catalog(&cache_root, permit_lost)
            .await;
        let sweep_cursor = self.fragment_index_sweep_cursor.lock().await.clone();
        match crate::fragment_index_cluster::sweep_local_orphans(
            self.store.as_ref(),
            &cache_root,
            sweep_cursor.as_deref(),
            256,
        )
        .await
        {
            Ok((removed, next)) => {
                *self.fragment_index_sweep_cursor.lock().await = Some(next);
                if removed > 0 {
                    tracing::info!(removed, "removed orphaned fragment-index cache files");
                }
            }
            Err(error) => {
                tracing::warn!(%error, "reconciling local fragment-index blobs");
            }
        }
        // Replicated, so the files any node's scan published come first on
        // whichever node holds this slot, and survive a restart. Read before
        // the libraries are listed: a file published in between is then in
        // the listing too, never settled below as unlisted unexamined.
        let fresh = match self
            .store
            .fragment_index_fresh(INDEX_MAX_EXAMINED_PER_PASS as i64)
            .await
        {
            Ok(fresh) => fresh,
            Err(error) => {
                tracing::warn!(%error, "reading fresh files for cluster fragment indexing");
                Vec::new()
            }
        };
        let libraries = match self.store.list_libraries().await {
            Ok(libraries) => libraries,
            Err(error) => {
                tracing::warn!(%error, "cluster fragment indexing could not list libraries");
                return;
            }
        };
        let mut paths = Vec::new();
        let mut listed_every_library = true;
        for library in libraries {
            match self.store.library_file_paths(library.id).await {
                Ok(library_paths) => paths.extend(library_paths),
                Err(error) => {
                    listed_every_library = false;
                    tracing::warn!(
                        library = library.id,
                        %error,
                        "listing files for cluster fragment indexing"
                    );
                }
            }
        }
        let cursor_key = self.local_job_key(keys::JOB_VOD_INDEX_CURSOR);
        let cursor = self.job_stamp(&cursor_key).await;
        let (paths, unlisted) =
            fresh_first(ordered_cluster_index_paths(paths, cursor, &node_id), &fresh);
        // A fresh row no library lists has nothing to index; with every
        // listing in hand it would otherwise hold the head of the list.
        if listed_every_library {
            for stale in unlisted {
                self.settle_fresh_index_file(stale).await;
            }
        }
        let deadline = std::time::Instant::now() + INDEX_WINDOW;
        let mut attempted = 0_usize;
        let mut enqueued = 0_usize;
        let mut last_examined = None;
        let mut looked = false;

        for (examined, (file_id, _, fresh)) in paths.into_iter().enumerate() {
            if permit_lost.is_cancelled()
                || attempted >= INDEX_MAX_PER_PASS
                || examined >= INDEX_MAX_EXAMINED_PER_PASS
                || std::time::Instant::now() >= deadline
            {
                break;
            }
            if !transcode.pretranscode_worker_idle() {
                break;
            }
            looked = true;
            let outcome = self.discover_file_index_work(file_id, &transcode).await;
            if matches!(outcome, FileIndexDiscovery::QueueFull) {
                // Nothing more can be queued this pass. The file stays where
                // it is: fresh, or the cursor's next.
                break;
            }
            if fresh.is_none() {
                last_examined = Some(file_id);
            }
            match outcome {
                FileIndexDiscovery::NotCopyable => {}
                FileIndexDiscovery::Indexed => attempted += 1,
                FileIndexDiscovery::Requested { new } => {
                    attempted += 1;
                    enqueued += new;
                }
                // A fresh file is settled anyway: it falls back to its place
                // in the backlog, which looks again, rather than holding the
                // head of the fresh list for every pass it keeps failing.
                FileIndexDiscovery::Retry => attempted += 1,
                FileIndexDiscovery::QueueFull => continue,
            }
            if let Some(fresh) = fresh {
                self.settle_fresh_index_file(fresh).await;
            }
        }

        if let Some(file_id) = last_examined {
            if let Err(error) = self
                .store
                .put_setting(&cursor_key, &file_id.to_string())
                .await
            {
                tracing::warn!(%error, key = cursor_key, "recording cluster index cursor failed");
            }
        }
        // Any file looked at uses the interval, fresh or backlog: a pass of
        // fresh files alone moves no cursor but must not stay due every tick.
        if looked {
            self.stamp_local(keys::JOB_LAST_VOD_INDEX).await;
        }

        if attempted > 0 {
            tracing::info!(
                attempted,
                enqueued,
                "cluster fragment-index discovery pass finished"
            );
        }
    }

    /// Queue what one file still lacks: its HEVC census, or each copy-video
    /// identity with no index. See [`FileIndexDiscovery`].
    async fn discover_file_index_work(
        &self,
        file_id: i64,
        transcode: &Arc<TranscodeManager>,
    ) -> FileIndexDiscovery {
        let file = match self.store.get_file(file_id).await {
            Ok(Some(file)) => file,
            Ok(None) => return FileIndexDiscovery::NotCopyable,
            Err(_) => return FileIndexDiscovery::Retry,
        };
        if !crate::copyseg::supports(file.video_codec.as_deref()) {
            return FileIndexDiscovery::NotCopyable;
        }
        if matches!(file.video_codec.as_deref(), Some("hevc" | "h265")) {
            let Ok(probe) = self.store.get_file_probe_json(file.id).await else {
                return FileIndexDiscovery::Retry;
            };
            if plurx_core::transcode::hevc_census::needs_conclusive_census(&file, probe.as_deref())
            {
                return match self
                    .request_file_analysis_for_identity(
                        file_id,
                        false,
                        "fragment_index",
                        "background",
                        &hevc_census_analysis_identity(),
                    )
                    .await
                {
                    Ok((_, joined)) => FileIndexDiscovery::Requested {
                        new: usize::from(!joined),
                    },
                    Err(error) if queue_refused(&error) => FileIndexDiscovery::QueueFull,
                    Err(error) => {
                        tracing::warn!(file_id, %error, "queueing background HEVC census");
                        FileIndexDiscovery::Retry
                    }
                };
            }
        }
        // One request per copy-video identity this file lacks, rather
        // than one request for whichever identity happened to be first.
        //
        // The old shape is why no converting Dolby Vision index exists
        // anywhere on the fleet: a request resolved the first identity
        // missing an index, and its row then became the dedup tombstone
        // that stopped discovery ever asking for the others. A P7 title
        // got its stripped identity and never its converting one, so
        // only a play attempt or an admin request could reach it.
        //
        // `attempted` still counts files, so the per-pass budget means
        // what it always meant: this widens what one file asks for, not
        // how many files a pass walks.
        let identities = match fragment_index_video_identity_options(
            self.store.as_ref(),
            &file,
            transcode.dv_strippable(),
            transcode.dv_convert_enabled().await,
        )
        .await
        {
            Ok(identities) => identities,
            Err(error) => {
                tracing::warn!(file_id, %error, "listing copy-video identities to index");
                return FileIndexDiscovery::Retry;
            }
        };
        let mut needed = false;
        let mut new = 0;
        let mut failed = false;
        for (video, fingerprint) in identities {
            if self
                .store
                .fragment_index(file_id, &crate::fragindex::identity_for(&file, video))
                .await
                .ok()
                .flatten()
                .is_some()
            {
                continue;
            }
            needed = true;
            match self
                .request_file_analysis_for_identity(
                    file_id,
                    false,
                    "fragment_index",
                    "background",
                    &fingerprint,
                )
                .await
            {
                Ok((_, false)) => new += 1,
                Ok((_, true)) => {}
                Err(error) if queue_refused(&error) => return FileIndexDiscovery::QueueFull,
                Err(error) => {
                    failed = true;
                    tracing::warn!(file_id, %error, "queueing background fragment analysis");
                }
            }
        }
        match (needed, failed) {
            (_, true) => FileIndexDiscovery::Retry,
            (true, false) => FileIndexDiscovery::Requested { new },
            (false, false) => FileIndexDiscovery::Indexed,
        }
    }

    /// Discovery has examined a fresh file: it no longer goes ahead of the
    /// backlog, unless a scan published it again since it was read.
    async fn settle_fresh_index_file(&self, fresh: FreshIndexFile) {
        if let Err(error) = self.store.settle_fragment_index_fresh(fresh).await {
            tracing::warn!(file_id = fresh.file_id, %error, "settling a fresh file for fragment indexing");
        }
    }

    pub async fn work_cluster_fragment_index_queue(
        self: Arc<Self>,
        transcode: Arc<TranscodeManager>,
    ) {
        let may_build = self
            .job_authority
            .may_execute_job(plurx_core::store::background_jobs::JobKind::FragmentIndexBuild)
            .await;
        // A source attestation can take minutes. It owns its own single-consumer
        // fence, leaving the artifact and delivery pass available to another
        // wake while the analysis reader is active. Store claims retain their
        // durable owner/fence and do not depend on this local pass guard.
        // Settling, pruning and artifact delivery are cluster-wide duties
        // and stay with the voters. Resolving is not: a learner allowed to
        // execute this job resolves the requests targeted at itself,
        // and, while idle, other nodes' fragment-index requests too.
        let analysis = if !self.cluster_analysis_working.swap(true, Ordering::AcqRel) {
            let analysis_state = Arc::clone(&self);
            let analysis_transcode = Arc::clone(&transcode);
            Some(tokio::spawn(async move {
                let _analysis_guard = ClusterAnalysisWorkingGuard(Arc::clone(&analysis_state));
                analysis_state.admit_playback_chapters().await;
                if may_build {
                    analysis_state
                        .resolve_analysis_requests(analysis_transcode)
                        .await;
                }
            }))
        } else {
            None
        };
        if !may_build || self.cluster_index_working.swap(true, Ordering::AcqRel) {
            if let Some(analysis) = analysis {
                let _ = analysis.await;
            }
            return;
        }
        let _guard = ClusterIndexWorkingGuard(Arc::clone(&self));
        let may_produce = self.may_run_cluster_jobs().await;
        let fragment_engine_current = crate::ffmpeg::fragment_index_engine_is_current().await;

        let now = clock_ms();
        if may_produce {
            if let Err(error) = self.store.settle_analysis_requests(now).await {
                tracing::warn!(%error, "settling analysis requests");
            }
        }
        if fragment_engine_current {
            const RECONCILE_ROWS_PER_PASS: usize = 400;
            self.reconcile_retired_analysis_requests(RECONCILE_ROWS_PER_PASS, !may_produce)
                .await;
        }
        self.refresh_analysis_completed(now).await;
        if !fragment_engine_current {
            drop(_guard);
            if let Some(analysis) = analysis {
                let _ = analysis.await;
            }
            return;
        }

        if may_produce {
            self.enqueue_artifact_deliveries().await;
        }
        // Boxed: the drain future holds a whole fragment-index job, and laid
        // out in this frame it overflowed a 2 MiB worker stack in debug builds.
        let built = Box::pin(self.drain_cluster_fragment_index_slot(transcode)).await;
        if built > 0 {
            tracing::info!(built, "cluster fragment-index queue pass finished");
        }
        drop(_guard);
        if let Some(analysis) = analysis {
            let _ = analysis.await;
        }
    }

    /// Refresh [`analysis_completed_prometheus`] from the Store, at most
    /// every 30 s.
    async fn refresh_analysis_completed(&self, now: i64) {
        const EVERY_MS: i64 = 30_000;
        let since = *ANALYSIS_COMPLETED_SINCE_MS.get_or_init(|| now);
        let last = ANALYSIS_COMPLETED_READ_MS.load(Ordering::Relaxed);
        if now.saturating_sub(last) < EVERY_MS
            || ANALYSIS_COMPLETED_READ_MS
                .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
        {
            return;
        }
        match self
            .store
            .analysis_completions_executed_by(self.coordinator.node_id(), since)
            .await
        {
            // Monotonic while the rows live; history pruning (30 days) can
            // only lower it, which a counter reader sees as a reset.
            Ok(count) => ANALYSIS_COMPLETED.store(count, Ordering::Relaxed),
            Err(error) => tracing::debug!(%error, "reading analysis completions"),
        }
    }

    pub fn execution_authority(&self) -> Arc<dyn ClusterJobAuthority> {
        Arc::clone(&self.job_authority)
    }

    pub async fn enqueue_artifact_deliveries(&self) {
        match self.store.artifact_repairs(true).await {
            Ok(repairs) => {
                for repair in repairs.into_iter().take(16) {
                    if let Err(error) = self.store.enqueue_artifact_repair(repair, clock_ms()).await
                    {
                        tracing::warn!(%error, "admitting finite artifact repair");
                    }
                }
            }
            Err(error) => tracing::warn!(%error, "reading artifact repair plans"),
        }
        match self.store.delivery_intents(clock_ms()).await {
            Ok(intents) => {
                for intent in intents {
                    if let Err(error) = self.store.enqueue_delivery(intent, clock_ms()).await {
                        tracing::warn!(%error, "admitting artifact delivery");
                    }
                }
            }
            Err(error) => tracing::warn!(%error, "reading artifact delivery obligations"),
        }
    }

    /// Claim and resolve analysis requests while this node has a free source
    /// reader.
    ///
    /// This pass is the node's one analysis reader, so it takes the next
    /// request as soon as the last one settles; the claim's own capacity
    /// clause is the free-capacity test (it returns nothing when the
    /// request's storage domain has no reader slot this request may take),
    /// and the pass ends when nothing is claimable. Before every claim it
    /// re-reads what may be claimed: a viewer queuing for this node's
    /// encoder (`live_is_waiting`) limits the claim to rows with a live
    /// playback waiter -- an encoder that is merely in use does not, since
    /// the read holds a source-domain reservation, not an encoder slot --
    /// and only an idle node (`pretranscode_worker_idle`) that may execute
    /// fragment-index work takes another node's fragment-index rows.
    async fn resolve_analysis_requests(self: &Arc<Self>, transcode: Arc<TranscodeManager>) {
        use plurx_core::store::AnalysisClaimMode;

        let node_id = self.coordinator.node_id().to_owned();
        loop {
            if !self
                .job_authority
                .may_execute_job(plurx_core::store::background_jobs::JobKind::FragmentIndexBuild)
                .await
            {
                break;
            }
            // Chapter work does not require compatibility with the
            // fragment-index engine.
            let engine = if crate::ffmpeg::fragment_index_engine_is_current().await {
                Some(crate::ffmpeg::fragment_index_engine_digest().await)
            } else {
                None
            };
            let mode = if engine.is_some() {
                AnalysisClaimMode::All
            } else {
                AnalysisClaimMode::SkipMarkersOnly
            };
            let retry_policy = self.analysis_retry_policy().await;
            // A learner takes only what names it; untargeted requests any node
            // may take stay with the voters.
            let targeted_only = !self.may_run_cluster_jobs().await;
            // Ruling 4: an idle node takes others' work, a serving node only
            // its own (the authority check above admits learners too).
            let cross_node = transcode.pretranscode_worker_idle();
            let now = clock_ms();
            let excluded = self.analysis_executor_exclusions(now);
            let viewers_only = transcode.admissions().live_is_waiting();
            let request = match self
                .store
                .claim_analysis_request_for_capacity_in_mode(
                    &node_id,
                    engine.as_deref(),
                    now,
                    now.saturating_add(retry_policy.lease_ms),
                    viewers_only,
                    targeted_only,
                    cross_node,
                    &excluded,
                    mode,
                )
                .await
            {
                Ok(Some(request)) => request,
                // The claim took no background work, so ask for none.
                Ok(None) if viewers_only => break,
                Ok(None) => {
                    let claimant = plurx_core::store::reader_turns::AnalysisClaimant {
                        node_id: node_id.clone(),
                        pipeline_version: engine.clone(),
                        targeted_only,
                        cross_node,
                        excluded_video_identities: excluded,
                        mode,
                        now_ms: now,
                    };
                    if let Err(error) = self.store.want_reader_for_analysis(claimant).await {
                        tracing::debug!(%error, "analysis reader want not recorded");
                    }
                    break;
                }
                Err(error) => {
                    tracing::warn!(%error, "claiming an analysis request");
                    break;
                }
            };
            self.work_claimed_analysis_request(
                &request,
                &node_id,
                engine.as_deref().unwrap_or_default(),
                &transcode,
                retry_policy,
            )
            .await;
        }
    }

    /// The identities this executor cannot emit, as the claim takes them:
    /// expired entries dropped, at most the Store's bound.
    fn analysis_executor_exclusions(&self, now: i64) -> Vec<String> {
        let Ok(mut refusals) = self.analysis_executor_refusals.lock() else {
            return Vec::new();
        };
        refusals.retain(|_, at| now.saturating_sub(*at) < ANALYSIS_EXECUTOR_REFUSAL_TTL_MS);
        refusals
            .keys()
            .take(plurx_core::store::MAX_ANALYSIS_CLAIM_EXCLUDED_IDENTITIES)
            .cloned()
            .collect()
    }

    /// Remember that this executor cannot emit `identity`. Bounded by the
    /// Store's limit: at the bound the oldest entry gives way.
    fn remember_analysis_executor_refusal(&self, identity: &str, now: i64) {
        if identity.is_empty() || identity.len() > 128 {
            return;
        }
        let Ok(mut refusals) = self.analysis_executor_refusals.lock() else {
            return;
        };
        if !refusals.contains_key(identity)
            && refusals.len() >= plurx_core::store::MAX_ANALYSIS_CLAIM_EXCLUDED_IDENTITIES
        {
            if let Some(oldest) = refusals
                .iter()
                .min_by_key(|(_, at)| **at)
                .map(|(key, _)| key.clone())
            {
                refusals.remove(&oldest);
            }
        }
        refusals.insert(identity.to_owned(), now);
    }

    /// Resolve one claimed request under its renewed lease and settle what
    /// the attempt decided: an uncharged or charged retry, a terminal
    /// failure, or nothing when the claim was lost.
    async fn work_claimed_analysis_request(
        self: &Arc<Self>,
        request: &AnalysisRequest,
        node_id: &str,
        engine_sha256: &str,
        transcode: &Arc<TranscodeManager>,
        retry_policy: AnalysisRetryPolicy,
    ) {
        /// Hard background I/O budget. HEVC copy proof hashes the full source;
        /// other consumers still sample. Large/slow files may exhaust this
        /// budget and remain unverified, with bounded charged retries.
        const ATTEST_TIMEOUT: Duration = Duration::from_secs(10 * 60);
        let have_dovi = transcode.dv_strippable();
        let node_id = node_id.to_owned();
        let _progress = self.start_analysis_progress(
            (&request.request_id, &request.target_node_id),
            request.file_id,
            &request.component,
            "probing",
            request.source_size.max(0) as u64,
            0,
        );

        let stop = tokio_util::sync::CancellationToken::new();
        let lost = tokio_util::sync::CancellationToken::new();
        let heartbeat = {
            let store = Arc::clone(&self.store);
            let request_id = request.request_id.clone();
            let node_id = node_id.clone();
            let metrics = Arc::clone(&self.analysis_metrics);
            let stop = stop.clone();
            let lost = lost.clone();
            let fence = request.fence;
            let beat = LeaseHeartbeat {
                queue: "analysis-request",
                row: request.request_id.clone(),
                fence: request.fence,
                attempts: request.attempts,
                known_expiry_ms: request.lease_expires_ms,
                lease_ms: retry_policy.lease_ms,
                renew_every: retry_policy.renew_every(),
                metrics,
                stop,
                lost,
            };
            tokio::spawn(async move {
                beat.run(move |now, expires_at| {
                    let store = Arc::clone(&store);
                    let request_id = request_id.clone();
                    let node_id = node_id.clone();
                    async move {
                        store
                            .renew_analysis_request(&request_id, &node_id, fence, now, expires_at)
                            .await
                    }
                })
                .await;
            })
        };

        let outcome = self
            .resolve_analysis_request(
                request,
                &node_id,
                engine_sha256,
                have_dovi,
                transcode.as_ref(),
                &stop,
                &lost,
                ATTEST_TIMEOUT,
            )
            .await;
        // Before the outcome write, for the same reason the job runner
        // retires first: a tick landing between the write and the cancel
        // renews a row the write has already settled.
        stop.cancel();
        let _ = heartbeat.await;
        if let Err(resolution_error) = outcome {
            let now = clock_ms();
            match resolution_error {
                AnalysisResolutionError::ClaimLost => {}
                AnalysisResolutionError::Retry {
                    code,
                    charge_attempt,
                } => {
                    let delay_ms =
                        retry_policy.backoff_ms(&request.request_id, request.attempts.max(1));
                    match self
                        .store
                        .retry_analysis_request(
                            request,
                            code,
                            now,
                            now.saturating_add(delay_ms),
                            charge_attempt,
                        )
                        .await
                    {
                        Ok(true) => {
                            // Best effort: the retry transition already
                            // committed; this row is diagnostic history.
                            crate::store_result::observe(
                                crate::store_result::Operation::RecordAnalysisRetryWaitPhase,
                                crate::store_result::Discard::BestEffort,
                                self.store
                                    .record_analysis_request_phase(
                                        request,
                                        "retry_wait",
                                        Some(code),
                                        now,
                                    )
                                    .await,
                            );
                        }
                        Ok(false) => {}
                        Err(error) => tracing::warn!(
                            request_id = request.request_id,
                            %error,
                            "queueing an analysis request retry"
                        ),
                    }
                }
                terminal @ (AnalysisResolutionError::Terminal(_)
                | AnalysisResolutionError::BuildEnded(_)) => {
                    let code = match &terminal {
                        AnalysisResolutionError::BuildEnded(code) => code.as_str(),
                        AnalysisResolutionError::Terminal(code) => code,
                        _ => unreachable!("the arm matches only terminal ends"),
                    };
                    match self
                        .store
                        .fail_analysis_request(
                            &request.request_id,
                            &node_id,
                            request.fence,
                            code,
                            now,
                        )
                        .await
                    {
                        Ok(true) => {
                            // Best effort: the failed terminal state is
                            // durable already; this row explains it.
                            crate::store_result::observe(
                                crate::store_result::Operation::RecordAnalysisFailedPhase,
                                crate::store_result::Discard::BestEffort,
                                self.store
                                    .record_analysis_request_phase(
                                        request,
                                        "failed",
                                        Some(code),
                                        now,
                                    )
                                    .await,
                            );
                        }
                        Ok(false) => {}
                        Err(error) => tracing::warn!(
                            request_id = request.request_id,
                            %error,
                            "failing an analysis request"
                        ),
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn resolve_subtitle_source_request(
        &self,
        request: &AnalysisRequest,
        node_id: &str,
        file: &MediaFile,
        runtime_cache: &Path,
        preempt_when_busy: Option<&TranscodeManager>,
        fence: &crate::background_jobs::JobFence,
        lost: &CancellationToken,
    ) -> Result<(), AnalysisResolutionError> {
        if !request.video_identity.is_empty()
            || !request.target_node_id.is_empty()
            || request.pipeline_version
                != crate::subtitle_source::subtitle_source_pipeline_version().await
        {
            return Err(AnalysisResolutionError::Terminal(
                "pipeline_version_unavailable",
            ));
        }
        if !self.subtitle_source_queue_enabled().await
            || !crate::subtitle_source::enabled(self.store.as_ref()).await
        {
            return Err(AnalysisResolutionError::Retry {
                code: "pipeline_version_unavailable",
                charge_attempt: false,
            });
        }
        if crate::subtitle_source::is_mpegts_container(file) {
            return Err(AnalysisResolutionError::Terminal("stored_probe_invalid"));
        }
        if lost.is_cancelled() {
            return Err(AnalysisResolutionError::ClaimLost);
        }
        self.update_analysis_progress(
            &request.request_id,
            &request.target_node_id,
            "hashing",
            0,
            0,
            0,
        );
        if !self
            .store
            .record_analysis_request_phase(request, "hashing", None, clock_ms())
            .await
            .unwrap_or(false)
        {
            return Err(AnalysisResolutionError::ClaimLost);
        }
        let memo = match crate::fragment_index_cluster::inspect_source(file).await {
            Ok(version) => self
                .store
                .fragment_index_source(node_id, file.id, &version)
                .await
                .ok()
                .flatten(),
            Err(_) => None,
        };
        let progress = |bytes| {
            self.update_analysis_progress(
                &request.request_id,
                &request.target_node_id,
                "hashing",
                bytes,
                0,
                0,
            );
        };
        let hash_cancel = lost.child_token();
        let hash_pacing = crate::background_jobs::SourcePacingClock::default();
        let hashing = hash_pacing.scope(plurx_core::process::bounded::cancellable(
            hash_cancel.clone(),
            crate::fragment_index_cluster::attest_source(node_id, file, memo.as_ref(), &progress),
        ));
        tokio::pin!(hashing);
        let attested = tokio::select! {
            () = lost.cancelled() => { hash_cancel.cancel(); let _=hashing.await; return Err(AnalysisResolutionError::ClaimLost); },
            result = &mut hashing => result.map_err(|_| AnalysisResolutionError::Retry {
                code:"source_attestation_failed", charge_attempt:true,
            })?,
            () = hash_pacing.deadline(Duration::from_secs(10*60)) => {
                hash_cancel.cancel(); let _=hashing.await;
                return Err(AnalysisResolutionError::Retry {code:"source_attestation_timeout",charge_attempt:true});
            },
        };
        if !crate::fragment_index_cluster::source_still_matches(
            &attested.handle,
            &attested.observation,
        )
        .unwrap_or(false)
            || crate::fragment_index_cluster::inspect_source(file)
                .await
                .ok()
                .as_deref()
                != Some(attested.observation.object_version.as_str())
        {
            return Err(AnalysisResolutionError::Terminal("source_superseded"));
        }
        let raw = crate::ffmpeg::held_source_index_probe_json(
            &attested.handle,
            Duration::from_secs(30),
            Some(lost),
        )
        .await;
        if lost.is_cancelled() {
            return Err(AnalysisResolutionError::ClaimLost);
        }
        let raw = raw.map_err(|error| match error {
            // Killed by someone else (an OOM, say): the probe has not said
            // anything about this source yet.
            crate::ffmpeg::HeldProbeError::Interrupted(_) => AnalysisResolutionError::Retry {
                code: "index_process_failed",
                charge_attempt: true,
            },
            _ => AnalysisResolutionError::Terminal("stored_probe_invalid"),
        })?;
        self.store
            .record_fragment_index_source(&attested.observation)
            .await
            .map_err(|_| AnalysisResolutionError::Retry {
                code: "source_catalog_write_failed",
                charge_attempt: true,
            })?;
        let tracks = crate::subtitle_ride_along::eligible_tracks_from_probe(&raw);
        let rows = self
            .store
            .list_subtitle_source_publications(file.id, file.size, file.mtime)
            .await
            .map_err(|_| AnalysisResolutionError::Retry {
                code: "source_catalog_read_failed",
                charge_attempt: true,
            })?;
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| row.source_attestation == attested.observation.source_sha256)
            .collect();
        let result_key = format!(
            "subtitle-source:{}:{}:{}:{}",
            file.id, file.size, file.mtime, request.pipeline_version
        );
        if subtitle_source_covered(&tracks, &rows) {
            tracing::info!(
                file_id = file.id,
                "subtitle_source request already covered; no source read"
            );
            self.complete_subtitle_source_request(request, &result_key, fence)
                .await?;
            return Ok(());
        }
        let gate =
            crate::subtitle_ride_along::RideAlongGate::open(Arc::clone(&self.store), runtime_cache)
                .await
                .ok_or(AnalysisResolutionError::Retry {
                    code: "source_unavailable",
                    charge_attempt: true,
                })?;
        let plan =
            crate::subtitle_ride_along::plan_extraction(&gate, file.id, &attested.handle, &tracks)
                .await
                .map_err(|refusal| match refusal {
                    crate::subtitle_ride_along::ExtractionRefusal::Busy => {
                        AnalysisResolutionError::Retry {
                            code: "queue_full_or_busy",
                            charge_attempt: false,
                        }
                    }
                    // This server's cache limit or disk, not the source.
                    crate::subtitle_ride_along::ExtractionRefusal::NoRoom => {
                        AnalysisResolutionError::Retry {
                            code: "scratch_space_exhausted",
                            charge_attempt: true,
                        }
                    }
                })?;
        let Some(plan) = plan else {
            if tracks.is_empty() {
                self.complete_subtitle_source_request(request, &result_key, fence)
                    .await?;
                return Ok(());
            }
            // An earlier node-local pass may have committed its manifest before the
            // replicated publication writes, or a migration may introduce
            // the publication table after that manifest. Reassert only
            // verified, locally extracted rows instead of rereading media.
            let root = crate::subtitle_source::store_root(runtime_cache);
            let _ = crate::subtitle_ride_along::publish_existing_manifest_rows(
                self.store.as_ref(),
                node_id,
                &root,
                file.id,
                &attested.handle,
                &attested.observation.source_sha256,
                Some((fence, request)),
            )
            .await;
            if let Ok(rows) = self
                .store
                .list_subtitle_source_publications(file.id, file.size, file.mtime)
                .await
            {
                let rows: Vec<_> = rows
                    .into_iter()
                    .filter(|row| row.source_attestation == attested.observation.source_sha256)
                    .collect();
                if subtitle_source_covered(&tracks, &rows) {
                    self.complete_subtitle_source_request(request, &result_key, fence)
                        .await?;
                    return Ok(());
                }
            }
            // Contention already yielded above. A staging failure or a
            // manifest we could not republish must use the bounded retry path.
            return Err(AnalysisResolutionError::Retry {
                code: "source_unavailable",
                charge_attempt: true,
            });
        };
        let stage = plan.stage().to_owned();
        let track_count = plan.tracks().len();
        let pgs_count = tracks
            .iter()
            .filter(|track| {
                plan.tracks().contains(&track.ordinal)
                    && track.kind == crate::subtitle_ride_along::ProbedKind::Pgs
            })
            .count();
        let text_count = track_count.saturating_sub(pgs_count);
        self.update_analysis_subtitle_tracks(
            &request.request_id,
            &request.target_node_id,
            pgs_count,
            text_count,
            0,
        );
        self.update_analysis_progress(
            &request.request_id,
            &request.target_node_id,
            "subtitle_source",
            0,
            0,
            0,
        );
        if !self
            .store
            .record_analysis_request_phase(request, "staged", None, clock_ms())
            .await
            .unwrap_or(false)
        {
            return Err(AnalysisResolutionError::ClaimLost);
        }
        let meter = || {
            self.update_analysis_subtitle_tracks(
                &request.request_id,
                &request.target_node_id,
                pgs_count,
                text_count,
                crate::subtitle_ride_along::stage_bytes(&stage),
            );
        };
        let started = Instant::now();
        // Every planned track cue-indexed: the pass reads those blocks and
        // runs its unchanged command against them. The command is already
        // `-copyts`, so the subset's own timeline is the answer.
        // Read from the attested object, so what is published is what was
        // hashed. An empty subset keeps the demux: FFmpeg 6.1+ fails a tee
        // whose outputs never receive a packet.
        let sparse = crate::subtitles::sparse_subtitle_input(
            file,
            plan.tracks(),
            None,
            crate::subtitles::SparseTimeline::Raw,
            crate::subtitles::SparseAttachments::Leave,
            Some(attested.observation.object_version.as_str()),
            crate::process_control::ChildWork::background("subtitle source extraction"),
            &stage,
        )
        .await
        .map_err(|error| match error {
            crate::mkv_sparse::SparseError::Cancelled => AnalysisResolutionError::Retry {
                code: "foreground_preempted",
                charge_attempt: false,
            },
            _ => AnalysisResolutionError::Retry {
                code: "source_read_failed",
                charge_attempt: true,
            },
        })?
        .filter(|sparse| sparse.blocks > 0);
        tracing::info!(
            file_id = file.id,
            node_id,
            pgs_count,
            text_count,
            cue_indexed_blocks = sparse.as_ref().map(|sparse| sparse.blocks),
            "subtitle_source job reading source"
        );
        let pending = run_subtitle_source_pass(
            plan,
            sparse
                .as_ref()
                .map_or(&attested.handle, |sparse| &sparse.handle),
            sparse
                .as_ref()
                .map_or(&[][..], |sparse| sparse.input_args.as_slice()),
            sparse.is_none(),
            runtime_cache,
            lost,
            if request.priority == "foreground" {
                None
            } else {
                preempt_when_busy
            },
            &meter,
        )
        .await?;
        crate::telemetry::record_subtitle_source(crate::telemetry::SubtitleSourceMetric::JobBytes(
            file.size.max(0) as u64,
        ));
        if lost.is_cancelled() {
            return Err(AnalysisResolutionError::ClaimLost);
        }
        if !crate::fragment_index_cluster::source_still_matches(
            &attested.handle,
            &attested.observation,
        )
        .unwrap_or(false)
            || crate::fragment_index_cluster::inspect_source(file)
                .await
                .ok()
                .as_deref()
                != Some(attested.observation.object_version.as_str())
        {
            return Err(AnalysisResolutionError::Terminal("source_superseded"));
        }
        let current = self
            .store
            .get_file(file.id)
            .await
            .ok()
            .flatten()
            .is_some_and(|current| current.size == file.size && current.mtime == file.mtime);
        if !current {
            return Err(AnalysisResolutionError::Terminal("source_superseded"));
        }
        if !self
            .store
            .record_analysis_request_phase(request, "publishing", None, clock_ms())
            .await
            .unwrap_or(false)
        {
            return Err(AnalysisResolutionError::ClaimLost);
        }
        let harvest = pending.judge().await;
        let mut representation_count = 0_usize;
        for outcome in harvest.outcomes() {
            for representation in &outcome.representations {
                representation_count += 1;
                let event = match representation.verdict {
                    crate::subtitle_source::Verdict::Kept => {
                        crate::telemetry::SubtitleSourceMetric::VerdictKept
                    }
                    crate::subtitle_source::Verdict::Empty => {
                        crate::telemetry::SubtitleSourceMetric::VerdictEmpty
                    }
                    crate::subtitle_source::Verdict::Malformed => {
                        crate::telemetry::SubtitleSourceMetric::VerdictMalformed
                    }
                    crate::subtitle_source::Verdict::Transient => {
                        crate::telemetry::SubtitleSourceMetric::VerdictTransient
                    }
                };
                crate::telemetry::record_subtitle_source(event);
            }
        }
        if lost.is_cancelled() {
            return Err(AnalysisResolutionError::ClaimLost);
        }
        if !crate::fragment_index_cluster::source_still_matches(
            &attested.handle,
            &attested.observation,
        )
        .unwrap_or(false)
            || crate::fragment_index_cluster::inspect_source(file)
                .await
                .ok()
                .as_deref()
                != Some(attested.observation.object_version.as_str())
        {
            return Err(AnalysisResolutionError::Terminal("source_superseded"));
        }
        let published = harvest
            .publish_guarded_worker(
                self.store.as_ref(),
                node_id,
                &attested.observation.source_sha256,
                lost,
                request,
                fence,
            )
            .await;
        let receipt = match published {
            Ok(receipt) => receipt,
            Err(_) if lost.is_cancelled() => return Err(AnalysisResolutionError::ClaimLost),
            Err(_) => {
                return Err(AnalysisResolutionError::Retry {
                    code: "queue_write_failed",
                    charge_attempt: true,
                });
            }
        };
        if lost.is_cancelled() {
            if let Err(error) = receipt.rollback(self.store.as_ref()).await {
                tracing::error!(file_id = file.id, %error, "compensating lost subtitle-source publication");
            }
            return Err(AnalysisResolutionError::ClaimLost);
        }
        if !self
            .store
            .record_analysis_request_phase(request, "publishing", None, clock_ms())
            .await
            .unwrap_or(false)
        {
            if let Err(error) = receipt.rollback(self.store.as_ref()).await {
                tracing::error!(file_id = file.id, %error, "compensating lost subtitle-source publication");
            }
            return Err(AnalysisResolutionError::ClaimLost);
        }
        tracing::info!(
            file_id = file.id,
            node_id,
            pgs_count,
            text_count,
            representation_count,
            bytes_read = file.size.max(0),
            elapsed_ms = started.elapsed().as_millis(),
            "subtitle_source job published"
        );
        match self
            .complete_subtitle_source_request(request, &result_key, fence)
            .await
        {
            Ok(()) => {
                receipt.commit().await;
                Ok(())
            }
            Err(error) => {
                if let Err(rollback_error) = receipt.rollback(self.store.as_ref()).await {
                    tracing::error!(file_id = file.id, %rollback_error, "compensating unsettled subtitle-source publication");
                }
                Err(error)
            }
        }
    }

    async fn complete_subtitle_source_request(
        &self,
        request: &AnalysisRequest,
        result_key: &str,
        fence: &crate::background_jobs::JobFence,
    ) -> Result<(), AnalysisResolutionError> {
        if !fence
            .write_subtitle(
                request,
                plurx_core::store::background_jobs_subtitle::SubtitleJobWrite::Complete {
                    result_key: result_key.to_owned(),
                },
            )
            .await
            .map_err(|_| AnalysisResolutionError::Retry {
                code: "queue_write_failed",
                charge_attempt: true,
            })?
        {
            return Err(AnalysisResolutionError::ClaimLost);
        }
        self.analysis_metrics.publication("subtitle_source", false);
        crate::store_result::observe(
            crate::store_result::Operation::RecordPublishedAnalysisPhase,
            crate::store_result::Discard::BestEffort,
            self.store
                .record_analysis_request_phase(request, "published", None, clock_ms())
                .await,
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn resolve_analysis_request(
        &self,
        request: &AnalysisRequest,
        node_id: &str,
        engine_sha256: &str,
        have_dovi: bool,
        transcode: &TranscodeManager,
        stop: &tokio_util::sync::CancellationToken,
        lost: &tokio_util::sync::CancellationToken,
        attest_timeout: Duration,
    ) -> Result<(), AnalysisResolutionError> {
        let owner = plurx_core::store::background_jobs_resources::BackgroundSourceOwner::Analysis {
            request_id: request.request_id.clone(),
            node_id: request.owner_node_id.clone(),
            fence: request.fence,
        };
        let registration = self
            .store
            .register_background_source_custody(owner.clone(), clock_ms())
            .await;
        let custody = match registration {
            Ok(plurx_core::store::background_jobs_resources::BackgroundSourceRegistration::Registered(receipt)) => receipt,
            Ok(plurx_core::store::background_jobs_resources::BackgroundSourceRegistration::NotRequired
                | plurx_core::store::background_jobs_resources::BackgroundSourceRegistration::LostOwnership) =>
                return Err(AnalysisResolutionError::ClaimLost),
            Err(error) => {
                tracing::warn!(request_id=%request.request_id,%error,
                    "resolving ambiguous analysis source registration");
                self.settle_unstarted_analysis_source(owner).await;
                return Err(AnalysisResolutionError::Retry {
                    code: "source_custody_unavailable", charge_attempt: false,
                });
            }
        };
        let budget = crate::background_jobs::SourceReadBudget::new(
            Arc::clone(&self.store),
            owner,
            lost.clone(),
        );
        let result = crate::background_jobs::budgeted(
            budget,
            self.resolve_analysis_request_owned(
                request,
                node_id,
                engine_sha256,
                have_dovi,
                transcode,
                stop,
                lost,
                attest_timeout,
            ),
        )
        .await;
        // Every source read/child above is joined even after pressure/loss.
        // Release the original receipt; successor fences own distinct rows.
        crate::background_jobs::settle_joined_source_custody(&self.store, custody).await;
        result
    }

    /// This attempt never exposed input. A lost insert acknowledgement can
    /// still have committed an exact no-reader row; resolve and settle it in
    /// the existing analysis owner before reporting the retry.
    async fn settle_unstarted_analysis_source(
        &self,
        owner: plurx_core::store::background_jobs_resources::BackgroundSourceOwner,
    ) {
        loop {
            match self.store.register_background_source_custody(owner.clone(), clock_ms()).await {
                Ok(plurx_core::store::background_jobs_resources::BackgroundSourceRegistration::Registered(receipt)) => {
                    crate::background_jobs::release_unread_source_lease(&self.store, receipt).await;
                    return;
                }
                Ok(plurx_core::store::background_jobs_resources::BackgroundSourceRegistration::NotRequired
                    | plurx_core::store::background_jobs_resources::BackgroundSourceRegistration::LostOwnership) => return,
                Err(error) => tracing::warn!(%error,"analysis no-reader source resolution will retry"),
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn resolve_analysis_request_owned(
        &self,
        request: &AnalysisRequest,
        node_id: &str,
        engine_sha256: &str,
        have_dovi: bool,
        transcode: &TranscodeManager,
        stop: &tokio_util::sync::CancellationToken,
        lost: &tokio_util::sync::CancellationToken,
        attest_timeout: Duration,
    ) -> Result<(), AnalysisResolutionError> {
        if !self
            .store
            .record_analysis_request_phase(request, "source_probe", None, clock_ms())
            .await
            .unwrap_or(false)
        {
            return Err(AnalysisResolutionError::ClaimLost);
        }
        let file = match self.store.get_file(request.file_id).await {
            Ok(Some(file))
                if file.size == request.source_size && file.mtime == request.source_mtime =>
            {
                file
            }
            Ok(_) => return Err(AnalysisResolutionError::Terminal("source_superseded")),
            Err(_) => {
                return Err(AnalysisResolutionError::Retry {
                    code: "source_catalog_read_failed",
                    charge_attempt: true,
                })
            }
        };
        self.set_analysis_progress_totals(
            &request.request_id,
            &request.target_node_id,
            file.size.max(0) as u64,
            file.duration_ms.unwrap_or_default(),
        );
        if request.component == "subtitle_source" {
            return Err(AnalysisResolutionError::ClaimLost); // Common workers own this component.
        }
        if request.component == "skip_markers" {
            if request.pipeline_version != crate::chapter_markers::CHAPTER_ANNOTATION_VERSION {
                return Err(AnalysisResolutionError::Terminal(
                    "pipeline_version_unavailable",
                ));
            }
            let stored = self
                .store
                .get_file_probe_chapters_json(file.id, file.size, file.mtime)
                .await
                .map_err(|_| AnalysisResolutionError::Retry {
                    code: "source_catalog_read_failed",
                    charge_attempt: true,
                })?;
            let stored_chapters = match stored.as_deref() {
                Some(raw) => Some(
                    crate::chapter_markers::bounded_chapter_array(raw)
                        .map_err(|_| AnalysisResolutionError::Terminal("stored_probe_invalid"))?,
                ),
                None => None,
            };
            let (chapters, probed_live) = match stored_chapters {
                Some(chapters) => (chapters, false),
                None => {
                    self.admit_background_source(request, lost).await?;
                    let unavailable = || AnalysisResolutionError::Retry {
                        code: "source_unavailable",
                        charge_attempt: true,
                    };
                    let revision = crate::fragment_index_cluster::inspect_source(&file)
                        .await
                        .map_err(|_| unavailable())?;
                    let source =
                        crate::fragment_index_cluster::open_source_fence(&file, Some(&revision))
                            .await
                            .map_err(|_| unavailable())?;
                    #[cfg(not(any(test, feature = "test-support")))]
                    use crate::chapter_markers::probe_chapters_until;
                    #[cfg(any(test, feature = "test-support"))]
                    use crate::chapter_markers::probe_chapters_with_fixture_until as probe_chapters_until;

                    let chapters = match probe_chapters_until(
                        #[cfg(any(test, feature = "test-support"))]
                        &file.path,
                        &source.handle,
                        lost,
                        Duration::from_secs(30).min(attest_timeout),
                    )
                    .await
                    {
                        Ok(chapters) => chapters,
                        Err(crate::chapter_markers::ChapterProbeFailure::Cancelled) => {
                            return Err(AnalysisResolutionError::ClaimLost)
                        }
                        Err(crate::chapter_markers::ChapterProbeFailure::Timeout) => {
                            return Err(AnalysisResolutionError::Retry {
                                code: "source_probe_timeout",
                                charge_attempt: true,
                            })
                        }
                        Err(crate::chapter_markers::ChapterProbeFailure::Failed) => {
                            return Err(AnalysisResolutionError::Retry {
                                code: "source_unavailable",
                                charge_attempt: true,
                            })
                        }
                    };
                    if !source.unchanged().await
                        || crate::fragment_index_cluster::inspect_source(&file)
                            .await
                            .map_err(|_| unavailable())?
                            != revision
                    {
                        return Err(unavailable());
                    }
                    (chapters, true)
                }
            };
            if lost.is_cancelled() {
                return Err(AnalysisResolutionError::ClaimLost);
            }
            let duration_ms = file
                .duration_ms
                .filter(|duration| *duration > 0)
                .ok_or(AnalysisResolutionError::Terminal("source_duration_missing"))?;
            let source = crate::chapter_markers::annotation_source_identity(&file);
            let markers =
                crate::chapter_markers::markers_from_chapters(&chapters, Some(duration_ms));
            self.update_analysis_progress(
                &request.request_id,
                &request.target_node_id,
                "persisting",
                file.size.max(0) as u64,
                duration_ms,
                0,
            );
            let mut set = crate::chapter_markers::annotation_set_from_markers(source, &markers);
            set.generation_id = request.requested_generation.clone();
            set.version = crate::chapter_markers::CHAPTER_EVIDENCE_VERSION;
            if !self
                .store
                .record_analysis_request_phase(request, "publishing", None, clock_ms())
                .await
                .unwrap_or(false)
            {
                return Err(AnalysisResolutionError::ClaimLost);
            }
            // The publish is what takes this request out of `running`, so the
            // heartbeat retires here rather than back in the worker loop.
            stop.cancel();
            let published = self
                .store
                .publish_timeline_annotation_set_for_request(request, duration_ms, &set, clock_ms())
                .await
                .map_err(|_| AnalysisResolutionError::Retry {
                    code: "queue_write_failed",
                    charge_attempt: true,
                })?;
            if !published {
                return Err(AnalysisResolutionError::ClaimLost);
            }
            if probed_live {
                if let Ok(json) = serde_json::to_string(&chapters) {
                    // Raw chapter consumers (including audiobook detail) also
                    // use the successful reading. A scanner that won after the
                    // probe retains its own document and chapter array.
                    crate::store_result::observe(
                        crate::store_result::Operation::MergeProbeChapters,
                        crate::store_result::Discard::LostWork,
                        self.store
                            .merge_file_probe_chapters_if_missing(
                                file.id, file.size, file.mtime, &json,
                            )
                            .await,
                    );
                }
            }
            self.analysis_metrics
                .publication("skip_markers", request.force_rebuild);
            // Best-effort diagnostic: publication is already committed; a
            // missing phase row must not undo the durable result.
            crate::store_result::observe(
                crate::store_result::Operation::RecordPublishedAnalysisPhase,
                crate::store_result::Discard::BestEffort,
                self.store
                    .record_analysis_request_phase(request, "published", None, clock_ms())
                    .await,
            );
            return Ok(());
        }
        if !crate::ffmpeg::fragment_index_engine_is_current().await {
            return Err(AnalysisResolutionError::Retry {
                code: "pipeline_version_unavailable",
                charge_attempt: false,
            });
        }
        if request.pipeline_version != engine_sha256 {
            return Err(AnalysisResolutionError::Terminal(
                "pipeline_version_unavailable",
            ));
        }
        // An analysis request can predate the source census. Resolve it under
        // the existing analysis read reservation before handing any recipe to
        // the artifact queue. A foreground viewer can preempt this work.
        self.admit_background_source(request, lost).await?;
        let census_cancel = lost.child_token();
        let census = plurx_core::process::bounded::cancellable(
            census_cancel.clone(),
            crate::hevc_census::ensure_index_census(self.store.as_ref(), &file),
        );
        tokio::pin!(census);
        let census_admission = AnalysisAttestationBudget::default();
        let census = tokio::select! {
            result = &mut census => result.map_err(|_| AnalysisResolutionError::Retry {
                code: "source_catalog_read_failed",
                charge_attempt: true,
            })?,
            () = self.wait_for_cluster_fragment_index_stop(transcode, Some(request), lost, &census_admission) => {
                census_cancel.cancel();
                let _ = census.await;
                if lost.is_cancelled() {
                    return Err(AnalysisResolutionError::ClaimLost);
                }
                return Err(AnalysisResolutionError::Retry {
                    code: "foreground_preempted",
                    charge_attempt: false,
                });
            }
        };
        match census {
            crate::hevc_census::IndexCensus::Ready => {}
            // Another owner is measuring this revision: a wait, not an attempt.
            crate::hevc_census::IndexCensus::Deferred => {
                return Err(AnalysisResolutionError::Retry {
                    code: "hevc_census_pending",
                    charge_attempt: false,
                });
            }
            crate::hevc_census::IndexCensus::Failed(cause) => {
                return Err(AnalysisResolutionError::Retry {
                    code: cause.code(),
                    charge_attempt: true,
                });
            }
        }
        if request.video_identity == hevc_census_analysis_identity()
            && request.target_node_id != node_id
        {
            // The verdict is shared. Discovery on the target can now derive
            // recipes from its own capabilities.
            return Err(AnalysisResolutionError::Terminal("pipeline_superseded"));
        }
        let video = match fragment_index_requested_video_options(
            self.store.as_ref(),
            &file,
            have_dovi,
            transcode.dv_convert_enabled().await,
            &request.video_identity,
        )
        .await
        {
            Ok(video) => video,
            // A request that names an identity this node no longer emits is
            // superseded, not retryable: the pipeline or the probe facts
            // moved, and no number of retries brings the old identity back.
            // On another node's request this node is only the executor: an
            // identity it cannot emit says nothing about the target, so the
            // row goes back uncharged for a node that can -- and this
            // executor's claims leave rows naming that identity alone from
            // now on, rather than taking it back on every pass.
            Err(StoreError::Task(_)) if request.target_node_id != node_id => {
                self.remember_analysis_executor_refusal(&request.video_identity, clock_ms());
                return Err(AnalysisResolutionError::Retry {
                    code: "pipeline_version_unavailable",
                    charge_attempt: false,
                });
            }
            Err(StoreError::Task(_)) => {
                // A census request has no recipe, and a persisted verdict can
                // supersede historical recipes. Queue missing canonical variants
                // with their ordinary generations.
                let identities = fragment_index_video_identity_options(
                    self.store.as_ref(),
                    &file,
                    have_dovi,
                    transcode.dv_convert_enabled().await,
                )
                .await
                .map_err(|_| AnalysisResolutionError::Retry {
                    code: "source_catalog_read_failed",
                    charge_attempt: true,
                })?;
                for (video, identity) in identities {
                    if self
                        .store
                        .fragment_index(file.id, &crate::fragindex::identity_for(&file, video))
                        .await
                        .map_err(|_| AnalysisResolutionError::Retry {
                            code: "source_catalog_read_failed",
                            charge_attempt: true,
                        })?
                        .is_none()
                    {
                        self.request_file_analysis_for_identity(
                            file.id,
                            false,
                            "fragment_index",
                            &request.trigger,
                            &identity,
                        )
                        .await
                        .map_err(|_| AnalysisResolutionError::Retry {
                            code: "queue_write_failed",
                            charge_attempt: true,
                        })?;
                    }
                }
                return Err(AnalysisResolutionError::Terminal("pipeline_superseded"));
            }
            Err(_) => {
                return Err(AnalysisResolutionError::Retry {
                    code: "source_catalog_read_failed",
                    charge_attempt: true,
                })
            }
        };
        let object_version = crate::fragment_index_cluster::inspect_copy_source(&file)
            .await
            .map_err(|_| AnalysisResolutionError::Retry {
                code: "source_unavailable",
                charge_attempt: true,
            })?;
        // A peer that read the same object in full has already answered this;
        // without its record, or this node's own, the read below is the file.
        let memo = crate::peer_attestation::copy_source_memo(
            self.store.as_ref(),
            node_id,
            &file,
            &object_version,
            None,
        )
        .await
        .map_err(|_| AnalysisResolutionError::Retry {
            code: "source_catalog_read_failed",
            charge_attempt: true,
        })?;
        // The claim admitted this read; ask the same rule again before the
        // first source byte, now that the request holds its reservation.
        self.admit_background_source(request, lost).await?;
        if !self
            .store
            .record_analysis_request_phase(request, "hashing", None, clock_ms())
            .await
            .unwrap_or(false)
        {
            return Err(AnalysisResolutionError::ClaimLost);
        }
        self.update_analysis_progress(
            &request.request_id,
            &request.target_node_id,
            "verifying",
            0,
            0,
            0,
        );
        // HEVC copy reads every source byte; other codecs retain sampling.
        // Progress and ETA must describe the selected attestation regime.
        self.set_analysis_progress_totals(
            &request.request_id,
            &request.target_node_id,
            crate::fragment_index_cluster::copy_attestation_read_bytes(&file),
            file.duration_ms.unwrap_or_default(),
        );
        // Bound to a local rather than passed inline: the callback outlives
        // the argument expression for as long as the `select!` arm runs.
        let report_progress = |bytes: u64| {
            self.update_analysis_progress(
                &request.request_id,
                &request.target_node_id,
                "verifying",
                bytes,
                0,
                0,
            );
        };
        let attestation_budget = AnalysisAttestationBudget::default();
        attestation_budget.observe_busy(!transcode.pretranscode_worker_idle());
        let hash_cancel = lost.child_token();
        let hash_pacing = crate::background_jobs::SourcePacingClock::default();
        let hashing = hash_pacing.scope(plurx_core::process::bounded::cancellable(
            hash_cancel.clone(),
            crate::fragment_index_cluster::attest_analysis_copy_source_persistent(
                node_id,
                &file,
                memo.as_ref(),
                &report_progress,
                self.source_checkpoint_dir.as_deref(),
                self.store.as_ref(),
                request,
            ),
        ));
        tokio::pin!(hashing);
        let attested = tokio::select! {
            result = &mut hashing => {
                result.map_err(|reason| {
                    // The queue row keeps only the code; this is the one
                    // place that says which read, check or checkpoint failed.
                    tracing::warn!(
                        request_id = %request.request_id,
                        file_id = file.id,
                        claim_lost = lost.is_cancelled(),
                        %reason,
                        "analysis source attestation failed"
                    );
                    AnalysisResolutionError::Retry {
                        code: "source_attestation_failed",
                        charge_attempt: true,
                    }
                })?
            }
            () = self.wait_for_cluster_fragment_index_stop(transcode, Some(request), lost, &attestation_budget) => {
                hash_cancel.cancel();
                let _ = hashing.await;
                if lost.is_cancelled() {
                    return Err(AnalysisResolutionError::ClaimLost);
                }
                return Err(AnalysisResolutionError::Retry {
                    code: "foreground_preempted",
                    charge_attempt: false,
                });
            }
            () = hash_pacing.deadline(attest_timeout) => {
                hash_cancel.cancel();
                let _ = hashing.await;
                // Playback contention must not turn a formerly deferred request
                // into terminal attempt_limit. Idle-only reads retain the cap.
                return Err(attestation_budget.deadline_failure(!transcode.pretranscode_worker_idle()));
            }
        };
        if lost.is_cancelled() {
            return Err(AnalysisResolutionError::ClaimLost);
        }
        // The read is over; what remains is submission, which the same
        // admission decision must still cover.
        self.admit_background_source(request, lost).await?;
        self.store
            .record_fragment_index_source(&attested.observation)
            .await
            .map_err(|_| AnalysisResolutionError::Retry {
                code: "source_record_failed",
                charge_attempt: true,
            })?;
        let pipeline_sha256 =
            crate::fragment_index_cluster::pipeline_digest(&file, engine_sha256, video);
        let logical_cache_key = cluster_fragment_index_key(
            file.id,
            file.size,
            file.mtime,
            &attested.observation.source_sha256,
            &pipeline_sha256,
        )
        .ok_or(AnalysisResolutionError::Terminal("invalid_cache_identity"))?;
        let cache_key = if request.force_rebuild {
            cluster_fragment_index_generation_key(
                file.id,
                file.size,
                file.mtime,
                &attested.observation.source_sha256,
                &pipeline_sha256,
                &request.requested_generation,
            )
            .ok_or(AnalysisResolutionError::Terminal("invalid_cache_identity"))?
        } else {
            self.store
                .cluster_fragment_index_current_generation(&logical_cache_key)
                .await
                .map_err(|_| AnalysisResolutionError::Retry {
                    code: "source_catalog_read_failed",
                    charge_attempt: true,
                })?
                .unwrap_or(logical_cache_key)
        };
        let now = clock_ms();
        let job = NewClusterFragmentIndexJob {
            cache_key: cache_key.clone(),
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            source_sha256: attested.observation.source_sha256,
            pipeline_sha256,
            priority: request.priority.clone(),
            // Analysis uses `playback` to identify a live requester. Durable
            // artifact admission uses `foreground` for the same request class.
            trigger: if request.trigger == "playback" {
                "foreground".to_owned()
            } else {
                request.trigger.clone()
            },
            target_node_id: request.target_node_id.clone(),
            not_before_ms: now,
            created_at_ms: now,
        };
        // Artifact hydration cannot settle the target-specific structural job
        // under its request fence. Submit one ordinary worker instead of
        // hydrating and then redundantly rebuilding (or, worse, reporting a
        // failed request after valid target coverage was already installed).
        self.update_analysis_progress(
            &request.request_id,
            &request.target_node_id,
            "persisting",
            file.size.max(0) as u64,
            file.duration_ms.unwrap_or_default(),
            0,
        );

        if !self
            .store
            .record_analysis_request_phase(request, "staged", None, clock_ms())
            .await
            .unwrap_or(false)
        {
            return Err(AnalysisResolutionError::ClaimLost);
        }

        // The handoff is what takes this request out of `running`.
        stop.cancel();
        let accepted = self
            .store
            .submit_fragment_index_analysis(request, &job, now)
            .await
            .map_err(|_| AnalysisResolutionError::Retry {
                code: "queue_write_failed",
                charge_attempt: true,
            })?;
        if !accepted {
            if lost.is_cancelled() {
                return Err(AnalysisResolutionError::ClaimLost);
            }
            // `submit` refuses for two unrelated reasons and this used to map
            // both to a busy queue with an *uncharged* retry — which is an
            // infinite loop, two claims per tick per node, whenever the
            // refusal is the permanent one. A `(cache_key, target)` job that
            // is already terminal will still be terminal on the next tick and
            // on every tick after it: the request cannot make progress and
            // saying so is the only way it stops. It ends as that job ended
            // (`ended_build_code`), not under a code of its own, which would
            // count one failure under two causes and lose a verdict about
            // the file. The bulk reopen is how an operator revisits it.
            if let Ok(Some(existing)) = self
                .store
                .cluster_fragment_index_job(&job.cache_key, &job.target_node_id)
                .await
            {
                if matches!(existing.state.as_str(), "failed" | "cancelled") {
                    return Err(AnalysisResolutionError::BuildEnded(ended_build_code(
                        &existing.last_error_code,
                    )));
                }
            }
            return Err(AnalysisResolutionError::Retry {
                code: "queue_full_or_busy",
                charge_attempt: false,
            });
        }
        // The source is attested now, so every other identity of the file can
        // be queued beside this one, at no further read.
        self.co_resolve_sibling_identities(
            &job.pipeline_sha256,
            &request.target_node_id,
            &file,
            node_id,
            engine_sha256,
            have_dovi,
            transcode.dv_convert_enabled().await,
            &object_version,
            &job.source_sha256,
            now,
        )
        .await;
        // Best-effort maintenance: unsettled requests remain durable and the
        // next queue pass retries the same bounded settlement.
        crate::store_result::observe(
            crate::store_result::Operation::SettleAnalysisAfterQueueAdmission,
            crate::store_result::Discard::BestEffort,
            self.store.settle_analysis_requests(now).await,
        );
        Ok(())
    }

    /// Queue every other copy identity of a file whose source this node has
    /// just attested (shared-read §5.5, "co-resolve").
    ///
    /// Identities are requested one at a time — discovery files one request
    /// per identity, playback files one for the identity it asked for — and
    /// a sibling's job used to be born only when its own request reached this
    /// stage, which on a busy queue was days later. So the identity Safari
    /// needed and its stripped sibling crossed the queue days apart, and each
    /// cost its own read. Queuing the siblings here, keyed exactly as their
    /// own requests would key them, puts them on the queue in the same second
    /// as the requested identity, where the worker can build them from one
    /// read. A sibling request still queued resolves later through the
    /// attestation memo, with no read, and settles against the job this made.
    ///
    /// Best effort and bounded to the file's own identities: the requested
    /// identity is already submitted, and anything that fails here is still
    /// reached the old way. A sibling that already has an index this node can
    /// serve is skipped; one whose job ended `failed` stays failed —
    /// `enqueue_cluster_fragment_index` does not reopen a tombstone, and
    /// neither does this. Siblings go in at background priority whatever the
    /// requested identity's priority was: a viewer asked for one pipeline.
    #[allow(clippy::too_many_arguments)]
    async fn co_resolve_sibling_identities(
        &self,
        requested_pipeline: &str,
        target_node_id: &str,
        file: &MediaFile,
        node_id: &str,
        engine_sha256: &str,
        have_dovi: bool,
        convert: bool,
        object_version: &str,
        source_sha256: &str,
        now: i64,
    ) {
        let options = match fragment_index_video_identity_options(
            self.store.as_ref(),
            file,
            have_dovi,
            convert,
        )
        .await
        {
            Ok(options) => options,
            Err(error) => {
                tracing::debug!(file_id = file.id, %error, "co-resolve could not read the file's identities");
                return;
            }
        };
        let siblings = options
            .into_iter()
            .map(|(video, _)| {
                crate::fragment_index_cluster::pipeline_digest(file, engine_sha256, video)
            })
            .filter(|pipeline| pipeline != requested_pipeline)
            .collect::<Vec<_>>();
        if siblings.is_empty() {
            return;
        }
        let probes = siblings
            .iter()
            .map(
                |pipeline_sha256| plurx_core::store::ClusterIndexAvailabilityProbe {
                    file_id: file.id,
                    source_size: file.size,
                    source_mtime: file.mtime,
                    object_version: object_version.to_owned(),
                    pipeline_sha256: pipeline_sha256.clone(),
                },
            )
            .collect::<Vec<_>>();
        let present = match self
            .store
            .cluster_fragment_index_availability(node_id, &probes)
            .await
        {
            Ok(present) if present.len() == probes.len() => present,
            _ => return,
        };
        let mut on_queue = 0_usize;
        for (pipeline_sha256, present) in siblings.into_iter().zip(present) {
            if present {
                continue;
            }
            let Some(logical) = cluster_fragment_index_key(
                file.id,
                file.size,
                file.mtime,
                source_sha256,
                &pipeline_sha256,
            ) else {
                continue;
            };
            let Ok(current) = self
                .store
                .cluster_fragment_index_current_generation(&logical)
                .await
            else {
                continue;
            };
            let job = NewClusterFragmentIndexJob {
                cache_key: current.unwrap_or(logical),
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
                source_sha256: source_sha256.to_owned(),
                pipeline_sha256,
                priority: "normal".to_owned(),
                trigger: "background".to_owned(),
                target_node_id: target_node_id.to_owned(),
                not_before_ms: now,
                created_at_ms: now,
            };
            if self
                .store
                .enqueue_cluster_fragment_index(&job)
                .await
                .unwrap_or(false)
            {
                on_queue += 1;
            }
        }
        if on_queue > 0 {
            tracing::info!(
                file_id = file.id,
                identities = on_queue,
                "this file's other copy identities are on the queue beside the requested one"
            );
        }
    }

    async fn drain_cluster_fragment_index_slot(
        self: &Arc<Self>,
        transcode: Arc<TranscodeManager>,
    ) -> usize {
        const MAX_JOBS_PER_SLOT: usize = 4;
        const MAX_REFUSALS: usize = 4_096;

        let node_id = self.coordinator.node_id().to_owned();
        let worker = ClusterFragmentIndexWorker {
            engine_sha256: crate::ffmpeg::fragment_index_engine_digest().await,
            cache_root: crate::fragment_index_cluster::cache_root(transcode.runtime_cache_dir()),
            have_dovi: transcode.dv_strippable(),
            convert_dolby_vision: transcode.dv_convert_enabled().await,
            retry_policy: self.analysis_retry_policy().await,
        };
        let mut built = 0_usize;
        for _ in 0..MAX_JOBS_PER_SLOT {
            if !transcode.pretranscode_worker_idle()
                || !crate::ffmpeg::fragment_index_engine_is_current().await
            {
                break;
            }
            let now = clock_ms();
            let excluded = {
                let mut refusals = self.fragment_index_refusals.lock().await;
                refusals.retain(|_, retry_at| *retry_at > now);
                refusals
                    .keys()
                    .take(MAX_REFUSALS)
                    .cloned()
                    .collect::<Vec<_>>()
            };
            let (job, active, admission) = match crate::background_jobs::claim_fragment(
                Arc::clone(&self.store),
                Arc::clone(&self.job_authority),
                transcode.as_ref(),
                &node_id,
                &excluded,
                &worker.pipeline(),
                &self.fragment_reader_search,
            )
            .await
            {
                Ok(Some(claimed)) => claimed,
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(%error, "claiming durable fragment work");
                    break;
                }
            };
            let admission = Arc::new(admission);
            let keeper: Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper> =
                admission.clone();
            if plurx_core::process::bounded::with_original_work_keeper(
                keeper,
                Arc::clone(self).cluster_fragment_index_job(
                    Arc::clone(&transcode),
                    job,
                    worker.clone(),
                    active.fence(),
                    &admission,
                ),
            )
            .await
            {
                built += 1;
            }
            active.finish().await;
            drop(admission);
        }
        built
    }

    async fn analysis_retry_policy(&self) -> AnalysisRetryPolicy {
        let settings = self.store.settings_snapshot().await.unwrap_or_default();
        AnalysisRetryPolicy::from_settings(&settings)
    }

    /// The source-capacity decision the claim made, asked again of the
    /// claimed request (`analysis_source_capacity_clause`, read from the
    /// Store's ledger rows with the request's own holdings left out). A
    /// Store that cannot answer refuses: the read retries uncharged.
    pub(crate) async fn background_source_admission(
        &self,
        request: &AnalysisRequest,
    ) -> plurx_core::store::background_jobs::AnalysisSourceAdmission {
        match self
            .store
            .analysis_source_admission(
                &request.request_id,
                &request.owner_node_id,
                request.fence,
                clock_ms(),
            )
            .await
        {
            Ok(admission) => admission,
            Err(error) => {
                tracing::warn!(request_id = %request.request_id, %error,
                    "reading analysis source admission");
                plurx_core::store::background_jobs::AnalysisSourceAdmission::Yield(
                    "admission_unavailable",
                )
            }
        }
    }

    /// [`Self::background_source_admission`] as a resolution step: a yield is
    /// an uncharged `foreground_preempted` retry, a lost fence is claim loss.
    async fn admit_background_source(
        &self,
        request: &AnalysisRequest,
        lost: &tokio_util::sync::CancellationToken,
    ) -> Result<(), AnalysisResolutionError> {
        use plurx_core::store::background_jobs::AnalysisSourceAdmission;
        if lost.is_cancelled() {
            return Err(AnalysisResolutionError::ClaimLost);
        }
        match self.background_source_admission(request).await {
            AnalysisSourceAdmission::Admit => Ok(()),
            AnalysisSourceAdmission::NotOwned => Err(AnalysisResolutionError::ClaimLost),
            AnalysisSourceAdmission::Yield(reason) => {
                tracing::debug!(request_id = %request.request_id, reason,
                    "analysis source read yields");
                Err(AnalysisResolutionError::Retry {
                    code: "foreground_preempted",
                    charge_attempt: false,
                })
            }
        }
    }

    /// Whether an attesting read may keep reading: the Store's admission
    /// still admits it, and no viewer is queuing for this node's encoder --
    /// unless this request has a live viewer of its own.
    async fn analysis_source_may_continue(
        &self,
        transcode: &TranscodeManager,
        request: Option<&AnalysisRequest>,
    ) -> bool {
        let Some(request) = request else {
            return false;
        };
        if self.background_source_admission(request).await
            != plurx_core::store::background_jobs::AnalysisSourceAdmission::Admit
        {
            return false;
        }
        self.analysis_source_local_rule(transcode, request).await
    }

    /// The node-local half of [`Self::analysis_source_may_continue`]. The
    /// read holds the Store's bounded source-I/O reservation, not an encoder
    /// slot, so an encoder merely in use does not stop it; a viewer queuing
    /// for this node's encoder does, unless this request has a live viewer
    /// of its own. Expired/departed viewers and failed reads fail closed.
    async fn analysis_source_local_rule(
        &self,
        transcode: &TranscodeManager,
        request: &AnalysisRequest,
    ) -> bool {
        if !transcode.admissions().live_is_waiting() {
            return true;
        }
        self.store
            .analysis_preparation_observation(&request.request_id, clock_ms())
            .await
            .ok()
            .flatten()
            .is_some_and(|state| state.has_live_viewer)
    }

    async fn wait_for_cluster_fragment_index_stop(
        &self,
        transcode: &TranscodeManager,
        request: Option<&AnalysisRequest>,
        permit_lost: &tokio_util::sync::CancellationToken,
        attestation_budget: &AnalysisAttestationBudget,
    ) {
        let mut ticks = 0_u8;
        loop {
            attestation_budget.observe_busy(!transcode.pretranscode_worker_idle());
            if permit_lost.is_cancelled() {
                return;
            }
            // The Store's admission is a linearizable read: during the read it
            // is asked every fourth tick (2 s), the node-local rule every tick.
            // The claim, the check before the first byte and the check before
            // submission each ask it outright.
            let may_continue = if ticks == 0 {
                self.analysis_source_may_continue(transcode, request).await
            } else {
                match request {
                    Some(request) => self.analysis_source_local_rule(transcode, request).await,
                    None => false,
                }
            };
            if !may_continue {
                return;
            }
            ticks = (ticks + 1) % 4;
            tokio::select! {
                () = permit_lost.cancelled() => return,
                () = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
        }
    }

    async fn wait_for_background_source_stop(
        &self,
        fence: &crate::background_jobs::JobFence,
        lost: &CancellationToken,
    ) {
        loop {
            if lost.is_cancelled() || !fence.source_may_continue().await.unwrap_or(false) {
                return;
            }
            tokio::select! {
                ()=lost.cancelled()=>return,
                ()=crate::source_custody::source_pressure_changed().notified()=>{},
                ()=tokio::time::sleep(Duration::from_millis(250))=>{},
            }
        }
    }

    async fn wait_for_fragment_worker_stop(
        &self,
        transcode: &TranscodeManager,
        admission: &crate::fragment_admission::FragmentAdmission,
        lost: &tokio_util::sync::CancellationToken,
    ) {
        loop {
            if lost.is_cancelled() || !transcode.fragment_worker_idle(admission) {
                return;
            }
            tokio::select! {
                () = lost.cancelled() => return,
                () = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
        }
    }

    async fn remember_fragment_index_refusal(&self, cache_key: &str, retry_at_ms: i64) {
        const MAX_REFUSALS: usize = 4_096;
        let mut refusals = self.fragment_index_refusals.lock().await;
        refusals.retain(|_, retry_at| *retry_at > clock_ms());
        if refusals.len() >= MAX_REFUSALS {
            if let Some(oldest) = refusals
                .iter()
                .min_by_key(|(_, retry_at)| **retry_at)
                .map(|(key, _)| key.clone())
            {
                refusals.remove(&oldest);
            }
        }
        refusals.insert(cache_key.to_owned(), retry_at_ms);
    }

    fn record_job_outcome(
        &self,
        job: &plurx_core::store::ClusterFragmentIndexJob,
        action: &str,
        code: &str,
        result: Result<bool, StoreError>,
    ) -> bool {
        record_analysis_outcome(&self.analysis_metrics, job, action, code, result)
    }

    async fn fail_fragment_index_job(
        &self,
        fence: &crate::background_jobs::JobFence,
        job: &plurx_core::store::ClusterFragmentIndexJob,
        code: &str,
        retryable: bool,
        retry_at_ms: i64,
    ) -> bool {
        use plurx_core::store::background_jobs::JobSettlement;
        let settlement = if retryable {
            JobSettlement::Retry {
                error_code: code.into(),
                not_before_ms: retry_at_ms,
            }
        } else {
            JobSettlement::Fail {
                error_code: code.into(),
            }
        };
        self.record_job_outcome(job, "fail", code, fence.settle(settlement).await)
    }

    /// Publish `artifact` as this job's result. A refusal the claim outlived
    /// is charged: retiring instead would requeue the job at once for the
    /// same refusal, without limit.
    async fn publish_fragment_index_job(
        &self,
        fence: &crate::background_jobs::JobFence,
        job: &plurx_core::store::ClusterFragmentIndexJob,
        action: &str,
        artifact: ClusterFragmentIndexArtifact,
        retry_ms: i64,
    ) -> bool {
        use crate::background_jobs::FragmentPublication;
        let result = fence.publish_fragment(artifact).await;
        if matches!(result, Ok(FragmentPublication::Refused)) {
            tracing::warn!(
                cache_key = job.cache_key,
                target_node_id = job.target_node_id,
                file_id = job.file_id,
                action,
                "the catalog refused a fragment index for this job"
            );
            self.fail_fragment_index_job(
                fence,
                job,
                "publication_refused",
                true,
                clock_ms().saturating_add(retry_ms),
            )
            .await;
            return false;
        }
        self.record_job_outcome(
            job,
            action,
            "",
            result.map(|outcome| outcome == FragmentPublication::Published),
        )
    }

    /// End a job whose logical key a newer (forced) generation now serves.
    ///
    /// The artifact lookup follows the head, so `published` can name another
    /// key than the job does. The job can publish only its own key: it could
    /// neither adopt that artifact nor add anything by building an older one.
    /// A node without the newer blob fetches it from a holder when it plays
    /// the title. Returns whether the job was superseded.
    ///
    /// Settled as a terminal failure, like `pipeline_superseded`, because a
    /// stopped job cancels its waiters without the code, and history needs the
    /// code to tell a replaced request from one that needs attention.
    async fn settle_superseded_fragment_index_job(
        &self,
        fence: &crate::background_jobs::JobFence,
        job: &plurx_core::store::ClusterFragmentIndexJob,
        published: Option<&ClusterFragmentIndexArtifact>,
    ) -> bool {
        const CODE: &str = "publication_superseded";
        if published.is_none_or(|artifact| artifact.cache_key == job.cache_key) {
            return false;
        }
        self.fail_fragment_index_job(fence, job, CODE, false, clock_ms())
            .await;
        true
    }

    async fn yield_fragment_index_job(
        &self,
        fence: &crate::background_jobs::JobFence,
        job: &plurx_core::store::ClusterFragmentIndexJob,
        code: &str,
        retry_at_ms: i64,
    ) -> bool {
        let result = fence
            .settle(plurx_core::store::background_jobs::JobSettlement::Yield {
                // The attempt keeps the code (`background_job_attempts.error_code`),
                // which is how the jobs page says why this attempt yielded.
                error_code: Some(code.to_owned()),
                checkpoint: None,
                not_before_ms: retry_at_ms,
            })
            .await;
        self.record_job_outcome(job, "yield", code, result)
    }

    /// Record a cluster worker's refusal in this node's own outcome table too.
    ///
    /// The queue row explains the *job*; this row explains the *file*, which
    /// is what the admin badge and the background pass read. Without it a
    /// clustered node's own indexer would happily spend the same whole-file
    /// read the worker just spent, and the operator surface would still say
    /// "pending" for a title the cluster already gave up on.
    async fn record_local_index_refusal(
        &self,
        file: &plurx_core::domain::MediaFile,
        video: plurx_core::transcode::CopyVideoOptions,
        refusal: plurx_core::segplan::IndexRefusal,
        reason: &str,
    ) {
        let identity = crate::fragindex::identity_for(file, video);
        if let Err(error) = self
            .store
            .record_fragment_index_outcome(file.id, &identity, refusal, reason)
            .await
        {
            tracing::warn!(
                file_id = file.id,
                error = %error,
                "recording a cluster fragment index outcome locally"
            );
        }
    }

    async fn record_local_index_failure(
        &self,
        file: &plurx_core::domain::MediaFile,
        video: plurx_core::transcode::CopyVideoOptions,
        failure: &crate::fragindex::IndexFailure,
        max_attempts: u32,
    ) {
        let identity = crate::fragindex::identity_for(file, video);
        if let Err(error) = self
            .store
            .record_fragment_index_typed_outcome(
                file.id,
                &identity,
                failure.code,
                failure.transient_allowlisted,
                &failure.reason,
                u32::try_from(failure.rows).unwrap_or(u32::MAX),
                &failure.diagnostic,
                max_attempts,
            )
            .await
        {
            tracing::warn!(
                file_id = file.id,
                error = %error,
                "recording a typed cluster fragment-index outcome locally"
            );
        }
    }

    /// One fragment-index job, constructed outside the drain's polling frame.
    ///
    /// The job carries the copy ride-along, source proof and artifact build.
    /// Built inline, unoptimized builds laid its state out in the drain's and
    /// the queue worker's stack frames (about 0.8 MiB each), and the cluster
    /// daemon contracts overflowed a 2 MiB worker stack at startup. Boxing it
    /// keeps the drain the size of its own loop, as the HLS segment path
    /// does for its rare resurrection branch.
    #[inline(never)]
    fn cluster_fragment_index_job<'a>(
        self: Arc<Self>,
        transcode: Arc<TranscodeManager>,
        job: plurx_core::store::ClusterFragmentIndexJob,
        worker: ClusterFragmentIndexWorker,
        fence: crate::background_jobs::JobFence,
        admission: &'a Arc<crate::fragment_admission::FragmentAdmission>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
        Box::pin(self.run_cluster_fragment_index_job(transcode, job, worker, fence, admission))
    }

    async fn settle_fragment_delivery(
        &self,
        fence: &crate::background_jobs::JobFence,
        job: &plurx_core::store::ClusterFragmentIndexJob,
        waiting_code: &str,
        next: fragment_delivery::AfterRepair,
        retry_at_ms: i64,
    ) -> bool {
        match next {
            fragment_delivery::AfterRepair::Wait { until_ms } => {
                self.yield_fragment_index_job(fence, job, waiting_code, until_ms)
                    .await
            }
            fragment_delivery::AfterRepair::Charge { code } => {
                self.fail_fragment_index_job(fence, job, code, true, retry_at_ms)
                    .await
            }
        }
    }

    async fn run_cluster_fragment_index_job(
        self: Arc<Self>,
        transcode: Arc<TranscodeManager>,
        job: plurx_core::store::ClusterFragmentIndexJob,
        worker: ClusterFragmentIndexWorker,
        fence: crate::background_jobs::JobFence,
        admission: &Arc<crate::fragment_admission::FragmentAdmission>,
    ) -> bool {
        const LOCAL_REFUSAL_MS: i64 = 30_000;
        /// Hard background I/O budget. HEVC copy proof hashes the full source;
        /// other consumers still sample. Large/slow files may exhaust this
        /// budget and remain unverified, with bounded charged retries.
        const ATTEST_TIMEOUT: Duration = Duration::from_secs(10 * 60);

        let _progress = self.start_analysis_progress(
            (&job.cache_key, &job.target_node_id),
            job.file_id,
            "fragment_index",
            "verifying",
            job.source_size.max(0) as u64,
            0,
        );
        if let Some(token) = fence.snapshot().await {
            _progress.attach_attempt(&token);
        }
        let node_id = self.coordinator.node_id().to_owned();
        let lost = fence.loss_token();
        let retry_identity = format!("{}:{}", job.cache_key, job.target_node_id);
        let retry_ms = worker
            .retry_policy
            .backoff_ms(&retry_identity, job.attempts.max(1));
        let published = self
            .store
            .cluster_fragment_index_artifact(&job.cache_key)
            .await
            .ok()
            .flatten();
        if self
            .settle_superseded_fragment_index_job(&fence, &job, published.as_ref())
            .await
        {
            return false;
        }
        if let Some(artifact) = &published {
            let hydrated = tokio::select! {
                result = crate::fragment_index_cluster::hydrate_for_job(self.store.as_ref(), self.peer_calls.as_ref(), self.directory.as_ref(),
                    &node_id, &worker.cache_root, artifact) => match result {
                        Ok(index) => index.is_some(),
                        Err(error) => {
                            tracing::warn!(cache_key = job.cache_key, %error, "fragment-index copy failed on this node");
                            // A build goes on to read the source instead.
                            if !job.target_node_id.is_empty() {
                                let now = clock_ms();
                                self.settle_fragment_delivery(&fence, &job, "artifact_delivery_failed",
                                    fragment_delivery::after_own_failure(job.fence, job.created_at_ms, now),
                                    // A node back after days away still gets over an hour.
                                    now.saturating_add(fragment_delivery::OWN_FAILURE_POLL_MS)).await;
                                return false;
                            }
                            false
                        }
                    },
                () = lost.cancelled() => false,
            };
            if hydrated {
                return self
                    .publish_fragment_index_job(&fence, &job, "hydrate", artifact.clone(), retry_ms)
                    .await;
            }
        }
        if !job.target_node_id.is_empty() {
            let now = clock_ms();
            // Hydration never silently becomes another full-file build on
            // the receiving node. A source-readable worker owns one canonical
            // repair, while this delivery yields its local/global permits.
            if published.is_some() {
                use plurx_core::store::background_jobs::{
                    EnqueueFragmentJob, EnqueueOutcome, JobState,
                };
                let repair = self
                    .store
                    .enqueue_fragment_job(EnqueueFragmentJob {
                        job: plurx_core::store::NewClusterFragmentIndexJob {
                            cache_key: job.cache_key.clone(),
                            file_id: job.file_id,
                            source_size: job.source_size,
                            source_mtime: job.source_mtime,
                            source_sha256: job.source_sha256.clone(),
                            pipeline_sha256: job.pipeline_sha256.clone(),
                            priority: job.priority.clone(),
                            trigger: "background".into(),
                            target_node_id: String::new(),
                            not_before_ms: now,
                            created_at_ms: now,
                        },
                        analysis_request: None,
                        repair: true,
                        now_ms: now,
                    })
                    .await;
                let repair = match repair {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        tracing::debug!(%error, "fragment repair admission unavailable");
                        EnqueueOutcome::QueueFull
                    }
                };
                let prior = match &repair {
                    EnqueueOutcome::Existing { job_id, .. } => self
                        .store
                        .background_job(job_id)
                        .await
                        .map(|row| row.map(|job| job.state))
                        // An unreadable repair is taken as still running.
                        .unwrap_or(Some(JobState::Running)),
                    _ => None,
                };
                self.settle_fragment_delivery(
                    &fence,
                    &job,
                    "awaiting_artifact_repair",
                    fragment_delivery::after_repair(&repair, prior, job.created_at_ms, now),
                    now.saturating_add(retry_ms),
                )
                .await;
                return false;
            }
            self.fail_fragment_index_job(
                &fence,
                &job,
                "artifact_unavailable",
                true,
                now.saturating_add(retry_ms),
            )
            .await;
            return false;
        }

        let file = match classify_fragment_source_read(
            self.store.get_file(job.file_id).await,
            job.source_size,
            job.source_mtime,
        ) {
            Ok(file) => file,
            Err(failure) => {
                let now = clock_ms();
                let (code, retryable) = match failure {
                    FragmentSourceReadFailure::Stale => ("source_superseded", false),
                    FragmentSourceReadFailure::Transient => ("source_catalog_read_failed", true),
                };
                self.fail_fragment_index_job(
                    &fence,
                    &job,
                    code,
                    retryable,
                    now.saturating_add(retry_ms),
                )
                .await;
                return false;
            }
        };
        self.set_analysis_progress_totals(
            &job.cache_key,
            &job.target_node_id,
            file.size.max(0) as u64,
            file.duration_ms.unwrap_or_default(),
        );
        let videos = match fragment_index_video_identities(
            self.store.as_ref(),
            &file,
            worker.have_dovi,
            worker.convert_dolby_vision,
        )
        .await
        {
            Ok(videos) => videos,
            Err(error) => {
                tracing::warn!(file_id = file.id, %error, "reading probe for claimed fragment index");

                let now = clock_ms();
                self.fail_fragment_index_job(
                    &fence,
                    &job,
                    "source_catalog_read_failed",
                    true,
                    now.saturating_add(retry_ms),
                )
                .await;
                return false;
            }
        };
        let object_version = match crate::fragment_index_cluster::inspect_copy_source(&file).await {
            Ok(version) => version,
            Err(error) => {
                tracing::debug!(file_id = file.id, %error, "claimed index source is not local");

                let now = clock_ms();
                if job.target_node_id.is_empty() {
                    self.remember_fragment_index_refusal(
                        &job.cache_key,
                        now.saturating_add(LOCAL_REFUSAL_MS),
                    )
                    .await;
                    self.yield_fragment_index_job(&fence, &job, "node_local_refusal", now)
                        .await;
                } else {
                    self.fail_fragment_index_job(
                        &fence,
                        &job,
                        "source_unavailable",
                        true,
                        now.saturating_add(retry_ms),
                    )
                    .await;
                }
                return false;
            }
        };
        // The hasher and the builder are often different nodes. A peer's
        // digest is reused only when it is the one this job was queued for.
        let memo = crate::peer_attestation::copy_source_memo(
            self.store.as_ref(),
            &node_id,
            &file,
            &object_version,
            Some(&job.source_sha256),
        )
        .await
        .ok()
        .flatten();
        // See the analysis path: the verify stage is denominated in the
        // sample it reads, and the build below restores the file's own size.
        self.set_analysis_progress_totals(
            &job.cache_key,
            &job.target_node_id,
            crate::fragment_index_cluster::copy_attestation_read_bytes(&file),
            file.duration_ms.unwrap_or_default(),
        );
        let report_progress = |bytes: u64| {
            self.update_analysis_progress(
                &job.cache_key,
                &job.target_node_id,
                "verifying",
                bytes,
                0,
                0,
            );
        };
        let hash_cancel = lost.child_token();
        let hash_pacing = crate::background_jobs::SourcePacingClock::default();
        let hashing = hash_pacing.scope(plurx_core::process::bounded::cancellable(
            hash_cancel.clone(),
            crate::fragment_index_cluster::attest_copy_source_persistent(
                &node_id,
                &file,
                memo.as_ref(),
                &report_progress,
                self.source_checkpoint_dir.as_deref(),
                &fence,
            ),
        ));
        tokio::pin!(hashing);
        let attestation = tokio::select! {
            result = &mut hashing => Some(result.map_err(AttestationFailure::Refused)),
            () = self.wait_for_fragment_worker_stop(
                transcode.as_ref(), admission,
                &lost,
            ) => { hash_cancel.cancel(); let _=hashing.await; None },
            () = self.wait_for_background_source_stop(&fence, &lost) => {
                hash_cancel.cancel(); let _=hashing.await; None
            },
            () = hash_pacing.deadline(ATTEST_TIMEOUT) => {
                hash_cancel.cancel(); let _=hashing.await;
                Some(Err(AttestationFailure::TimedOut))
            }
        };
        let Some(attestation) = attestation else {
            let now = clock_ms();
            self.yield_fragment_index_job(
                &fence,
                &job,
                "node_local_refusal",
                now.saturating_add(retry_ms),
            )
            .await;
            return false;
        };
        let attested = match attestation {
            Ok(attested) if attested.observation.source_sha256 == job.source_sha256 => attested,
            outcome => {
                // A ten-minute read of a 64 MiB sample is a mount that stopped
                // answering; a digest that does not match is the source
                // changing. The queue shows this code, so it has to be the
                // right one.
                let code = attestation_failure_code(&outcome);
                let timed_out = matches!(outcome, Err(AttestationFailure::TimedOut));
                if let Err(AttestationFailure::Refused(reason)) = &outcome {
                    // The code is the durable answer; this is the sentence
                    // that says which of the identity checks refused, which
                    // the row has nowhere to keep.
                    tracing::debug!(
                        cache_key = %job.cache_key,
                        %reason,
                        "fragment-index source attestation refused"
                    );
                }

                let now = clock_ms();
                if job.target_node_id.is_empty() {
                    // An untargeted job is yielded back to the cluster rather
                    // than failed, so its code has nowhere durable to go. A
                    // refusal earns a bounded local exclusion: this node has
                    // proved it cannot serve that source. A timeout has proved
                    // nothing of the kind — the mount was unreachable for ten
                    // minutes, which is a condition and not a verdict, and
                    // excluding the key for a day would keep the node off its
                    // own files long after the storage recovered.
                    if timed_out {
                        tracing::warn!(
                            cache_key = %job.cache_key,
                            "fragment-index source attestation timed out; yielding without excluding this node"
                        );
                    } else {
                        self.remember_fragment_index_refusal(
                            &job.cache_key,
                            now.saturating_add(LOCAL_REFUSAL_MS),
                        )
                        .await;
                    }
                    self.yield_fragment_index_job(
                        &fence,
                        &job,
                        // The yielded attempt records this code, so the jobs
                        // page can tell a refusal from a timed-out mount.
                        code,
                        if timed_out {
                            now.saturating_add(retry_ms)
                        } else {
                            now
                        },
                    )
                    .await;
                } else {
                    self.fail_fragment_index_job(
                        &fence,
                        &job,
                        code,
                        true,
                        now.saturating_add(retry_ms),
                    )
                    .await;
                }
                return false;
            }
        };
        // Lost work: this fresh source attestation is required for another
        // node to use the index being built from it.
        crate::store_result::observe(
            crate::store_result::Operation::RecordFragmentIndexSource,
            crate::store_result::Discard::LostWork,
            self.store
                .record_fragment_index_source(&attested.observation)
                .await,
        );
        // Recheck after source attestation: local capabilities may change
        // after preflight. Another worker may still implement this identity.
        let Some(video) = videos.iter().copied().find(|video| {
            crate::fragment_index_cluster::pipeline_digest(&file, &worker.engine_sha256, *video)
                == job.pipeline_sha256
        }) else {
            let now = clock_ms();
            self.remember_fragment_index_refusal(
                &job.cache_key,
                now.saturating_add(LOCAL_REFUSAL_MS),
            )
            .await;
            self.yield_fragment_index_job(&fence, &job, "node_local_refusal", now)
                .await;
            return false;
        };

        // Shared read (§5.5, co-claim): the file's other identities whose
        // builds are queued for this same attested source are built by this
        // pass, from this one read, under the lead's claim and its single
        // source reservation. While the lead runs, the store lets no other
        // process claim them. Each is claimed and published under a fence of
        // its own once the read is over.
        let siblings = self
            .queued_sibling_builds(&job, &file, &videos, &worker, &node_id)
            .await;
        let copy_ride = self
            .pass_may_ride(&file, video, &attested, &fence, &node_id)
            .await;
        let mut pass_videos = vec![video];
        pass_videos.extend(siblings.iter().map(|(_, video)| *video));
        let reporter = self.index_pass_reporter(&job.cache_key, &job.target_node_id);
        if pass_videos.len() > 1 {
            // The lead's row is the pass's row: it reads once for all of them.
            self.set_analysis_shared_read(&job.cache_key, &job.target_node_id, pass_videos.len());
        }
        let report_progress = move |progress: &crate::fragindex::PassProgress| reporter(progress);
        // Asked per job: the switch, the self-test and the filesystem, now.
        let ride_along = crate::subtitle_ride_along::RideAlongGate::open(
            Arc::clone(&self.store),
            transcode.runtime_cache_dir(),
        )
        .await;
        let cancel = lost.child_token();
        // The lead's last attempt on this node, if it ran out of budget, says
        // how long this node needs for this file (`index_file_budget`).
        let previous = match self
            .store
            .fragment_index_outcome(file.id, &crate::fragindex::identity_for(&file, video))
            .await
        {
            Ok(previous) => previous,
            Err(error) => {
                tracing::debug!(file_id = file.id, %error, "reading the last index outcome");
                None
            }
        };
        let build = crate::source_probe::run_source_admitted_probe(
            transcode.as_ref(),
            admission,
            &cancel,
            &lost,
            None,
            &fence,
            || async {
                crate::fragment_index_cluster::source_still_matches(
                    &attested.handle,
                    &attested.observation,
                )
                .unwrap_or(false)
                    && crate::ffmpeg::fragment_index_engine_digest().await == worker.engine_sha256
            },
            async {
                Ok::<_, String>(
                    crate::fragindex::build_shared_from_attested_file_with_progress_and_store(
                        &file,
                        &attested.handle,
                        &attested.observation.object_version,
                        &pass_videos,
                        transcode.runtime_cache_dir(),
                        index_file_budget(file.duration_ms, file.size, previous.as_ref()),
                        report_progress,
                        ride_along.as_ref(),
                        &cancel,
                        Some(self.store.as_ref()),
                        copy_ride,
                    )
                    .await,
                )
            },
        );
        tokio::pin!(build);
        let (builds, preempted) = tokio::select! {
            built = &mut build => (built.ok(), cancel.is_cancelled() && !lost.is_cancelled()),
            () = self.wait_for_fragment_worker_stop(transcode.as_ref(), admission, &lost) => {
                cancel.cancel();
                let _ = build.await;
                (None, !lost.is_cancelled())
            }
        };
        if lost.is_cancelled() {
            return false;
        }
        if preempted {
            let now = clock_ms();
            self.yield_fragment_index_job(
                &fence,
                &job,
                "foreground_preempted",
                now.saturating_add(retry_ms),
            )
            .await;
            return false;
        }
        let Some(builds) = builds else {
            // The lease was lost mid-build. The row stays `running` until a
            // sweep reclaims it; writing an outcome on a claim we no longer
            // hold is exactly what the fence forbids.
            return false;
        };
        // Every outcome is a statement about the held source, including a
        // failure. If those bytes changed while ffmpeg was running, record
        // source movement instead of caching or retrying a diagnosis for the
        // retired object. The siblings were never claimed; they keep their
        // own turn.
        if !crate::fragment_index_cluster::source_still_matches(
            &attested.handle,
            &attested.observation,
        )
        .unwrap_or(false)
        {
            let now = clock_ms();
            self.fail_fragment_index_job(
                &fence,
                &job,
                "source_changed",
                false,
                now.saturating_add(retry_ms),
            )
            .await;
            return false;
        }
        let still_current = self
            .store
            .get_file(file.id)
            .await
            .ok()
            .flatten()
            .is_some_and(|current| current.size == file.size && current.mtime == file.mtime);
        if !still_current {
            let now = clock_ms();
            self.fail_fragment_index_job(
                &fence,
                &job,
                "source_superseded",
                false,
                now.saturating_add(retry_ms),
            )
            .await;
            return false;
        }
        let mut builds = builds;
        // Both freshness checks passed: the held source is the object the
        // pass read, and the catalog still describes it. The PGS tracks the
        // pass kept are a statement about exactly that source, whatever
        // happens to the index publications below. They travel with the
        // pass's first built output.
        if let Some(pending) = builds.iter_mut().find_map(|build| build.ride_along.take()) {
            // `true`: the `source_still_matches` refusal above has returned
            // already for a source that moved.
            self.settle_ride_along(&file, pending, true).await;
        }
        if let Some(pending) = builds.iter_mut().find_map(|build| build.dv_title.take()) {
            self.settle_dv_title(&file, pending).await;
        }
        if let Some(pending) = builds.first_mut().and_then(|build| build.copy_ride.take()) {
            self.settle_copy_ride(&file, &attested, &fence, &node_id, pending)
                .await;
        }
        let mut builds = builds.into_iter();
        let Some(lead) = builds.next() else {
            return false;
        };
        let built_siblings = siblings
            .into_iter()
            .zip(builds)
            .map(|((pipeline, video), build)| (pipeline, video, build.outcome))
            .collect::<Vec<_>>();
        if !built_siblings.is_empty() {
            self.mark_failed_shared_identity(
                &file,
                &job.source_sha256,
                &job.pipeline_sha256,
                &lead.outcome,
            )
            .await;
            for (pipeline, _, outcome) in &built_siblings {
                self.mark_failed_shared_identity(&file, &job.source_sha256, pipeline, outcome)
                    .await;
            }
        }
        // The first sibling is claimed before the lead settles, and each next
        // one before the one before it does: a build of this file is always
        // running until the last is published, so no other node is let in to
        // read the file again for an index already built here.
        let mut siblings = SiblingPublication {
            lead: &job,
            worker: &worker,
            admission,
            file: &file,
            attested: &attested,
            node_id: &node_id,
            excluded: self.excluded_fragment_keys().await,
            built: built_siblings
                .into_iter()
                .filter(|(_, _, outcome)| !failed_as_a_pass(outcome))
                .collect(),
        };
        let first = self
            .claim_next_sibling(transcode.as_ref(), &mut siblings, &fence)
            .await;
        let completed = self
            .settle_cluster_fragment_index_outcome(
                transcode.as_ref(),
                &job,
                &worker,
                &fence,
                admission,
                &file,
                video,
                &attested,
                published,
                retry_ms,
                lead.outcome,
            )
            .await;
        self.publish_sibling_builds(transcode.as_ref(), siblings, first)
            .await;
        completed
    }

    /// The queued builds of the lead's other identities for this same attested
    /// source, by pipeline, and the identity each builds (§5.5). Identities
    /// marked by an earlier failed shared read are left to run alone, and a
    /// marked lead shares nothing. Nothing is claimed here.
    async fn queued_sibling_builds(
        &self,
        lead: &plurx_core::store::ClusterFragmentIndexJob,
        file: &MediaFile,
        videos: &[plurx_core::transcode::CopyVideoOptions],
        worker: &ClusterFragmentIndexWorker,
        node_id: &str,
    ) -> Vec<(String, plurx_core::transcode::CopyVideoOptions)> {
        let marked = self.shared_pass_marked(file, &lead.source_sha256).await;
        if marked.contains(&lead.pipeline_sha256) {
            return Vec::new();
        }
        let mut by_pipeline = HashMap::new();
        for video in videos {
            let pipeline =
                crate::fragment_index_cluster::pipeline_digest(file, &worker.engine_sha256, *video);
            if pipeline != lead.pipeline_sha256 && !marked.contains(&pipeline) {
                by_pipeline.insert(pipeline, *video);
            }
        }
        if by_pipeline.is_empty() {
            return Vec::new();
        }
        let pipelines = by_pipeline.keys().cloned().collect::<Vec<_>>();
        let excluded = self.excluded_fragment_keys().await;
        match crate::background_jobs::fragment_siblings(
            Arc::clone(&self.store),
            Arc::clone(&self.job_authority),
            node_id,
            lead,
            &pipelines,
            &excluded,
            &worker.pipeline(),
            false,
        )
        .await
        {
            Ok(queued) => queued
                .into_iter()
                .filter_map(|(job, _)| {
                    by_pipeline
                        .get(&job.pipeline_sha256)
                        .map(|video| (job.pipeline_sha256, *video))
                })
                .collect(),
            Err(error) => {
                tracing::debug!(%error, "looking for sibling fragment builds");
                Vec::new()
            }
        }
    }

    /// Claim the next sibling the pass built an index for, under a fence of
    /// its own. One that is no longer queued is left to whoever settled it.
    ///
    /// `running` is the build this pass still has to settle. Its read is over,
    /// so once the next one is claimed it gives its source reader back: the
    /// two never keep the reader a viewer's work is owed while they publish.
    async fn claim_next_sibling(
        &self,
        transcode: &TranscodeManager,
        siblings: &mut SiblingPublication<'_>,
        running: &crate::background_jobs::JobFence,
    ) -> Option<ClaimedSibling> {
        while let Some((pipeline, video, outcome)) = siblings.built.pop_front() {
            // A foreground viewer arrived: the rest keep their own turn.
            if !transcode.fragment_worker_idle(siblings.admission) {
                siblings.built.clear();
                return None;
            }
            match crate::background_jobs::fragment_siblings(
                Arc::clone(&self.store),
                Arc::clone(&self.job_authority),
                siblings.node_id,
                siblings.lead,
                std::slice::from_ref(&pipeline),
                &siblings.excluded,
                &siblings.worker.pipeline(),
                true,
            )
            .await
            {
                Ok(claimed) => {
                    if let Some((job, Some(active))) = claimed.into_iter().next() {
                        // Unacknowledged, the reader goes back when `running`
                        // settles.
                        if let Err(error) = running.pause_source().await {
                            tracing::debug!(%error, "giving back a finished read's source reader");
                        }
                        return Some(ClaimedSibling {
                            job,
                            active,
                            video,
                            outcome,
                        });
                    }
                }
                Err(error) => {
                    tracing::debug!(%error, "claiming a sibling fragment build for publication");
                }
            }
        }
        None
    }

    /// Publish the indexes a lead's pass built for its siblings, settling each
    /// exactly as a pass of its own would have. One whose pass failed for
    /// reasons of the pass (a process failure or anything transient) was never
    /// claimed: it stays queued and uncharged, to build on its own turn.
    async fn publish_sibling_builds(
        &self,
        transcode: &TranscodeManager,
        mut siblings: SiblingPublication<'_>,
        first: Option<ClaimedSibling>,
    ) {
        let mut published = 0_usize;
        let mut next = first;
        while let Some(ClaimedSibling {
            job,
            active,
            video,
            outcome,
        }) = next
        {
            let fence = active.fence();
            next = self
                .claim_next_sibling(transcode, &mut siblings, &fence)
                .await;
            let SiblingPublication {
                worker,
                admission,
                file,
                attested,
                ..
            } = siblings;
            let retry_ms = worker.retry_policy.backoff_ms(
                &format!("{}:{}", job.cache_key, job.target_node_id),
                job.attempts.max(1),
            );
            // The same two facts the lead's publication rested on, asked
            // again: time has passed since the pass ended.
            let artifact = self
                .store
                .cluster_fragment_index_artifact(&job.cache_key)
                .await
                .ok()
                .flatten();
            let still_current = self
                .store
                .get_file(file.id)
                .await
                .ok()
                .flatten()
                .is_some_and(|current| current.size == file.size && current.mtime == file.mtime);
            if !still_current
                || !crate::fragment_index_cluster::source_still_matches(
                    &attested.handle,
                    &attested.observation,
                )
                .unwrap_or(false)
            {
                self.yield_fragment_index_job(&fence, &job, "source_changed", clock_ms())
                    .await;
            } else if self
                .settle_superseded_fragment_index_job(&fence, &job, artifact.as_ref())
                .await
            {
                // Settled: a newer generation serves this identity.
            } else if self
                .settle_cluster_fragment_index_outcome(
                    transcode, &job, worker, &fence, admission, file, video, attested, artifact,
                    retry_ms, outcome,
                )
                .await
            {
                published += 1;
            }
            active.finish().await;
        }
        if published > 0 {
            tracing::info!(
                file_id = siblings.file.id,
                identities = published,
                "published sibling fragment indexes built from the lead's read"
            );
        }
    }

    async fn excluded_fragment_keys(&self) -> Vec<String> {
        let now = clock_ms();
        let mut refusals = self.fragment_index_refusals.lock().await;
        refusals.retain(|_, retry_at| *retry_at > now);
        refusals.keys().cloned().collect()
    }

    /// The pipelines of this file and source whose shared read failed (§5.6).
    async fn shared_pass_marked(
        &self,
        file: &MediaFile,
        source_sha256: &str,
    ) -> std::collections::HashSet<String> {
        let now = clock_ms();
        let prefix = format!("{}:{}:{}:{source_sha256}:", file.id, file.size, file.mtime);
        let mut marks = self.shared_pass_marks.lock().await;
        marks.retain(|_, until| *until > now);
        marks
            .keys()
            .filter_map(|key| key.strip_prefix(&prefix).map(str::to_owned))
            .collect()
    }

    /// §5.6: an identity whose shared pass ended in a process failure or ran
    /// out of budget builds alone next time. Transient failures and the
    /// identity's own refusals say nothing about sharing, and leave no mark. Keyed by file, source
    /// digest and pipeline, so a replaced source or a new engine starts clean.
    async fn mark_failed_shared_identity(
        &self,
        file: &MediaFile,
        source_sha256: &str,
        pipeline_sha256: &str,
        outcome: &crate::fragindex::IndexOutcome,
    ) {
        const MARK_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
        const MAX_MARKS: usize = 4_096;
        if !failed_as_a_shared_pass(outcome) {
            return;
        }
        let now = clock_ms();
        let mut marks = self.shared_pass_marks.lock().await;
        marks.retain(|_, until| *until > now);
        if marks.len() >= MAX_MARKS {
            if let Some(oldest) = marks
                .iter()
                .min_by_key(|(_, until)| **until)
                .map(|(key, _)| key.clone())
            {
                marks.remove(&oldest);
            }
        }
        tracing::info!(
            file_id = file.id,
            pipeline = pipeline_sha256,
            "this identity failed a shared read; it builds alone until the mark expires"
        );
        marks.insert(
            format!(
                "{}:{}:{}:{source_sha256}:{pipeline_sha256}",
                file.id, file.size, file.mtime
            ),
            now.saturating_add(MARK_MS),
        );
    }

    /// One identity's index from a cluster pass, settled under that job's
    /// own fence: recorded, encoded, installed and published — or failed,
    /// exactly as a pass of its own would have settled it.
    #[allow(clippy::too_many_arguments)]
    async fn settle_cluster_fragment_index_outcome(
        &self,
        transcode: &TranscodeManager,
        job: &plurx_core::store::ClusterFragmentIndexJob,
        worker: &ClusterFragmentIndexWorker,
        fence: &crate::background_jobs::JobFence,
        admission: &crate::fragment_admission::FragmentAdmission,
        file: &MediaFile,
        video: plurx_core::transcode::CopyVideoOptions,
        attested: &crate::fragment_index_cluster::AttestedSource,
        published: Option<ClusterFragmentIndexArtifact>,
        retry_ms: i64,
        outcome: crate::fragindex::IndexOutcome,
    ) -> bool {
        let lost = fence.loss_token();
        let node_id = self.coordinator.node_id().to_owned();
        let mut index = match outcome {
            crate::fragindex::IndexOutcome::Built(index) => index,
            // The node-local row is recorded here too, so a clustered node's
            // own operator surface and its background pass both know what this
            // worker found out.
            //
            crate::fragindex::IndexOutcome::Unsupported(reason) => {
                tracing::warn!(file_id = file.id, %reason, "cluster fragment index unsupported");
                self.record_local_index_refusal(
                    file,
                    video,
                    plurx_core::segplan::IndexRefusal::Unsupported,
                    &reason,
                )
                .await;

                let now = clock_ms();
                self.fail_fragment_index_job(
                    fence,
                    job,
                    "unsupported",
                    false,
                    now.saturating_add(retry_ms),
                )
                .await;
                return false;
            }
            crate::fragindex::IndexOutcome::Failed(failure) => {
                tracing::warn!(
                    file_id = file.id,
                    code = failure.code.as_str(),
                    rows = failure.rows,
                    reason = %failure.reason,
                    "cluster fragment index failed"
                );
                self.record_local_index_failure(
                    file,
                    video,
                    &failure,
                    worker.retry_policy.max_attempts,
                )
                .await;

                let code = failure.code.as_str().to_owned();
                let written = fence
                    .fail_fragment(
                        failure.code,
                        failure.transient_allowlisted,
                        failure.diagnostic,
                    )
                    .await;
                self.record_job_outcome(job, "fail", &code, written);
                return false;
            }
        };
        self.update_analysis_progress(
            &job.cache_key,
            &job.target_node_id,
            "persisting",
            file.size.max(0) as u64,
            file.duration_ms.unwrap_or_default(),
            index.rows.len(),
        );
        if let Some(proof) = index.promotion.hevc_configuration.as_mut() {
            proof.source_node_id = node_id.clone();
            proof.source_object_version = crate::fragment_index_cluster::local_object_version(
                &attested.observation.object_version,
            )
            .to_owned();
            proof.source_sha256 = Some(attested.observation.source_sha256.clone());
        }
        let blob = match encode_cluster_fragment_index_blob(
            &index,
            &job.source_sha256,
            &job.pipeline_sha256,
        ) {
            Ok(blob) => blob,
            Err(error) => {
                tracing::warn!(file_id = file.id, %error, "encoding cluster fragment index");

                let now = clock_ms();
                self.fail_fragment_index_job(
                    fence,
                    job,
                    "encode_failed",
                    false,
                    now.saturating_add(retry_ms),
                )
                .await;
                return false;
            }
        };
        let built_at_ms = clock_ms();
        let artifact = ClusterFragmentIndexArtifact {
            cache_key: job.cache_key.clone(),
            file_id: job.file_id,
            source_size: job.source_size,
            source_mtime: job.source_mtime,
            source_sha256: job.source_sha256.clone(),
            pipeline_sha256: job.pipeline_sha256.clone(),
            blob_sha256: cluster_fragment_index_blob_sha256(&blob),
            bytes: i64::try_from(blob.len()).unwrap_or(i64::MAX),
            built_by_node_id: node_id.clone(),
            built_at_ms,
        };
        // Rebuilding missing bytes preserves the immutable generation's original
        // provenance. A different byte digest remains a publication conflict.
        let artifact = match published {
            Some(original)
                if original.blob_sha256 == artifact.blob_sha256
                    && original.bytes == artifact.bytes =>
            {
                original
            }
            _ => artifact,
        };
        if lost.is_cancelled()
            || !transcode.fragment_worker_idle(admission)
            || !crate::ffmpeg::fragment_index_engine_is_current().await
        {
            let now = clock_ms();
            self.yield_fragment_index_job(
                fence,
                job,
                "foreground_preempted",
                now.saturating_add(retry_ms),
            )
            .await;
            return false;
        }
        let Some(index_path) =
            crate::fragment_index_cluster::cache_path(&worker.cache_root, &artifact.cache_key)
        else {
            self.fail_fragment_index_job(fence, job, "invalid_cache_key", false, clock_ms())
                .await;
            return false;
        };
        let _index_publication_pin = match crate::playback_cache::pin(&index_path) {
            Ok(pin) => pin,
            Err(_) => {
                self.yield_fragment_index_job(
                    fence,
                    job,
                    "cache_maintenance",
                    clock_ms().saturating_add(retry_ms),
                )
                .await;
                return false;
            }
        };
        if let Err(error) =
            crate::fragment_index_cluster::install_local_blob(&worker.cache_root, &artifact, &blob)
                .await
        {
            tracing::warn!(file_id = file.id, %error, "publishing local fragment-index blob");

            let now = clock_ms();
            self.fail_fragment_index_job(
                fence,
                job,
                "local_publish_failed",
                true,
                now.saturating_add(retry_ms),
            )
            .await;
            return false;
        }
        if lost.is_cancelled()
            || !transcode.fragment_worker_idle(admission)
            || !crate::ffmpeg::fragment_index_engine_is_current().await
        {
            let now = clock_ms();
            self.yield_fragment_index_job(
                fence,
                job,
                "foreground_preempted",
                now.saturating_add(retry_ms),
            )
            .await;
            return false;
        }
        let completed = self
            .publish_fragment_index_job(fence, job, "complete", artifact, retry_ms)
            .await;
        if completed {
            if let Err(error) = self.store.put_fragment_index(file.id, &index).await {
                tracing::warn!(file_id = file.id, %error, "installing built fragment index");
            }
            self.analysis_metrics
                .publication("fragment_index", job.priority == "forced");
        }
        completed
    }

    /// The preparation lanes the settings open: the speculative discovery
    /// schedule and the `vod.output_preparation` Developer switch.
    #[cfg(test)]
    pub(crate) async fn preparation_lanes(&self) -> crate::background_jobs::PreparationLanes {
        read_preparation_lanes(&self.applied).await.0
    }

    /// The output switch as the Store holds it, for the drain that cancels
    /// what it no longer admits; `None` (no drain this time) when unreadable.
    async fn output_preparation_for_drain(&self) -> Option<crate::vodserve::OutputPreparation> {
        match self.store.get_setting(keys::VOD_OUTPUT_PREPARATION).await {
            Ok(value) => Some(crate::vodserve::OutputPreparation::parse(value.as_deref())),
            Err(error) => {
                tracing::debug!(%error, "output preparation switch unreadable; drain skipped");
                None
            }
        }
    }

    /// The preparation lane's minute drain: cancel the queued rows the
    /// Store's settings no longer admit, the output switch's disabled kinds
    /// and outputs the retained-output budget can never hold. Never the
    /// view's settings: the drain cancels work, and a view that has not
    /// applied an enable yet would cancel what the operator just asked for.
    pub(crate) async fn drain_output_preparation_from_store(&self) -> usize {
        let disabled = match self.output_preparation_for_drain().await {
            Some(mode) => self.drain_disabled_output_preparation(mode).await,
            None => 0,
        };
        let oversized = match self.store.get_setting(keys::CACHE_MAX_GB).await {
            // The budget exactly as a VOD start reads it to refuse such a copy.
            // No budget (the cache is off, or the value is unusable) is not a
            // zero budget: claims pause and the rows wait, as they would for
            // the claim loop, rather than being cancelled wholesale.
            Ok(value) => match crate::cachekeep::cache_budget(value.as_deref()) {
                Some(budget) => {
                    self.drain_unpublishable_copy_preparation(budget).await
                        + self.drain_unpublishable_encoded_preparation(budget).await
                }
                None => 0,
            },
            Err(error) => {
                tracing::debug!(%error, "output budget unreadable; oversized-output drain skipped");
                0
            }
        };
        disabled + oversized
    }

    /// Cancel queued copy preparations the retained-output budget can never
    /// admit, and those still asking for the former twice-the-source cap
    /// ([`crate::vodserve::retained::queued_copy_cap`]).
    ///
    /// No claim pass admits a row asking for more than the whole budget, so
    /// it waits, unclaimable, until its waiters expire. A row asking for
    /// more than its footprint is claimable only while little else is
    /// retained, and the next playback queues the same output beside it with
    /// its footprint. Enqueue refuses new
    /// ones; this retires the ones queued before that refusal existed, or
    /// before the operator lowered the budget. A guarded cancel, as the
    /// disabled-kind drain: a row claimed meanwhile goes to `cancelling` and
    /// its executor settles it. Bounded: eight pages of 32 rows per tick,
    /// resuming where the previous tick stopped and wrapping at the end.
    pub(crate) async fn drain_unpublishable_copy_preparation(&self, budget: u64) -> usize {
        use plurx_core::store::background_jobs::{
            CancelJob, JobKind, JobPayload, JobQuery, JobState,
        };
        const PAGE: usize = 32;
        const PAGES: usize = 8;
        let mut drained = 0;
        let mut after_id = self.oversized_copy_drain_cursor.lock().await.clone();
        let mut scanned_to_end = false;
        for _ in 0..PAGES {
            let page = match self
                .store
                .list_jobs(JobQuery {
                    node_id: None,
                    state: Some(JobState::Queued),
                    kind: Some(JobKind::CopyOutputPrepare),
                    after_id: after_id.take(),
                    limit: PAGE,
                })
                .await
            {
                Ok(page) => page,
                Err(error) => {
                    tracing::debug!(%error, "could not list queued copy preparation");
                    break;
                }
            };
            for job in page.jobs {
                let Ok(JobPayload::CopyOutputPrepare {
                    file_id,
                    source_size,
                    scratch_bytes,
                    intent,
                    ..
                }) = job.supported_payload()
                else {
                    continue;
                };
                // Only an encoded soundtrack needs the title's duration; a
                // row whose file cannot be read is judged by its source.
                let duration = match &intent.audio_delivery.action {
                    plurx_core::playback::audio::AudioAction::Encode { .. } => {
                        match self.store.get_file(file_id).await {
                            Ok(Some(file)) => Some(file.duration_ms),
                            _ => None,
                        }
                    }
                    _ => Some(None),
                };
                let current = match duration {
                    Some(duration_ms) => crate::vodserve::retained::copy_output_cap(
                        source_size,
                        duration_ms,
                        &intent.audio_delivery,
                    ),
                    None => crate::vodserve::retained::copy_preparation_footprint(source_size, 0),
                };
                let reason = match crate::vodserve::retained::queued_copy_cap(
                    scratch_bytes,
                    current,
                    duration.is_some(),
                    budget,
                ) {
                    crate::vodserve::retained::QueuedCopyCap::Keep => continue,
                    crate::vodserve::retained::QueuedCopyCap::Unpublishable => {
                        "copy_larger_than_output_budget"
                    }
                    crate::vodserve::retained::QueuedCopyCap::Superseded => "copy_cap_superseded",
                };
                match self
                    .store
                    .cancel_job(CancelJob {
                        job_id: job.id.clone(),
                        now_ms: clock_ms(),
                    })
                    .await
                {
                    Ok(Some(cancelled)) => {
                        drained += 1;
                        if reason == "copy_cap_superseded" {
                            crate::telemetry::record_superseded_copy_preparation_drained();
                        } else {
                            crate::telemetry::record_oversized_copy_preparation_drained();
                        }
                        tracing::info!(
                            job = %job.id,
                            source_size,
                            scratch_bytes,
                            current_cap = ?current,
                            budget,
                            state = ?cancelled.state,
                            reason,
                            "cancelled queued copy preparation"
                        );
                    }
                    Ok(None) => {}
                    Err(error) => {
                        tracing::debug!(job = %job.id, %error, "oversized copy drain failed")
                    }
                }
            }
            match page.next_after_id {
                Some(next) => after_id = Some(next),
                None => {
                    scanned_to_end = true;
                    break;
                }
            }
        }
        *self.oversized_copy_drain_cursor.lock().await =
            if scanned_to_end { None } else { after_id };
        drained
    }

    /// Cancel queued encoded preparations whose reservation the budget can
    /// never admit ([`crate::vodserve::retained::encoded_fits_output_budget`]),
    /// queued before enqueue refused them or before the budget was lowered.
    /// Bounded and resumed as the copy drain is.
    pub(crate) async fn drain_unpublishable_encoded_preparation(&self, budget: u64) -> usize {
        use plurx_core::store::background_jobs::{
            CancelJob, JobKind, JobPayload, JobQuery, JobState,
        };
        const PAGE: usize = 32;
        const PAGES: usize = 8;
        let mut drained = 0;
        let mut cursor = self.oversized_encoded_drain_cursor.lock().await;
        for _ in 0..PAGES {
            let page = match self
                .store
                .list_jobs(JobQuery {
                    node_id: None,
                    state: Some(JobState::Queued),
                    kind: Some(JobKind::EncodedOutputPrepare),
                    after_id: cursor.clone(),
                    limit: PAGE,
                })
                .await
            {
                Ok(page) => page,
                Err(error) => {
                    tracing::debug!(%error, "could not list queued encoded preparation");
                    break;
                }
            };
            for job in page.jobs {
                let Ok(JobPayload::EncodedOutputPrepare {
                    source_size,
                    scratch_bytes,
                    ..
                }) = job.supported_payload()
                else {
                    continue;
                };
                if u64::try_from(scratch_bytes).is_ok_and(|asked| asked <= budget)
                    && crate::vodserve::retained::encoded_fits_output_budget(source_size, budget)
                {
                    continue;
                }
                match self
                    .store
                    .cancel_job(CancelJob {
                        job_id: job.id.clone(),
                        now_ms: clock_ms(),
                    })
                    .await
                {
                    Ok(Some(cancelled)) => {
                        drained += 1;
                        crate::telemetry::record_oversized_encoded_preparation_drained();
                        tracing::info!(
                            job = %job.id,
                            source_size,
                            scratch_bytes,
                            budget,
                            state = ?cancelled.state,
                            reason = "encoded_larger_than_output_budget",
                            "cancelled queued encoded preparation"
                        );
                    }
                    Ok(None) => {}
                    Err(error) => {
                        tracing::debug!(job = %job.id, %error, "oversized encoded drain failed")
                    }
                }
            }
            *cursor = page.next_after_id;
            if cursor.is_none() {
                break;
            }
        }
        drained
    }

    /// `lanes` narrowed to what this node's job authority lets it execute.
    async fn executable_lanes(
        &self,
        lanes: crate::background_jobs::PreparationLanes,
    ) -> crate::background_jobs::PreparationLanes {
        use plurx_core::store::background_jobs::JobKind;
        let speculative = lanes.speculative
            && self
                .job_authority
                .may_execute_job(JobKind::TranscodePrepare)
                .await;
        let output = match lanes.output {
            crate::vodserve::OutputPreparation::Off => crate::vodserve::OutputPreparation::Off,
            mode => {
                let copy = self
                    .job_authority
                    .may_execute_job(JobKind::CopyOutputPrepare)
                    .await;
                let encoded = mode == crate::vodserve::OutputPreparation::CopyAndEncoded
                    && self
                        .job_authority
                        .may_execute_job(JobKind::EncodedOutputPrepare)
                        .await;
                match (copy, encoded) {
                    (true, true) => crate::vodserve::OutputPreparation::CopyAndEncoded,
                    (true, false) => crate::vodserve::OutputPreparation::Copy,
                    // An encoded-only authority is not a mode the switch has;
                    // claim nothing rather than invent one.
                    _ => crate::vodserve::OutputPreparation::Off,
                }
            }
        };
        crate::background_jobs::PreparationLanes {
            speculative,
            output,
        }
    }

    /// Cancel queued output-preparation rows the switch no longer admits.
    ///
    /// By cancelling, never by claiming: a claim needs target-node
    /// eligibility, scratch, and an admission permit, and a row the operator
    /// disabled may never satisfy them. `cancel_job` is one guarded update that
    /// takes a `queued` row straight to `cancelled`, so this runs on every
    /// node whatever the row's target, with nothing reserved. A row claimed
    /// concurrently goes to `cancelling` instead; its executor's heartbeat
    /// settles it with the cancel disposition, and if that executor is gone,
    /// store upkeep settles it at lease expiry. Bounded: 32 rows per kind per
    /// tick.
    pub(crate) async fn drain_disabled_output_preparation(
        &self,
        mode: crate::vodserve::OutputPreparation,
    ) -> usize {
        self.drain_disabled_output_preparation_with(mode, |_| std::future::ready(()))
            .await
    }

    /// [`Self::drain_disabled_output_preparation`] with a hook that runs
    /// between listing a queued row and cancelling it, so a test can claim
    /// the row in exactly that window. Production passes a no-op.
    pub(crate) async fn drain_disabled_output_preparation_with<F, Fut>(
        &self,
        mode: crate::vodserve::OutputPreparation,
        before_cancel: F,
    ) -> usize
    where
        F: Fn(String) -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        use plurx_core::store::background_jobs::{CancelJob, JobKind, JobQuery, JobState};
        const DRAIN_PER_KIND: usize = 32;
        let mut drained = 0;
        for kind in [JobKind::CopyOutputPrepare, JobKind::EncodedOutputPrepare] {
            if mode.job_kinds().contains(&kind) {
                continue;
            }
            let page = match self
                .store
                .list_jobs(JobQuery {
                    node_id: None,
                    state: Some(JobState::Queued),
                    kind: Some(kind),
                    after_id: None,
                    limit: DRAIN_PER_KIND,
                })
                .await
            {
                Ok(page) => page,
                Err(error) => {
                    tracing::debug!(%error, ?kind, "could not list disabled output preparation");
                    continue;
                }
            };
            for job in page.jobs {
                before_cancel(job.id.clone()).await;
                match self
                    .store
                    .cancel_job(CancelJob {
                        job_id: job.id.clone(),
                        now_ms: clock_ms(),
                    })
                    .await
                {
                    Ok(Some(cancelled)) => {
                        drained += 1;
                        crate::telemetry::record_output_preparation_drained(kind);
                        // `cancelled` when it was still queued; `cancelling`
                        // when a node claimed it after the list, in which case
                        // its executor (or store upkeep at lease expiry)
                        // settles it.
                        tracing::info!(
                            job = %job.id,
                            ?kind,
                            state = ?cancelled.state,
                            reason = "output_preparation_disabled",
                            "cancelled queued output preparation the output-preparation setting no longer admits"
                        );
                    }
                    // Another node cancelled it first, or it settled.
                    Ok(None) => {}
                    Err(error) => {
                        tracing::debug!(job = %job.id, %error, "output preparation drain failed")
                    }
                }
            }
        }
        drained
    }

    // Keep the large debug-build preparation future and its construction
    // temporary out of the caller's poll frame, including idle startup polls.
    #[inline(never)]
    fn work_pretranscode_queue(
        self: Arc<Self>,
        transcode: Arc<TranscodeManager>,
        lanes: crate::background_jobs::PreparationLanes,
    ) -> Pin<Box<impl Future<Output = ()> + Send>> {
        Box::pin(self.run_pretranscode_queue(transcode, lanes))
    }

    async fn run_pretranscode_queue(
        self: Arc<Self>,
        transcode: Arc<TranscodeManager>,
        lanes: crate::background_jobs::PreparationLanes,
    ) {
        let Some((root, node)) = transcode.cache_location() else {
            return;
        };
        const LOCAL_SWEEP_INTERVAL_MS: i64 = 15 * 60 * 1_000;
        let sweep_now = clock_ms();
        let previous = self
            .last_pretranscode_cache_sweep_ms
            .load(Ordering::Acquire);
        // The pre-transcode cache's own upkeep belongs to the speculative
        // lane: a node running only output preparation has no business
        // sweeping that cache. It runs before the pass guard, so a pass
        // waiting for the heavy lane does not hold it up.
        if lanes.speculative
            && sweep_now.saturating_sub(previous) >= LOCAL_SWEEP_INTERVAL_MS
            && self
                .last_pretranscode_cache_sweep_ms
                .compare_exchange(previous, sweep_now, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            // This runs even when the queue is empty. Every producer-enabled
            // node therefore maintains its own disk without multiplying work
            // on each scheduler tick.
            let sweep_started = std::time::Instant::now();
            tracing::info!(node, "pretranscode cachekeep sweep started");
            crate::cachekeep::sweep_with_readers(
                &self.store,
                root,
                node,
                transcode.cache_readers(),
                now(),
            )
            .await;
            tracing::info!(
                node,
                elapsed_ms = sweep_started.elapsed().as_millis() as u64,
                "pretranscode cachekeep sweep finished"
            );
        }
        if self.producing.swap(true, Ordering::Relaxed) {
            return;
        }
        let _running = ProducingGuard(Arc::clone(&self));
        let mut lanes = lanes;
        // One read: the speculative lane's ceiling and the output lanes'
        // retained budget are the same key under the same unset rule.
        let stored_budget = match self.store.get_setting(keys::CACHE_MAX_GB).await {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(%error, "preparation queue cannot read its cache budget");
                return;
            }
        };
        let budget = crate::cachekeep::cache_budget(stored_budget.as_deref());
        let cache_ceiling = budget.map_or(0, |bytes| i64::try_from(bytes).unwrap_or(i64::MAX));
        let output_budget = budget.unwrap_or(0);
        if budget.is_none() {
            return;
        }

        let mut deadline = std::time::Instant::now() + PRODUCE_WINDOW;
        let mut produced = 0_u64;
        let mut skipped = 0_u64;
        let mut reasons = std::collections::BTreeMap::<&'static str, u64>::new();
        self.pretranscode_refusals
            .lock()
            .await
            .retain(|_, retry_at| *retry_at > clock_ms());
        for index in 0..PRODUCE_MAX_PER_PASS {
            if self.stop_producing.load(Ordering::Relaxed) || std::time::Instant::now() >= deadline
            {
                break;
            }
            // The last title is over. Its label must go before a claim that
            // can wait for hours: Activity's Skip acts on whatever is shown.
            self.set_producing(None).await;
            // Activity's Skip for whatever this iteration claims.
            let title_skip = self.begin_producing_title();
            // Only foreground demand ends the pass here. Another background
            // job on the node does not: a queued output waits its turn behind
            // it, while speculative work, which takes only a free node, sits
            // this round out.
            if let Some(reason) = transcode.background_yield_reason() {
                *reasons.entry(reason).or_default() += 1;
                break;
            }
            let mut offered = lanes;
            if offered.speculative && !transcode.pretranscode_worker_idle() {
                *reasons.entry("speculative_node_busy").or_default() += 1;
                offered.speculative = false;
                if offered.is_empty() {
                    break;
                }
            }
            // `statvfs` is cheap enough to refresh after every title. Full
            // cache reconciliation stays on the cleanup schedule: doing its
            // database inventory and filesystem walk here would make an empty
            // queue tax every media-serving node once per scheduler tick.
            let global_remaining = match crate::playback_cache::lookup(root) {
                Some(budget) => match budget.available_bytes(root).await {
                    Ok(bytes) => i64::try_from(bytes).unwrap_or(i64::MAX),
                    Err(error) => {
                        tracing::warn!(%error, "playback cache capacity unavailable before queue claim");
                        *reasons.entry("cache_usage_unavailable").or_default() += 1;
                        break;
                    }
                },
                None => i64::MAX,
            };
            let remaining_budget = if offered.speculative {
                let used_bytes = match self.store.cache_bytes(node).await {
                    Ok(bytes) => bytes.max(0),
                    Err(error) => {
                        tracing::warn!(%error, "could not read durable cache usage before queue claim");
                        *reasons.entry("cache_usage_unavailable").or_default() += 1;
                        break;
                    }
                };
                cache_ceiling
                    .saturating_sub(used_bytes)
                    .min(global_remaining)
            } else {
                0
            };
            if offered.speculative && remaining_budget <= 0 {
                tracing::info!(
                    remaining_budget,
                    cache_ceiling,
                    "speculative worker stopped at cache budget"
                );
                *reasons.entry("cache_budget_full").or_default() += 1;
                // Output preparation also draws from global_remaining below;
                // no lane can advertise the same bytes independently.
                lanes.speculative = false;
                offered.speculative = false;
                if lanes.is_empty() {
                    break;
                }
            }
            let output_remaining =
                i64::try_from(transcode.retained_output_remaining(output_budget))
                    .unwrap_or(i64::MAX)
                    .min(global_remaining);
            let capabilities = transcode.pretranscode_capabilities();
            // Requirements carry the estimated complete artifact plus 64 MiB
            // generation headroom. Each lane advertises only the lesser of
            // physical scratch and its own durable remainder, so a claim whose
            // expected publication is already known not to fit never starts.
            if capabilities.scratch_bytes == 0 {
                tracing::warn!(
                    decoders = ?capabilities.decoders,
                    scratch_bytes = capabilities.scratch_bytes,
                    "speculative worker has no proved decoder inventory or cache scratch"
                );
                *reasons.entry("unproved_capability_or_scratch").or_default() += 1;
                break;
            }
            let now_unix_ms = clock_ms();
            let excluded_job_ids = {
                let mut refusals = self.pretranscode_refusals.lock().await;
                refusals.retain(|_, retry_at| *retry_at > now_unix_ms);
                refusals
                    .keys()
                    .take(MAX_PRETRANSCODE_REFUSALS)
                    .cloned()
                    .collect::<Vec<_>>()
            };
            let allowed = offered.kinds();
            let mut pass = crate::background_jobs::PreparationPass::default();
            let give_up = pass.give_up.clone();
            let waiting = Arc::clone(&pass.waiting);
            let claim = crate::background_jobs::claim_pretranscode(
                Arc::clone(&self.store),
                Arc::clone(&self.job_authority),
                transcode.as_ref(),
                node,
                &allowed,
                &capabilities,
                remaining_budget,
                output_remaining,
                &excluded_job_ids,
                &mut pass,
            );
            let asked = std::time::Instant::now();
            let claim = self
                .await_preparation_claim(claim, &give_up, &waiting, offered.output)
                .await;
            // The window bounds production. A claim that waited behind another
            // job keeps all of what was left when it asked.
            deadline += asked.elapsed();
            for (reason, count) in pass.refusals {
                *reasons.entry(reason).or_default() += count;
            }
            let claim = match claim {
                Ok(Some(claim)) => claim,
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(%error, "could not claim speculative-transcode work");
                    *reasons.entry("claim_failed").or_default() += 1;
                    break;
                }
            };
            let (job, active, fence) = match claim {
                crate::background_jobs::PreparationClaim::Encoded(job, active, _admission) => {
                    let application = active.fence().application_group().clone();
                    let pass = async {
                        let _admission = _admission;
                        let controller =
                            crate::background_jobs::BackgroundJobController::new(job, active);
                        let job = controller.job();
                        let fence = controller.fence();
                        let observation = transcode.copy_preparation_attachment_observation();
                        let result = {
                            let operation = async {
                                let plurx_core::store::background_jobs::JobPayload::EncodedOutputPrepare {
                                file_id, source_size, source_mtime, reason, intent, ..
                            } = job.supported_payload().map_err(|_| {
                                crate::background_jobs::PreparationError::Fail(
                                    "encoded_payload_unsupported",
                                )
                            })?
                            else {
                                return Err(crate::background_jobs::PreparationError::Fail(
                                    "encoded_payload_unsupported",
                                ));
                            };
                                let Some(file) =
                                    crate::transcode::TranscodeManager::claimed_preparation_file(
                                        self.store.as_ref(),
                                        file_id,
                                        source_size,
                                        source_mtime,
                                        &fence,
                                    )
                                    .await?
                                else {
                                    return Ok(false);
                                };
                                let item = self
                                    .store
                                    .get_item(file.item_id)
                                    .await
                                    .map_err(|error| error.to_string())?;
                                self.publish_preparation(&file, item.as_ref(), &reason, index)
                                    .await;
                                let roots = match item {
                                    Some(item) => self
                                        .store
                                        .get_library(item.library_id)
                                        .await
                                        .map_err(|error| error.to_string())?
                                        .map(|library| library.paths)
                                        .unwrap_or_default(),
                                    None => Vec::new(),
                                };
                                #[cfg(target_os = "linux")]
                                let selected_static =
                                    transcode.uses_selected_static_intent(&file, &intent);
                                #[cfg(not(target_os = "linux"))]
                                let selected_static = {
                                    let _ = &intent;
                                    false
                                };
                                if !selected_static {
                                    let original =
                                        job.token.as_ref().ok_or("encoded claim token missing")?;
                                    if fence.snapshot_for_claim(original).await.is_none() {
                                        return Err(
                                            crate::background_jobs::PreparationError::Stop(
                                                "ownership_lost",
                                            ),
                                        );
                                    }
                                    crate::transcode::pretranscode_source_snapshot(&file, &roots)
                                        .await
                                        .ok_or("encoded source unavailable on owner")?;
                                }
                                transcode
                                    .produce_encoded_output_job(
                                        &file,
                                        job,
                                        fence.clone(),
                                        deadline,
                                        observation,
                                    )
                                    .await
                            };
                            // Activity's Stop reaches a running preparation here:
                            // the watcher polls this every PRODUCER_POLL and
                            // abandons the operation, and the settle below
                            // cancels the job instead of yielding it.
                            crate::background_jobs::watch_copy_preparation(
                                &fence,
                                deadline.into(),
                                || {
                                    !self.stop_producing.load(Ordering::Relaxed)
                                        && !title_skip.is_cancelled()
                                        && transcode.encoded_preparation_still_idle(observation)
                                },
                                operation,
                            )
                            .await
                        };
                        let reason = self
                            .settle_output_preparation(
                                job,
                                &fence,
                                "encoded_output",
                                result,
                                fence.loss_token().is_cancelled()
                                    || std::time::Instant::now() >= deadline
                                    || !transcode.encoded_preparation_still_idle(observation),
                                self.stop_producing.load(Ordering::Relaxed)
                                    || title_skip.is_cancelled(),
                            )
                            .await;
                        match reason {
                            None => produced += 1,
                            Some(reason) => {
                                skipped += 1;
                                *reasons.entry(reason).or_default() += 1;
                            }
                        }
                        drop(fence);
                        let _ = controller.finish().await;
                    };
                    application
                        .frame(pass)
                        .expect("original inline encoded pass registered before M entry")
                        .await;
                    continue;
                }
                crate::background_jobs::PreparationClaim::Transcode(job, active, fence) => {
                    (job, active, fence)
                }
                crate::background_jobs::PreparationClaim::Copy(job, active, admission) => {
                    // Shared with the producer, which keeps it until its
                    // child is reaped even if this pass has moved on.
                    let admission = Arc::new(admission);
                    let fence = active.fence();
                    let observation = transcode.copy_preparation_attachment_observation();
                    let result = {
                        let operation = async {
                            let payload = job.supported_payload().map_err(|_| {
                                crate::background_jobs::PreparationError::Fail(
                                    "copy_payload_unsupported",
                                )
                            })?;
                            let plurx_core::store::background_jobs::JobPayload::CopyOutputPrepare {
                                file_id,
                                source_size,
                                source_mtime,
                                reason,
                                ..
                            } = payload
                            else {
                                return Err(crate::background_jobs::PreparationError::Fail(
                                    "copy_payload_unsupported",
                                ));
                            };
                            let Some(file) =
                                crate::transcode::TranscodeManager::claimed_preparation_file(
                                    self.store.as_ref(),
                                    file_id,
                                    source_size,
                                    source_mtime,
                                    &fence,
                                )
                                .await?
                            else {
                                return Ok(false);
                            };
                            let item = self
                                .store
                                .get_item(file.item_id)
                                .await
                                .map_err(|error| error.to_string())?;
                            self.publish_preparation(&file, item.as_ref(), &reason, index)
                                .await;
                            let roots = match item {
                                Some(item) => self
                                    .store
                                    .get_library(item.library_id)
                                    .await
                                    .map_err(|error| error.to_string())?
                                    .map(|library| library.paths)
                                    .unwrap_or_default(),
                                None => Vec::new(),
                            };
                            // Preserve the existing worker's configured-library
                            // boundary before the independently held source open.
                            let original_claim = job.token.as_ref().ok_or(
                                crate::background_jobs::PreparationError::Fail(
                                    "copy_claim_token_missing",
                                ),
                            )?;
                            if fence.snapshot_for_claim(original_claim).await.is_none() {
                                return Err(crate::background_jobs::PreparationError::Yield(
                                    "lease_lost",
                                ));
                            }
                            crate::transcode::pretranscode_source_snapshot(&file, &roots)
                                .await
                                .ok_or("copy source unavailable on owner")?;
                            transcode
                                .produce_copy_output_job(
                                    &file,
                                    &job,
                                    fence.clone(),
                                    &admission,
                                    deadline,
                                )
                                .await
                        };
                        crate::background_jobs::watch_copy_preparation(
                            &fence,
                            deadline.into(),
                            || {
                                !self.stop_producing.load(Ordering::Relaxed)
                                    && !title_skip.is_cancelled()
                                    && transcode
                                        .copy_preparation_still_idle(&admission, observation)
                            },
                            operation,
                        )
                        .await
                    };
                    let reason = self
                        .settle_output_preparation(
                            &job,
                            &fence,
                            "copy_output",
                            result,
                            fence.loss_token().is_cancelled()
                                || std::time::Instant::now() >= deadline
                                || !transcode.copy_preparation_still_idle(&admission, observation),
                            self.stop_producing.load(Ordering::Relaxed)
                                || title_skip.is_cancelled(),
                        )
                        .await;
                    match reason {
                        None => produced += 1,
                        Some(reason) => {
                            skipped += 1;
                            *reasons.entry(reason).or_default() += 1;
                        }
                    }
                    active.finish().await;
                    continue;
                }
            };
            let lost = active.fence().loss_token();
            let file = match self.store.get_file(job.file_id).await {
                Ok(Some(file))
                    if file.size == job.source_size && file.mtime == job.source_mtime =>
                {
                    file
                }
                Ok(Some(_)) | Ok(None) => {
                    crate::store_result::observe(
                        crate::store_result::Operation::CancelTranscodeSourceChanged,
                        crate::store_result::Discard::Cancelled,
                        fence
                            .cancel_job(self.store.as_ref(), "source_changed", clock_ms())
                            .await,
                    );
                    active.finish().await;
                    skipped += 1;
                    *reasons.entry("source_changed").or_default() += 1;
                    continue;
                }
                Err(error) => {
                    let now_unix_ms = clock_ms();
                    tracing::warn!(job = job.id, %error, "source row unavailable for speculative transcode");
                    let _ = fence
                        .yield_job(
                            "store_unavailable",
                            self.store.as_ref(),
                            now_unix_ms,
                            now_unix_ms.saturating_add(5_000),
                        )
                        .await;
                    active.finish().await;
                    skipped += 1;
                    *reasons.entry("store_unavailable").or_default() += 1;
                    continue;
                }
            };
            let trusted_roots = match self.store.get_item(file.item_id).await {
                Ok(Some(item)) => self
                    .store
                    .get_library(item.library_id)
                    .await
                    .ok()
                    .flatten()
                    .map(|library| library.paths)
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            if fence.snapshot().await.is_none() {
                active.finish().await;
                skipped += 1;
                *reasons.entry("lease_lost").or_default() += 1;
                continue;
            }
            let Some(source_snapshot) =
                crate::transcode::pretranscode_source_snapshot(&file, &trusted_roots).await
            else {
                let now_unix_ms = clock_ms();
                {
                    let mut refusals = self.pretranscode_refusals.lock().await;
                    refusals.retain(|_, retry_at| *retry_at > now_unix_ms);
                    if refusals.len() >= MAX_PRETRANSCODE_REFUSALS {
                        if let Some(oldest) = refusals
                            .iter()
                            .min_by_key(|(_, retry_at)| **retry_at)
                            .map(|(id, _)| id.clone())
                        {
                            refusals.remove(&oldest);
                        }
                    }
                    refusals.insert(
                        job.id.clone(),
                        now_unix_ms.saturating_add(PRETRANSCODE_REFUSAL_TTL_MS),
                    );
                }
                let _ = fence
                    .yield_job(
                        "source_unreadable_on_node",
                        self.store.as_ref(),
                        now_unix_ms,
                        now_unix_ms,
                    )
                    .await;
                active.finish().await;
                skipped += 1;
                *reasons.entry("source_unreadable_on_node").or_default() += 1;
                tracing::debug!(
                    job = job.id,
                    path = %file.path.display(),
                    "speculative transcode refused on a node without the source snapshot"
                );
                continue;
            };
            let title = self
                .store
                .get_item(file.item_id)
                .await
                .ok()
                .flatten()
                .map_or_else(|| file.path.display().to_string(), |item| item.title);
            self.set_producing(Some(ProducingNow {
                title: title.clone(),
                reason: job.reason.clone(),
                index: index + 1,
                total: PRODUCE_MAX_PER_PASS,
            }))
            .await;
            // The encode ends on a lost lease or on Activity's Skip; the
            // producer resumes from published boundaries either way, so the
            // same cancellation path serves both.
            let title_cancel = lost.child_token();
            let produce = transcode.produce_pretranscode_job(
                &file,
                job.target_height,
                deadline,
                &title_cancel,
                source_snapshot,
                fence.clone(),
            );
            tokio::pin!(produce);
            let result = loop {
                tokio::select! {
                    result = &mut produce => break result,
                    () = title_skip.cancelled(), if !title_cancel.is_cancelled() => {
                        title_cancel.cancel();
                    }
                }
            };
            match result {
                Ok(PretranscodeProduceOutcome::Ready(made)) => {
                    produced += 1;
                    tracing::info!(
                        job = job.id,
                        recipe = %made.recipe,
                        title = %title,
                        reason = job.reason,
                        height = job.target_height,
                        segments = made.segments,
                        mb = made.bytes / 1_048_576,
                        parts = made.parts,
                        "distributed speculative transcode ready"
                    );
                }
                // Skipped from Activity: cancelled rather than yielded, so the
                // queue does not hand the same title straight back. A later
                // discovery pass may enqueue it again.
                _ if title_skip.is_cancelled() && !lost.is_cancelled() => {
                    if let Err(error) = fence
                        .cancel_job(self.store.as_ref(), "operator_skipped", clock_ms())
                        .await
                    {
                        tracing::warn!(job = job.id, %error, "skipped speculative transcode could not be cancelled");
                    }
                    tracing::info!(job = job.id, title = %title, "speculative transcode skipped by an operator");
                    skipped += 1;
                    *reasons.entry("operator_skipped").or_default() += 1;
                }
                Ok(PretranscodeProduceOutcome::Yielded(_)) if lost.is_cancelled() => {
                    skipped += 1;
                    *reasons.entry("lease_lost").or_default() += 1;
                }
                Ok(PretranscodeProduceOutcome::Yielded(reason)) => {
                    let now_unix_ms = clock_ms();
                    let _ = fence
                        .yield_job(
                            reason,
                            self.store.as_ref(),
                            now_unix_ms,
                            now_unix_ms.saturating_add(1_000),
                        )
                        .await;
                    skipped += 1;
                    *reasons.entry("yielded").or_default() += 1;
                }
                Ok(PretranscodeProduceOutcome::StoreUnavailable) => {
                    let now_unix_ms = clock_ms();
                    let _ = fence
                        .yield_job(
                            "store_unavailable",
                            self.store.as_ref(),
                            now_unix_ms,
                            now_unix_ms.saturating_add(5_000),
                        )
                        .await;
                    skipped += 1;
                    *reasons.entry("store_unavailable").or_default() += 1;
                }
                Ok(PretranscodeProduceOutcome::PolicyChanged) => {
                    let now_unix_ms = clock_ms();
                    crate::store_result::observe(
                        crate::store_result::Operation::CancelTranscodePolicyChanged,
                        crate::store_result::Discard::Cancelled,
                        fence
                            .cancel_job(self.store.as_ref(), "policy_changed", now_unix_ms)
                            .await,
                    );
                    skipped += 1;
                    *reasons.entry("policy_changed").or_default() += 1;
                }
                Ok(PretranscodeProduceOutcome::SourceChanged) => {
                    let now_unix_ms = clock_ms();
                    crate::store_result::observe(
                        crate::store_result::Operation::CancelTranscodeSourceChanged,
                        crate::store_result::Discard::Cancelled,
                        fence
                            .cancel_job(self.store.as_ref(), "source_changed", now_unix_ms)
                            .await,
                    );
                    skipped += 1;
                    *reasons.entry("source_changed").or_default() += 1;
                }
                Ok(PretranscodeProduceOutcome::HealthRefused) => {
                    // Cancelled, not yielded, and deliberately not with a
                    // re-enqueueable error code. The same plan on the same
                    // source reaches the same decoder and settles the same
                    // refused receipt, so a job that retried this would
                    // re-encode the title on every discovery pass forever.
                    let now_unix_ms = clock_ms();
                    crate::store_result::observe(
                        crate::store_result::Operation::CancelTranscodeHealthRefused,
                        crate::store_result::Discard::Cancelled,
                        fence
                            .cancel_job(self.store.as_ref(), "health_refused", now_unix_ms)
                            .await,
                    );
                    skipped += 1;
                    *reasons.entry("health_refused").or_default() += 1;
                }
                Err(error) if crate::transcode::is_retryable_capacity_error(&error) => {
                    let now_unix_ms = clock_ms();
                    let _ = fence
                        .yield_job(
                            "capacity",
                            self.store.as_ref(),
                            now_unix_ms,
                            now_unix_ms.saturating_add(5_000),
                        )
                        .await;
                    skipped += 1;
                    *reasons.entry("capacity").or_default() += 1;
                }
                Err(error) => {
                    let now_unix_ms = clock_ms();
                    let backoff_ms = crate::background_jobs::retry_delay_ms(&job.id, job.attempts);
                    let _ = fence
                        .fail_job(
                            self.store.as_ref(),
                            "encode_failed",
                            now_unix_ms,
                            now_unix_ms.saturating_add(backoff_ms),
                        )
                        .await;
                    skipped += 1;
                    *reasons.entry("failed").or_default() += 1;
                    tracing::warn!(job = job.id, title = %title, %error, "speculative transcode failed");
                }
            }
            active.finish().await;
            self.set_producing(None).await;
        }
        self.emit_producer_pass(produced, skipped, serde_json::json!(reasons));
    }

    /// Drive one claim, ending its wait for the heavy lane when an operator
    /// stops the pass or the output switch no longer admits a kind it was
    /// `offered`. The wait holds nothing, so it has no time limit.
    async fn await_preparation_claim<T>(
        &self,
        claim: impl Future<Output = T>,
        give_up: &tokio_util::sync::CancellationToken,
        waiting: &std::sync::atomic::AtomicBool,
        offered: crate::vodserve::OutputPreparation,
    ) -> T {
        // Before the first wait too: the switch may have changed while the
        // pass was on its previous title.
        if self.output_withdrawn(offered).await {
            give_up.cancel();
        }
        tokio::pin!(claim);
        loop {
            tokio::select! {
                biased;
                claimed = &mut claim => return claimed,
                () = tokio::time::sleep(LANE_WAIT_POLL), if !give_up.is_cancelled() => {
                    if waiting.load(Ordering::Acquire)
                        && (self.stop_producing.load(Ordering::Relaxed)
                            || self.output_withdrawn(offered).await)
                    {
                        give_up.cancel();
                    }
                }
            }
        }
    }

    /// Whether the output switch no longer admits a kind in `offered`. A read
    /// error is not the operator saying off.
    async fn output_withdrawn(&self, offered: crate::vodserve::OutputPreparation) -> bool {
        let (now, read) = read_preparation_lanes(&self.applied).await;
        read && !offered
            .job_kinds()
            .iter()
            .all(|kind| now.output.job_kinds().contains(kind))
    }

    /// Settle one copy/encoded output preparation by outcome class. Returns
    /// `None` when the output was published, else the pass-telemetry reason.
    /// `Ok(false)` means the callee either settled the row itself (a stop the
    /// fence then refuses to overwrite) or the staged body lost its exposure
    /// race; a yield is correct for the latter and harmless for the former.
    async fn settle_output_preparation(
        &self,
        job: &plurx_core::store::background_jobs::BackgroundJob,
        fence: &crate::background_jobs::JobFence,
        kind: &'static str,
        result: Result<bool, crate::background_jobs::PreparationError>,
        preempted: bool,
        operator_stopped: bool,
    ) -> Option<&'static str> {
        let error = match result {
            Ok(true) => return None,
            Ok(false) => crate::background_jobs::PreparationError::Yield("output_not_published"),
            Err(error) => error,
        };
        if operator_stopped {
            // Activity's Stop on a preparation cancels it (ruling 3 of the
            // main-merge defects build): this node only, and the title's next
            // play may queue it again.
            tracing::info!(job = %job.id, kind, %error, "output preparation stopped by an operator");
            if let Err(store_error) = fence
                .settle(plurx_core::store::background_jobs::JobSettlement::Cancel)
                .await
            {
                tracing::warn!(job = %job.id, kind, %store_error, "output preparation cancel failed");
            }
            return Some("operator_stopped");
        }
        let retry_code = if kind == "encoded_output" {
            "encoded_output_failed"
        } else {
            "copy_output_failed"
        };
        let (settlement, reason) = error.settlement(job, retry_code, preempted, clock_ms());
        let disposition = match &settlement {
            plurx_core::store::background_jobs::JobSettlement::Yield { .. } => "yield",
            plurx_core::store::background_jobs::JobSettlement::Retry { .. } => "retry",
            plurx_core::store::background_jobs::JobSettlement::Fail { .. } => "fail",
            plurx_core::store::background_jobs::JobSettlement::Stop { .. } => "stop",
            plurx_core::store::background_jobs::JobSettlement::Cancel => "cancel",
        };
        if disposition == "yield" {
            tracing::debug!(job = %job.id, kind, %error, disposition, "output preparation settled");
        } else {
            tracing::warn!(
                job = %job.id,
                kind,
                %error,
                disposition,
                failed_attempts = job.failed_attempts,
                attempt_limit = job.attempt_limit,
                "output preparation did not publish"
            );
        }
        if let Err(store_error) = fence.settle(settlement).await {
            tracing::warn!(job = %job.id, kind, %store_error, "output preparation settlement failed");
        }
        Some(reason)
    }

    /// Publish the output preparation this pass is running, so Activity's
    /// producer banner and its Stop cover it like a speculative title.
    async fn publish_preparation(
        &self,
        file: &plurx_core::domain::MediaFile,
        item: Option<&plurx_core::domain::Item>,
        reason: &str,
        index: usize,
    ) {
        self.set_producing(Some(ProducingNow {
            title: item.map_or_else(
                || file.path.display().to_string(),
                |item| item.title.clone(),
            ),
            reason: reason.to_owned(),
            index: index + 1,
            total: PRODUCE_MAX_PER_PASS,
        }))
        .await;
    }

    fn emit_producer_pass(&self, produced: u64, skipped: u64, reasons: serde_json::Value) {
        crate::telemetry::emit(
            Arc::clone(&self.store),
            PlaybackEvent {
                at_unix_ms: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
                    .unwrap_or(0),
                event: "producer_pass".to_owned(),
                extra: Some(
                    serde_json::json!({
                        "produced": produced,
                        "skipped": skipped,
                        "reasons": reasons,
                    })
                    .to_string(),
                ),
                ..PlaybackEvent::default()
            },
        );
    }

    /// Give every enriched item that still has incomplete artwork another go.
    ///
    /// The self-healing half of the artwork fix: §2 records *that* a download
    /// failed, this is what comes back for it. Forced, because these items
    /// already carry `metadata_at` and the ordinary queue would skip them
    /// forever — which is precisely how they got here.
    ///
    /// Grouped by library because that is the unit that knows which provider
    /// to ask. The per-item backoff, not this interval, is what stops a
    /// permanently art-less item from being re-fetched every half hour.
    #[cfg(test)]
    pub async fn sweep_artwork(&self) -> Result<usize, plurx_core::error::StoreError> {
        Ok(self
            .sweep_artwork_with_backoff(keys::ARTWORK_RETRY_BACKOFF_SECS)
            .await?
            .repaired)
    }

    /// The retry pass with an injectable backoff for fairness tests.
    #[cfg(test)]
    async fn sweep_artwork_with_backoff(
        &self,
        retry_after_secs: i64,
    ) -> Result<ArtworkSweepResult, plurx_core::error::StoreError> {
        let Some(lease) = self.acquire_job("provider:artwork".to_owned()).await? else {
            return Ok(ArtworkSweepResult::default());
        };
        let lost = lease.loss_token();
        let publisher = lease.publisher(self.store.as_ref());
        let result = tokio::select! {
            result = self.sweep_artwork_with_publication(retry_after_secs, &publisher) => result,
            () = lost.cancelled() => Err(StoreError::Task(
                "cluster artwork lease was lost".to_owned(),
            )),
        };
        drop(publisher);
        let _ = lease.release().await;
        result
    }

    async fn sweep_artwork_with_publication(
        &self,
        retry_after_secs: i64,
        publisher: &PublicationStore<'_>,
    ) -> Result<ArtworkSweepResult, plurx_core::error::StoreError> {
        let mut items = self
            .store
            .items_missing_artwork(None, retry_after_secs, ARTWORK_RETRY_BATCH)
            .await?;
        if items.is_empty() {
            return Ok(ArtworkSweepResult::default());
        }

        // Never spend the tail of a batch retrying an old row while a never-
        // attempted row is still entering the queue. SQL sorts NULL stamps
        // first; if both classes fit in this result, take only the fresh
        // prefix. The next pass finishes the initial backlog before normal
        // retry rotation begins, even when tests/operators use zero backoff.
        if items[0].artwork_attempted_at.is_none() {
            if let Some(first_retry) = items
                .iter()
                .position(|item| item.artwork_attempted_at.is_some())
            {
                items.truncate(first_retry);
            }
        }
        let attempted = items.len();
        #[cfg(test)]
        let claimed_ids = items.iter().map(|item| item.id).collect::<Vec<_>>();
        // Stable library order makes partial progress and logs reproducible if
        // one library disappears or SQLite rejects one of the later reads.
        let mut by_library: BTreeMap<i64, Vec<Item>> = BTreeMap::new();
        for item in items {
            by_library.entry(item.library_id).or_default().push(item);
        }
        let mut repaired = 0usize;
        let mut still_missing = 0usize;
        let mut provider_errors = 0usize;
        for (library_id, candidates) in by_library {
            let library = match self.store.get_library(library_id).await {
                Ok(Some(library)) => library,
                Ok(None) => {
                    tracing::warn!(
                        library = library_id,
                        candidates = candidates.len(),
                        "artwork retry library disappeared"
                    );
                    continue;
                }
                Err(e) => {
                    tracing::warn!(
                        library = library_id,
                        candidates = candidates.len(),
                        error = %e,
                        "artwork retry could not read library"
                    );
                    continue;
                }
            };
            // Metadata providers enter a TV tree through the show, never
            // through a season/episode row. Carry each missing child and all
            // of its ancestors so `enrich_library` selects the show while
            // `enrich_episodes` remains narrowed to exactly the affected
            // seasons and episodes.
            let ids: Vec<i64> = candidates.iter().map(|item| item.id).collect();
            let targets = self.enrich_targets(&ids).await;
            let outcome = self
                .enrich(publisher, &library, true, Some(&targets), Some(&ids), None)
                .await;
            provider_errors += outcome.enrich.as_ref().map_or(0, |r| r.errors);

            // Count from persisted state, not provider-level matches: a show
            // can be a route for twenty candidate episodes without itself
            // being one repaired row. Attempt stamps are written only inside
            // provider paths that know an image was requested or the provider
            // successfully answered that no matching image/episode exists.
            // Errors and a missing API key deliberately remain unstamped so
            // the next scheduled pass can retry them in thirty minutes.
            for before in candidates {
                let after = match self.store.get_item(before.id).await {
                    Ok(Some(after)) => after,
                    Ok(None) => {
                        tracing::warn!(
                            item_id = before.id,
                            "artwork retry candidate disappeared after enrichment"
                        );
                        continue;
                    }
                    Err(e) => {
                        tracing::warn!(
                            item_id = before.id,
                            error = %e,
                            "artwork retry could not read candidate after enrichment"
                        );
                        continue;
                    }
                };
                if !needs_artwork_retry(&after) {
                    repaired += 1;
                } else {
                    still_missing += 1;
                }
            }
        }
        tracing::info!(
            attempted,
            repaired,
            still_missing,
            provider_errors,
            "artwork retry sweep finished"
        );
        Ok(ArtworkSweepResult {
            repaired,
            #[cfg(test)]
            claimed_ids,
        })
    }

    /// A minutes-interval setting; absent, blank or unparseable reads as off.
    /// Deliberately not an error: a hand-edited settings row should stop one
    /// job, not the server.
    async fn job_interval(&self, key: &str) -> i64 {
        self.job_interval_or(key, 0).await
    }

    /// [`job_interval`](Self::job_interval) with a different reading of
    /// "absent". A stored `0` still means off — an admin who turned a job off
    /// must not have it turned back on by a default.
    async fn job_interval_or(&self, key: &str, default_value: i64) -> i64 {
        self.store
            .get_setting(key)
            .await
            .ok()
            .flatten()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .unwrap_or(default_value)
            .max(0)
    }

    /// This node's pass that looks for new files to analyze: its interval in
    /// minutes and when it last ran on this node, in Unix seconds. The
    /// scheduler and Activity read it from here, so the time the page names
    /// is the time the scheduler uses.
    pub async fn analysis_discovery(&self) -> (i64, Option<i64>) {
        // The cadence is how often to look, never a stop: analysis has one
        // stop, Activity's pause of the analysis group, and the startup
        // migration carried an old stored `0` into that pause. Anything
        // shorter than the settings floor reads as the floor.
        let mins = self.job_interval_or(keys::VOD_INDEX_MINS, 15).await.max(15);
        let last = self
            .job_stamp(&self.local_job_key(keys::JOB_LAST_VOD_INDEX))
            .await;
        (mins, last)
    }

    async fn job_stamp(&self, key: &str) -> Option<i64> {
        self.store
            .get_setting(key)
            .await
            .ok()
            .flatten()
            .and_then(|v| v.trim().parse::<i64>().ok())
    }

    async fn stamp(&self, key: &str, publisher: &PublicationStore<'_>) {
        if let Err(e) = publisher.put_setting(key, &now().to_string()).await {
            tracing::warn!(error = %e, key, "recording a job run time failed");
        }
    }

    fn local_job_key(&self, key: &str) -> String {
        format!("{key}.node.{}", self.coordinator.node_id())
    }

    async fn stamp_local(&self, key: &str) {
        let key = self.local_job_key(key);
        if let Err(e) = self.store.put_setting(&key, &now().to_string()).await {
            tracing::warn!(error = %e, key, "recording a node-local job run time failed");
        }
    }

    async fn finish(&self, library_id: i64, mut status: ScanStatus) {
        status.running = false;
        status.phase = None;
        status.progress = None;
        if status.finished_at.is_none() {
            status.finished_at = Some(now());
        }
        self.live.lock().await.remove(&library_id);
        self.statuses.lock().await.insert(library_id, status);
    }
}

fn error_status(message: &str) -> ScanStatus {
    ScanStatus {
        running: false,
        finished_at: Some(now()),
        error: Some(message.to_owned()),
        ..Default::default()
    }
}

/// Why a queued disk conversion of a FEL title keeps waiting after its F+
/// pass refused it because the layers do not pair.
const EL_PAIRING_KEEPS_EL: &str =
    "F+ fit refused: base and enhancement layers do not pair frame for frame; the enhancement layer is kept";

/// Whether a stored F+ verdict forbids discarding the enhancement layer. A
/// pairing refusal (`dv_el_pairing_refused`) says nothing was measured about
/// the EL's content, and it may depend on where a run started, so it never
/// licenses the plain conversion that drops the EL: the request stays queued
/// until a later helper identity fits the title or refuses its content.
fn refit_keeps_el(title: &plurx_core::store::dv_refit_jobs::RefitTitle) -> bool {
    title.verdict == plurx_core::store::dv_refit_jobs::RefitVerdict::Refused
        && title
            .reason
            .as_deref()
            .and_then(plurx_core::transcode::dv_processing::el_pairing_refusal_message)
            .is_some()
}

/// The film at a path as a plain look has it: device and inode, size and time.
/// This writes nothing. Over NFS a client can answer it from its cache, but a
/// wrong answer here only lets a rest run on, for an hour at most, or for a day
/// if the conversion is committed; every step that moves a film asks for itself.
async fn seen_dv_film(path: &Path) -> Option<String> {
    let film = tokio::fs::metadata(path).await.ok()?;
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::MetadataExt;
        (film.dev(), film.ino())
    };
    #[cfg(not(unix))]
    let file = ();
    Some(format!(
        "{file:?} {} {:?}",
        film.len(),
        film.modified().ok()
    ))
}

/// When a film, or one of its names, was last changed.
async fn dv_film_changed_at(path: &Path) -> Option<(i64, i64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let film = tokio::fs::metadata(path).await.ok()?;
        Some((film.ctime(), film.ctime_nsec()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// A film's working directory.
fn dv_working_directory(film: &Path, file_id: i64) -> PathBuf {
    let name = film.file_name().unwrap_or_default().to_string_lossy();
    film.with_file_name(format!(".{name}.plurx-dv-{file_id}"))
}

/// The record as it is now.
pub(crate) async fn lost_dv_conversion(
    store: &dyn Store,
    lost: &plurx_core::store::DvLostConversion,
) -> Result<Option<plurx_core::store::DvLostConversion>, StoreError> {
    const ROWS: i64 = 8;

    let key = (lost.file_id, lost.source_path.as_str());
    // A little before it, as a page begins after its cursor.
    let mut after = lost.source_path.clone();
    after.pop();
    loop {
        let page = store
            .dv_lost_conversions((lost.file_id, &after), ROWS, false)
            .await?;
        let is_last = (page.len() as i64) < ROWS;
        for now in page {
            match (now.file_id, now.source_path.as_str()).cmp(&key) {
                std::cmp::Ordering::Less => after = now.source_path,
                std::cmp::Ordering::Equal => return Ok(Some(now)),
                std::cmp::Ordering::Greater => return Ok(None),
            }
        }
        if is_last {
            return Ok(None);
        }
    }
}

fn lost_dv_row(lost: &plurx_core::store::DvLostConversion) -> DvRow {
    DvRow::Lost(lost.file_id, lost.source_path.clone())
}

/// All that a look at it depends on, but not what the last one said, and
/// whether a film is at its path. A path that is free again and a folder that
/// is mounted again end its rest. So does a move of the film: an NFSv3 client
/// can have a film at a path for good that its user has moved away, but it does
/// ask again when the film itself was last changed, which a move sets.
pub(crate) async fn lost_dv_revision(lost: &plurx_core::store::DvLostConversion) -> (String, bool) {
    let path = Path::new(&lost.source_path);
    let film = seen_dv_film(path).await;
    let has_film = film.is_some();
    let seen = match film {
        Some(film) => format!("{film} {:?}", dv_film_changed_at(path).await),
        None => {
            let folder = path.parent().unwrap_or(path);
            let scratch = dv_working_directory(path, lost.file_id);
            format!(
                "{:?} {:?}",
                tokio::fs::metadata(folder)
                    .await
                    .map(|_| ())
                    .map_err(|error| error.kind()),
                tokio::fs::metadata(scratch)
                    .await
                    .map(|_| ())
                    .map_err(|error| error.kind()),
            )
        }
    };
    let revision = format!(
        "{:?} {} {} {seen}",
        lost.library_paths, lost.is_live, lost.has_guard
    );
    (revision, has_film)
}

/// Whether a committed film is not at its path, and may be in the working
/// directory that is still there. Without one there is nothing to put back.
async fn committed_dv_film_is_away(cleanup: &plurx_core::store::DvCommittedCleanup) -> bool {
    let film = Path::new(&cleanup.path);
    if seen_dv_film(film).await.is_some() {
        return false;
    }
    let scratch = dv_working_directory(film, cleanup.file_id);
    !matches!(tokio::fs::metadata(scratch).await,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}

/// What the cleanup of a removed film's conversion could not do. That the film
/// is gone as well is expected: the cleanup says that only once it has worked.
fn removed_dv_film_trouble(cleaned: Result<bool, String>) -> Option<String> {
    cleaned
        .err()
        .filter(|error| error != "the film is not in its folder")
}

/// Why a verified conversion waits while its library's mode is Off.
const DV_HELD_WHILE_OFF: &str = "Finished, but not published: the library's Dolby Vision conversion mode is Off. It continues when the mode is Manual or Automatic";

/// Why a verified conversion waits on a filesystem that cannot refuse to
/// replace a name.
const DV_HELD_WITHOUT_EXCLUSIVE_RENAME: &str = "Finished, but not published: this library's filesystem refuses renames that never replace a file, and also the links that could stand in for them. The film is untouched, and the finished replacement is kept in its working directory";

/// How long a filesystem that refused an exclusive rename is not asked again.
const DV_REFUSAL_REST: Duration = Duration::from_secs(60 * 60);

/// How the reasons begin that hold a conversion which has moved nothing.
const DV_HELD_UNMOVED: &str = "Finished, but not published";

const DV_NOT_STARTED_WITHOUT_EXCLUSIVE_RENAME: &str = "Not started: this library's filesystem refuses renames that never replace a file, and also the links that could stand in for them, so the converted film could not be published. The film is untouched. The conversion starts by itself once the filesystem allows either";

const DV_HELD_BEGUN_ELSEWHERE: &str = "Publishing has begun, but this node's mount of the library refuses renames that never replace a file. It continues on another node, or here once the mount allows them";

const DV_HELD_DISCARD_BEGUN: &str = "Publishing has begun without keeping the original, but this node's mount of the library refuses renames that never replace a file, and without them an original is never deleted. It continues on another node";

const DV_FIT_SUPERSEDED: &str = "the F+ fit or helper this replacement was made with is not shown to be current; retry the conversion";

/// Whether `current`, the film's current F+ table, is the one a verified
/// replacement was made under. An older manifest does not name its table. The
/// scratch still shows whether a fit was applied, which must agree with the
/// table's verdict. A conversion that applied one was checked against the
/// current table when it ended, so a table older than the replacement is that
/// one: every publication of a table, also of the same curves, gives it a new
/// creation time. The minute allows for the clocks of the two hosts.
fn made_under_fit(
    conversion: &crate::dv_disk::VerifiedConversion,
    current: &plurx_core::store::dv_refit_jobs::RefitCurveTable,
) -> bool {
    let title = &current.title;
    current.superseded_at_ms.is_none()
        && title.fit_version == plurx_core::transcode::dv_refit::FIT_VERSION
        && match &conversion.fit {
            Some(fit) => {
                fit.curve_digest == title.curve_digest
                    && fit.helper_identity == title.helper_identity
            }
            None => {
                let fitted =
                    title.verdict == plurx_core::store::dv_refit_jobs::RefitVerdict::Fitted;
                fitted == conversion.fitted_rpu
                    && !refit_keeps_el(title)
                    && current.created_at_ms
                        < conversion
                            .replacement_written
                            .saturating_sub(60)
                            .saturating_mul(1000)
            }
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

impl crate::transcode::SubtitleJobs for JobManager {
    fn share_subtitle_admissions(&self, admissions: crate::admission::Admissions) {
        JobManager::share_subtitle_admissions(self, admissions);
    }

    fn configure_source_identity(&self, identity: crate::source_custody::SourceIdentity) {
        JobManager::configure_source_identity(self, identity);
    }
}

#[async_trait::async_trait]
impl crate::subtitle_source::JobsPort for JobManager {
    fn request_foreground_source(
        &self,
        file: &MediaFile,
        lifetime: &str,
    ) -> Option<crate::source_custody::SourceRequest> {
        JobManager::foreground_source_request(self, file, lifetime)
    }

    async fn source_queue_enabled(&self) -> bool {
        JobManager::subtitle_source_queue_enabled(self).await
    }

    async fn claim_queued_source(self: Arc<Self>, request_id: &str, runtime_cache: &Path) -> bool {
        JobManager::self_claim_subtitle_source(&self, request_id, runtime_cache).await
    }
}

#[cfg(test)]
#[path = "state/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "state/backfill_tests.rs"]
mod backfill_tests;

#[cfg(test)]
#[path = "state/fragment_index_validation_tests.rs"]
mod fragment_index_validation_tests;

#[cfg(test)]
#[path = "state/output_preparation_drain_tests.rs"]
mod output_preparation_drain_tests;

/// Why an admin probe repair (`POST /items/{id}/reanalyze`) produced no
/// report. The first three are the cluster's ordinary rules, not faults, so
/// the HTTP layer answers each with a typed refusal rather than a 500.
#[derive(Debug)]
pub enum ReprobeError {
    /// This node cannot take cluster-wide leases right now: it is not a
    /// committed voter, is entering maintenance, or cannot read committed
    /// membership this moment. A learner is refused before the handler, so
    /// what reaches here is usually transient.
    NotEligible,
    /// A node holds the cluster-wide probe-repair lease: another one, or this
    /// one (`held_here`) for a scheduled pass or a concurrent request.
    Busy {
        owner_node_id: String,
        held_here: bool,
    },
    /// This node lost the lease before the pass finished. Files already
    /// re-probed stay published; the report for the rest was not produced.
    LeaseLost,
    Store(StoreError),
}

impl From<StoreError> for ReprobeError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}
