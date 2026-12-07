//! The VOD serving runtime: sessions as handles on shared renditions.
//!
//! This is the object the transcode manager delegates every public HLS create
//! to. `presentation: "vod"` is explicit capability confirmation, while an
//! omitted presentation also means VOD; the removed live engine is never a
//! fallback. Everything M2 built dark is wired here:
//!
//! - **A `Rendition`** — one per (file identity, copy recipe) key, shared by
//!   every session on that recipe — owns a [`RenditionDir`], a [`Manifest`],
//!   the playlist bytes rendered *once* from the stored plan, the rendition's
//!   [`InitIdentity`], and a [`ProducerSlot`] driven by a per-rendition task.
//! - **Sessions are handles** (plan §2.5): auth, TTL, demand attribution, and
//!   a tombstone when they end for good. A fixed preferred-start hint guides
//!   initial acquisition without changing the shared media or timeline;
//!   reaping one deletes nothing.
//! - **The segment GET has exactly three outcomes** (plan §2.3): materialized
//!   bytes now; a bounded block on the [`WaitPool`]; or a typed refusal. An
//!   unknown name is the caller's 404 and nothing else's.
//! - **The producer driver** turns wait-pool and reader demand into
//!   [`prodsched::decide`](crate::prodsched::decide) →
//!   [`prodexec::next_step`](crate::prodexec::next_step) →
//!   [`ProducerSlot::perform_with_effect`], and spawns real `ffmpeg` generations whose
//!   output [`vodgen::run`] cuts on the plan's own boundaries.
//!
//! The plan is normative (ledger D10): it is fetched from the store or
//! computed once with the same `CutPolicy` constants the generations cut
//! with, stored put-if-absent, and the stored copy is THE plan every node
//! serves. The playlist bytes derived from it are immutable for the life of
//! the rendition; a resurrected rendition serves the identical bytes.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};
use std::sync::Mutex as StdMutex;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use plurx_core::domain::MediaFile;
use plurx_core::fmp4::{segment_name, CutPolicy, FragmentReader, Init, Unit};
use plurx_core::segplan::{
    AnnotationKind, FragmentIndex, PlanEntryKind, SegmentPlan, SourceIdentity, TrackDurations,
};
use plurx_core::store::Store;
use plurx_core::transcode::{
    CopyVideoOptions, Pacing, COPY_FIRST_SEGMENT_SECONDS, COPY_SEGMENT_MAX_BYTES,
    COPY_SEGMENT_MAX_SECS, COPY_SEGMENT_SECONDS,
};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::{Mutex, Notify, Semaphore};

use crate::copyseg::sanitize_stale_dolby_brand;
use crate::ffmpeg::ffmpeg_bin;
use crate::prodexec::{next_step, yield_step, Contention, Producer, Step, Termination};
use crate::prodrun::{Performed, ProducerSlot};
use crate::prodsched::{decide, Action, Demand, Position, WorkingSet, AHEAD_HORIZON_SECONDS};
use crate::renditiondir::{InitIdentity, InitRefused, RenditionDir, INIT_NAME};
use crate::source_generation as source_lifetime;
use crate::titlestore::{Budgets, Manifest, ReaderWindow, SegState};
use crate::transcode::{session_log_id, SessionKind, SessionRequest};
use crate::vodgen::{self, Failure, Generation, Outcome};
use crate::waitpool::{VodProducerKind, VodProducerTermination, WaitKey, WaitOutcome, WaitPool};
pub(crate) use source_lifetime::SourceProducerAssociationsSettled;
use source_lifetime::SourceRenditionOwners;

/// Sliding idle TTL for a session (plan §2.5's dormant reap, scoped to this
/// in-memory registry): a session none of whose authorized GETs have arrived
/// for this long simply vanishes from the map — no tombstone, because an
/// idle-reaped session is the one kind that may come back, and the durable
/// route machinery outside this module answers for it.
const SESSION_IDLE_TTL: Duration = Duration::from_secs(300);

/// Rolling live starts cannot notify the VOD registry. Recheck stopped
/// encoders within their five-second admission budget so they can yield.
const STOPPED_ENCODER_POLL: Duration = Duration::from_secs(1);

/// How long one refused prepared successor's request keeps its own viewer's
/// predecessor from producing. The successor refreshes it on every refused
/// retry (its driver polls every 250 ms while it waits), so it expires on its
/// own shortly after an unclaimed successor goes away. Once admitted, the
/// exact transfer remains bound to its staged preparation and its deadline;
/// commit or abort releases the predecessor through the control slot.
const HANDOFF_REQUEST_TTL: Duration = Duration::from_secs(2);

/// How long capacity a predecessor yielded stays reserved for its successor.
/// The successor is woken at the release and normally claims it within one
/// driver pass; the bound only matters when it has gone away.
const HANDOFF_RESERVATION_TTL: Duration = Duration::from_secs(2);

/// A prepared successor's request that this rendition's producer give its
/// encoder permit back. Bound to the exact staged successor incarnation the
/// predecessor's preparation slot names.
#[derive(Clone)]
struct HandoffRequest {
    until: Instant,
    deadline_ms: i64,
    admitted: Arc<std::sync::atomic::AtomicBool>,
    incarnation: String,
    claimant: HandoffClaimant,
    wanted: crate::admission::TranscodeResourceEstimate,
}

/// Who a predecessor's permit is being handed to.
#[derive(Clone)]
enum HandoffClaimant {
    /// The staged prepared successor rendition (bound through the
    /// predecessor's preparation slot).
    Rendition(Weak<Rendition>),
    /// This viewer's own processed-upgrade trial. Before staging it is bound
    /// through the claim and the viewer's playback and runway, never the
    /// slot; once its successor is staged it is bound by the slot like any
    /// staged successor's handoff.
    Trial(Arc<TrialClaim>),
}

/// A processed upgrade trial's claim on its own viewer's incumbent encoder
/// permit. Held by [`IncumbentPermitClaim`]; the request lapses when it is
/// dropped or closed, and the incumbent re-admits through the existing expiry.
pub(crate) struct TrialClaim {
    playback_id: String,
    incarnation: String,
    /// Published runway the incumbent must keep past the viewer while it is
    /// parked: what a failed trial needs to give the permit back and let the
    /// incumbent re-admit (`PROCESSED_UPGRADE_TRIAL_BUDGET + QUEUE_WAIT`).
    reserve_ms: i64,
    admitted: Arc<std::sync::atomic::AtomicBool>,
    token: StdMutex<Option<u64>>,
    ready: tokio::sync::Notify,
    closed: std::sync::atomic::AtomicBool,
    /// The trial's successor was staged under this incarnation: from now the
    /// preparation slot binds the handoff, until commit, abort or rejection.
    staged: std::sync::atomic::AtomicBool,
}

impl TrialClaim {
    #[cfg(test)]
    pub(crate) fn reserved_for_test(token: u64) -> Arc<Self> {
        Arc::new(Self {
            playback_id: "test-playback".into(),
            incarnation: "test-incarnation".into(),
            reserve_ms: 0,
            admitted: Arc::new(AtomicBool::new(false)),
            token: StdMutex::new(Some(token)),
            ready: Notify::new(),
            closed: AtomicBool::new(false),
            staged: AtomicBool::new(false),
        })
    }

    fn is_staged(&self) -> bool {
        self.staged.load(std::sync::atomic::Ordering::Acquire)
    }

    /// The capacity reservation the incumbent left for this trial, once it yielded.
    pub(crate) fn token(&self) -> Option<u64> {
        *self.token.lock().expect("trial claim token")
    }

    /// The incumbent stopped being bound (runway, readers, seek, session end).
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(std::sync::atomic::Ordering::Acquire)
    }

    /// The trial took its bundle with the reservation: the request is then
    /// kept to its deadline rather than its short refresh lifetime.
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn mark_admitted(&self) {
        self.admitted
            .store(true, std::sync::atomic::Ordering::Release);
    }

    fn close(&self) {
        self.closed
            .store(true, std::sync::atomic::Ordering::Release);
        self.ready.notify_waiters();
    }

    #[cfg(test)]
    pub(crate) fn close_for_test(&self) {
        self.close();
    }

    /// Resolves once the claim is closed.
    pub(crate) async fn closed(&self) {
        loop {
            let notified = self.ready.notified();
            if self.is_closed() {
                return;
            }
            notified.await;
        }
    }

    /// Wait until the incumbent yielded (a token is present), the claim
    /// closed, or `deadline` passed.
    pub(crate) async fn wait_ready(&self, deadline: tokio::time::Instant) -> Option<u64> {
        loop {
            let notified = self.ready.notified();
            if let Some(token) = self.token() {
                return Some(token);
            }
            if self.is_closed() {
                return None;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.token();
            }
        }
    }
}

/// Owner of a [`TrialClaim`]. Dropping it releases the incumbent from the
/// trial (unless a staged successor has taken over the same incarnation's
/// handoff) and returns any reservation nobody admitted with.
pub(crate) struct IncumbentPermitClaim {
    claim: Arc<TrialClaim>,
    incumbent: Weak<Rendition>,
    admissions: crate::admission::Admissions,
}

impl IncumbentPermitClaim {
    pub(crate) fn claim(&self) -> &Arc<TrialClaim> {
        &self.claim
    }

    /// A claim with no incumbent rendition, for the upgrade's own tests.
    #[cfg(test)]
    pub(crate) fn detached_for_test(
        claim: Arc<TrialClaim>,
        admissions: crate::admission::Admissions,
    ) -> Self {
        Self {
            claim,
            incumbent: Weak::new(),
            admissions,
        }
    }

    /// The successor was staged under the claim's incarnation: the incumbent
    /// stays parked under the preparation slot's binding, which commit, abort
    /// and rejection already settle.
    pub(crate) fn hand_to_staging(self) {
        self.claim
            .staged
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

impl Drop for IncumbentPermitClaim {
    fn drop(&mut self) {
        if self.claim.is_staged() {
            return;
        }
        self.claim.close();
        // After `close`, under the same lock `reserve_for_successor` reserves
        // under: no reservation can appear after this read.
        let token = *self.claim.token.lock().expect("trial claim token");
        if !self
            .claim
            .admitted
            .load(std::sync::atomic::Ordering::Acquire)
        {
            if let Some(token) = token {
                self.admissions.release_reservation(token);
            }
        }
        if let Some(incumbent) = self.incumbent.upgrade() {
            incumbent.release_trial_claim(&self.claim);
        }
    }
}

/// How long a rendition with no attached sessions is kept warm before an
/// un-admitted one is purged. Admitted renditions are the completed cache and
/// are retained past this TTL; the shared playback disk budget may evict them.
const DORMANT_RENDITION_TTL: Duration = Duration::from_secs(1800);

/// Compact terminal owners remain available long enough for a lost 410 or
/// terminal-control acknowledgement to be retried exactly. Reader/producer/
/// media graphs are released by cleanup before this window begins; after the
/// window maintenance may evict the compact owner only when a fresh durable
/// read proves the capability is no longer active.
const TERMINAL_TOMBSTONE_RETENTION: Duration = Duration::from_secs(60);
const TERMINAL_ROUTE_CONFIRM_TIMEOUT: Duration = Duration::from_secs(3);
/// How long one maintenance pass will wait on outstanding terminal cleanups
/// before proceeding without them.
///
/// Sized against the slowest legitimate cleanup — a reader detach that waits
/// on a subtitle ffmpeg to settle, plus a durable terminal commit — with room
/// to spare, because the cost of waiting slightly too long is one late
/// maintenance pass and the cost of not bounding it at all is a node whose
/// maintenance never runs again.
const TERMINAL_CLEANUP_MAINTENANCE_WAIT: Duration = Duration::from_secs(30);
const TERMINAL_ROUTE_CONFIRM_FANOUT: usize = 16;
/// Begin speculative marker work this many seconds of playback time before a
/// stored marker. The distance in film time is scaled by the client's current
/// playback rate, so 2x playback still gives the producer the same wall-clock
/// opportunity to warm the destination.
const MARKER_PREWARM_APPROACH_WALL_MS: i64 = 60_000;
/// One maintenance pass confirms at most one fanout wave. The cursor below
/// advances the window so a persistently unavailable route cannot starve
/// later tombstones while also preventing an unavailable Store from turning
/// one maintenance tick into minutes of serial waves.
const TERMINAL_ROUTE_CONFIRM_BATCH: usize = TERMINAL_ROUTE_CONFIRM_FANOUT;

/// A missing-init cache adoption must not own a per-key build forever merely
/// because ffmpeg never emits its muxer head. Termination and confirmed reap
/// are owned separately, so cancellation cannot orphan the child.
const HEAD_REGENERATION_TIMEOUT: Duration = Duration::from_secs(15);
/// Missing-init recovery is exceptional and process-heavy. Bound the
/// number of recovery heads alive node-wide.
const HEAD_REGENERATION_CAPACITY: usize = 4;
/// Maximum prefix retained before the same muxer init in generation or recovery.
const HEAD_REGENERATION_MAX_BYTES: usize = 8 * 1024 * 1024;

/// `Retry-After` on a deadline-expired blocking GET (plan §2.3's typed
/// `segment_pending`). The header stays on the wire even though hls.js reads
/// it only for 429 — AVPlayer and Media3 are unmeasured (§12.7).
const PENDING_RETRY_AFTER: Duration = Duration::from_secs(1);

/// Blocked GETs per session (plan §2.3, review B4). The cap is the wait
/// pool's; a refused wait answers a typed 503 immediately, no state.
const PER_SESSION_WAIT_CAP: usize = 4;

/// Blocked GETs across the node when the setting is absent.
///
/// Now the default rather than the law: `playback.vod_blocked_get_cap` sets
/// it, and `try_create` applies the current value, so an operator watching
/// `pool_full` refusals can size it for their own deployment without a
/// restart. The per-session cap stays a constant because it bounds one viewer
/// rather than the node.
const DEFAULT_GLOBAL_WAIT_CAP: usize = 64;

/// The rendition's persisted init identity, beside its `init.mp4`.
const IDENTITY_NAME: &str = "identity.json";
/// Process-generation metadata written only for encoded renditions. Copy
/// renditions deliberately have no marker, which lets startup reconcile the
/// non-reusable encoded keyspace without guessing from hashes or touching the
/// durable copy cache.
const ENCODED_PROCESS_NAME: &str = "encoded-process";
/// Bound exact Store deletes and recursive directory removals per maintenance
/// tick. Startup discovers the first batch; later ticks converge over the rest.
const ENCODED_RECONCILE_BATCH: usize = 128;
/// Sentinel in the per-entry watchdog map for the rendition init object.
const INIT_DEMAND_INDEX: u32 = u32::MAX;

#[path = "vod/cache_budget.rs"]
mod cache_budget;

// split: begin vod-discovery
#[path = "vod/discovery.rs"]
mod discovery;
use discovery::*;
// split: end vod-discovery

/// Settings snapshot the manager reads per-create.
#[derive(Debug, Clone)]
pub struct VodSettings {
    /// Node-wide byte budget for un-admitted VOD working sets. Never zero by
    /// the time it reaches here (settings validation refuses a parsed zero).
    pub working_set_bytes: u64,
    /// What `cache.max_gb` sizes the per-rendition admission threshold from.
    ///
    /// It reaches `Budgets` as `admission_sizing_bytes` for individual
    /// admission. The shared playback cache coordinator separately bounds
    /// physical bytes across completed renditions and every other cache.
    pub completed_cache_bytes: u64,
    /// One hard deadline for a blocking segment GET.
    pub block_budget: Duration,
    /// From one segment's first blocked demand to bytes or typed failure.
    pub materialize_budget: Duration,
    /// Node-wide ceiling on blocked segment GETs, from
    /// `playback.vod_blocked_get_cap`.
    pub blocked_get_cap: usize,
    /// `playback.vod_index_cluster_cache`: whether a copy rendition may use a
    /// peer's fragment index. Absent means off.
    pub index_cluster_cache: bool,
    /// `playback.hevc_unverified_copy`: whether an HEVC copy that drops its
    /// in-band parameter sets may skip the per-node configuration proof.
    /// Absent means off; a failed read fails the whole snapshot, so this
    /// stays fail-closed.
    pub hevc_unverified_copy: bool,
    /// `playback.vod_live_recovery`: whether a typed VOD prerequisite refusal
    /// may fall back to the live engine. Absent means on.
    pub live_recovery: bool,
    /// `vod.output_preparation`: which complete-output preparation a VOD
    /// start may queue. Absent means off.
    pub output_preparation: OutputPreparation,
    /// What complete-output preparation may hold in the retained registry:
    /// `cache.max_gb` through [`crate::cachekeep::cache_budget`], so unset is
    /// the 50 GB the settings page shows. Distinct from
    /// `completed_cache_bytes`, whose unset value keeps admission closed.
    pub output_budget_bytes: u64,
    /// `playback.hls_burst_secs`: seconds of media a producer generation's
    /// transfer input reads at source speed before epoch pacing engages, the
    /// burst half of the same burst-then-hold shape rolling input uses.
    pub source_burst_secs: f64,
}

/// The Developer switch for complete-output preparation queued by a VOD
/// start (`vod.output_preparation`). Off by default: one play must not start
/// a whole-title background encode nobody asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputPreparation {
    #[default]
    Off,
    /// Copy (remux) preparation only.
    Copy,
    /// Copy and encoded preparation.
    CopyAndEncoded,
}

impl OutputPreparation {
    pub const OFF: &'static str = "off";
    pub const COPY: &'static str = "copy";
    pub const COPY_AND_ENCODED: &'static str = "copy_and_encoded";

    /// Anything but the two enabling spellings is off.
    pub fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some(Self::COPY) => Self::Copy,
            Some(Self::COPY_AND_ENCODED) => Self::CopyAndEncoded,
            _ => Self::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => Self::OFF,
            Self::Copy => Self::COPY,
            Self::CopyAndEncoded => Self::COPY_AND_ENCODED,
        }
    }

    /// Whether a start may queue preparation of this kind.
    pub fn admits(self, encoded: bool) -> bool {
        match self {
            Self::Off => false,
            Self::Copy => !encoded,
            Self::CopyAndEncoded => true,
        }
    }

    /// The durable job kinds this mode lets a node claim.
    pub fn job_kinds(self) -> &'static [plurx_core::store::background_jobs::JobKind] {
        use plurx_core::store::background_jobs::JobKind;
        match self {
            Self::Off => &[],
            Self::Copy => &[JobKind::CopyOutputPrepare],
            Self::CopyAndEncoded => &[JobKind::CopyOutputPrepare, JobKind::EncodedOutputPrepare],
        }
    }
}

/// Why a session ended for good. Every cause answers 410 and never resurrects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Terminal {
    Deleted,
    Superseded,
    AdminStop,
    Revoked,
    Replaced,
    AuthorityFenced,
    ControlExpired,
    StartupExpired,
    PauseExpired,
}

impl Terminal {
    pub(crate) const fn durable_reason(self) -> &'static str {
        match self {
            Self::Deleted => "deleted",
            Self::Superseded => "superseded",
            Self::AdminStop => "admin_stop",
            Self::Revoked => "revoked",
            Self::Replaced => "replaced",
            Self::AuthorityFenced => "authority_fenced",
            Self::ControlExpired => "control_expired",
            Self::StartupExpired => "startup_expired",
            Self::PauseExpired => "pause_expired",
        }
    }

    pub(crate) const fn control_reason(self) -> &'static str {
        match self {
            Self::Deleted => "released by client",
            Self::Superseded => "superseded by cluster session",
            Self::AdminStop => "stopped by admin",
            Self::Revoked => "credentials revoked",
            Self::Replaced => "file replaced",
            Self::AuthorityFenced => "serving authority lost",
            Self::ControlExpired => "control lease expired",
            Self::StartupExpired => "presentation startup expired",
            Self::PauseExpired => "pause grace expired",
        }
    }

    pub(crate) fn from_durable_reason(reason: Option<&str>) -> Option<Self> {
        match reason {
            Some("deleted") => Some(Self::Deleted),
            Some("superseded") => Some(Self::Superseded),
            Some("admin_stop") => Some(Self::AdminStop),
            Some("revoked") => Some(Self::Revoked),
            Some("replaced") => Some(Self::Replaced),
            Some("authority_fenced") => Some(Self::AuthorityFenced),
            Some("control_expired") => Some(Self::ControlExpired),
            Some("startup_expired") => Some(Self::StartupExpired),
            Some("pause_expired") => Some(Self::PauseExpired),
            _ => None,
        }
    }

    pub(crate) fn from_control_reason(reason: &str) -> Option<Self> {
        [
            Self::Deleted,
            Self::Superseded,
            Self::AdminStop,
            Self::Revoked,
            Self::Replaced,
            Self::AuthorityFenced,
            Self::ControlExpired,
            Self::StartupExpired,
            Self::PauseExpired,
        ]
        .into_iter()
        .find(|terminal| terminal.control_reason() == reason)
    }
}

/// The create answer plus the request facts an idempotent replay echoes.
#[derive(Debug)]
pub struct RecoveredVod {
    pub start: VodStart,
    pub target_height: i64,
    pub kind: SessionKind,
}

/// The facts a stall-reopen's normalization checks against its predecessor.
#[derive(Debug, Clone)]
pub struct ReopenFacts {
    pub supersession_user: String,
    pub playback_id: String,
    pub file_id: i64,
}

/// Source facts needed to wrap a VOD media playlist in the existing native
/// subtitle master without pretending it is a live transcode session.
#[derive(Debug, Clone)]
pub struct VodHlsFacts {
    pub(crate) vod_copy_layout: Option<crate::transcode::VodCopyLayout>,
    pub file: MediaFile,
    pub audio_index: Option<i64>,
    pub aac: bool,
    pub audio_delivery: Option<plurx_core::playback::audio::AudioDelivery>,
    pub preserve_dolby_vision: bool,
    /// Whether this session's copy rewrites Profile 7 RPUs to 8.1. Carried
    /// beside the preservation because the playlist has to describe what the
    /// copy produces — `hvc1` plus `SUPPLEMENTAL-CODECS: dvh1.08.LL` — and
    /// the source's own Dolby Vision record says profile 7.
    pub convert_dolby_vision: bool,
    /// Whether this session's stripped copy carries generated HDR10+.
    pub hdr10plus_generated_copy: bool,
    pub(crate) encoding: Option<Arc<crate::vodencode::Encoding>>,
    pub(crate) response_owner: ResponseOwner,
}

/// Opaque identity of one VOD session incarnation. A response resolved from
/// an old rendition cannot commit liveness or frontier state to a resurrected
/// session that reused the durable session id.
#[derive(Clone)]
pub(crate) struct ResponseOwner {
    pub(crate) original_subtitle_catalog: bool,
    preferred_start_ms: Option<i64>,
    /// Frozen parent shape; a response-only scalar hint cannot stand in for
    /// a continuous family's independently owned child playlist.
    scalar_playlist: bool,
    encoded_split_only: bool,
    retained_output: Option<Arc<retained::RetainedVodArtifact>>,
    lifecycle: Arc<Mutex<()>>,
    incarnation: Arc<()>,
    /// Present only for a live media owner. Terminal owners deliberately do
    /// not keep the heavyweight rendition graph alive after reader/commit
    /// cleanup has finished.
    rendition: Option<Arc<Rendition>>,
    /// Exact private-reader ownership beneath the public parent, when a
    /// response serves child media. Rebinding the same cached rendition must
    /// not let an old body commit to its replacement reader.
    media_child: Option<MediaReaderResponseOwner>,
    rendition_key: String,
    file: Arc<MediaFile>,
    /// Terminal snapshot at resolution. Status publication compares this
    /// exact value so a live error cannot be admitted after tombstoning and a
    /// tombstone from one incarnation cannot describe its replacement.
    tombstone: Option<Terminal>,
}

#[derive(Clone)]
struct MediaReaderResponseOwner {
    reader_id: String,
    rendition: Arc<Rendition>,
}

impl std::fmt::Debug for ResponseOwner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ResponseOwner")
            .field("incarnation", &Arc::as_ptr(&self.incarnation))
            .field("rendition_key", &self.rendition_key)
            .field("tombstone", &self.tombstone)
            .finish_non_exhaustive()
    }
}

/// A bounded, typed child resource; never interpreted as a filesystem path.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChildMediaRequest {
    pub role: String,
    pub rendition: String,
    pub kind: String,
    pub object: String,
}

impl ChildMediaRequest {
    pub(crate) fn valid_identity(role: &str, rendition: &str) -> bool {
        matches!(role, "video" | "audio")
            && rendition.len() == 64
            && rendition
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }

    pub(crate) fn is_valid(&self) -> bool {
        let hash = |value: &str| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        };
        Self::valid_identity(&self.role, &self.rendition)
            && match self.kind.as_str() {
                "init" => self.object.strip_suffix(".mp4").is_some_and(hash),
                "segment" => self.object.strip_suffix(".m4s").is_some_and(|digits| {
                    !digits.is_empty()
                        && digits.len() <= 9
                        && digits.bytes().all(|byte| byte.is_ascii_digit())
                        && (digits == "0" || !digits.starts_with('0'))
                        && digits.parse::<u32>().is_ok()
                }),
                _ => false,
            }
    }

    pub(crate) fn media_name(&self) -> Option<String> {
        if !self.is_valid() {
            return None;
        }
        if self.kind == "init" {
            return Some(INIT_NAME.to_owned());
        }
        let index = self.object.strip_suffix(".m4s")?.parse::<u32>().ok()?;
        Some(segment_name(u64::from(index)))
    }
}

impl ResponseOwner {
    pub(crate) fn is_scalar_playlist(&self) -> bool {
        self.scalar_playlist
    }

    pub(crate) fn prepared_frame_rate(&self) -> Option<f64> {
        if !self.scalar_playlist || self.tombstone.is_some() {
            return None;
        }
        let rendition = self.rendition.as_ref()?;
        if rendition.recipe.encoding.is_some() {
            // Processed output proves its grid on the actual encoded samples
            // before admitting its first window. Other encoded output has
            // no attachment-owned cadence proof here.
            #[cfg(target_os = "linux")]
            {
                let encoding = rendition.recipe.encoding.as_ref()?;
                let runtime = encoding.dv_runtime.as_ref()?;
                return crate::transcode::prepared_encoded_frame_rate_bound(
                    encoding.grid,
                    runtime.verified_output_grid,
                    rendition.plan.timescale,
                );
            }
            #[cfg(not(target_os = "linux"))]
            return None;
        }
        let index = rendition.index.as_ref()?;
        let cadence = index.verified_refit_cadence()?;
        crate::transcode::prepared_frame_rate_bound(index.timescale, cadence.minimum_interval_ticks)
    }

    pub(crate) fn retained_output_facts(&self) -> Option<crate::transcode::RetainedOutputFacts> {
        let artifact = self.retained_output.as_ref()?;
        Some(artifact.facts())
    }
}

/// One VOD lookup result bound to the exact session incarnation that produced
/// it. Errors deliberately carry the same owner as bytes and misses; HTTP must
/// authorize this snapshot before publishing any status.
#[derive(Debug)]
pub struct VodPublication<T> {
    pub result: Result<T, VodError>,
    pub(crate) owner: ResponseOwner,
}

#[cfg(test)]
impl<T> VodPublication<T> {
    fn is_ok(&self) -> bool {
        self.result.is_ok()
    }

    fn expect(self, message: &str) -> (T, ResponseOwner) {
        (self.result.expect(message), self.owner)
    }
}

/// Live diagnostics for one VOD session. This is intentionally not the live
/// transcode [`SessionInfo`](crate::transcode::SessionInfo): an immutable VOD
/// playlist has no encode speed or sliding publish gate, and inventing those
/// numbers would make the player diagnose the wrong system.
#[derive(Debug, Clone, serde::Serialize)]
pub struct VodSessionInfo {
    /// Actual useful-output service; Unknown stays explicit and pacing is
    /// separate from production. This diagnostic grants no admission.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_service: Option<plurx_core::resource_observation::ServiceObservation>,
    /// The attached shared soundtrack's original producer, when observed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_resource_service: Option<plurx_core::resource_observation::ServiceObservation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dolby_vision_refit: Option<crate::transcode::RefitPlaybackReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_refit_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_refit_identity_reason: Option<String>,
    /// Optional facts from this attached rendition's immutable recipe.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_format: Option<StreamFormat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_encode_milli_realtime: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_encode_age_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_encode_active_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_encode_segments: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_encode_candidate_id: Option<plurx_core::playback::candidate::CandidateId>,
    pub id: String,
    pub file_id: i64,
    pub target_height: i64,
    pub encoder: &'static str,
    /// Explicit tone-map peak and its source, absent when this graph has no
    /// explicit peak option. `default` is policy provenance, not source metadata.
    pub tone_map_peak_nits: Option<u32>,
    pub tone_map_peak_source: Option<&'static str>,
    pub playlist_shape: &'static str,
    pub producer_state: &'static str,
    pub producer_hold: Option<&'static str>,
    pub producer_failed: Option<String>,
    /// The bounded class of that failure, in the same vocabulary rolling
    /// delivery publishes. `producer_failed` is the sentence an operator
    /// reads; this is the only part a client can act on, because
    /// `producer_state` flattens every failure to the word `failed`.
    pub producer_decision: Option<&'static str>,
    pub control_demand: Option<&'static str>,
    pub reported_position_ms: Option<i64>,
    pub client_runway_ms: Option<i64>,
    pub render_state: Option<&'static str>,
    /// Playhead-anchored, contiguous materialized media. This is deliberately
    /// separate from the fetch-anchored compatibility frontier below.
    pub server_ready_state: &'static str,
    pub server_ready_anchor_ms: Option<i64>,
    pub server_ready_end_ms: Option<i64>,
    pub server_ready_seconds: Option<f64>,
    pub server_next_ready_start_ms: Option<i64>,
    pub server_next_ready_end_ms: Option<i64>,
    pub published_end_ms: Option<i64>,
    /// The end of the contiguous materialized run measured from the segment
    /// this client was last served, rather than from segment 0.
    ///
    /// A far seek materializes segments past a hole, so `published_end_ms` can
    /// sit behind the playhead while there is real media ahead of the client.
    /// This is the frontier a stalled client could actually fetch from, and it
    /// is what the control plane reads. `published_end_ms` keeps its own
    /// meaning — how much of the title exists — because the activity page asks
    /// that question, and it is a different one.
    pub ready_ahead_end_ms: Option<i64>,
    pub fetched_end_ms: i64,
    pub fetched_segment: Option<i64>,
    pub ahead_seconds: Option<i64>,
    pub materialized_segments: usize,
    pub planned_segments: usize,
    pub materialized_bytes: u64,
    pub planned_bytes: u64,
    pub working_set_bytes: u64,
    pub working_set_budget_bytes: u64,
    pub completed_cache_bytes: u64,
    pub admitted: bool,
    /// Everything this viewer has actually been handed, and how fast.
    ///
    /// `delivered_bps` is `None` until a measurement window has closed, and
    /// stays `None` rather than being filled from the encoder's configured
    /// target: what an encoder was *asked* to produce is not what a link
    /// carried, and on VOD the presentation is a stream copy, so the target
    /// describes nothing that happened. Unknown must stay unknown so advisory
    /// fleet evidence never reports a fabricated link measurement.
    pub delivered_bytes: i64,
    /// Bits per second, to match the rolling view's units.
    pub delivered_bps: Option<i64>,
    /// How long since the rate was last recomputed, which is what tells a
    /// stale rate from a dead link.
    ///
    /// **Deliberately not serialized.** This struct is the body of
    /// `/hls/{session}/status`, and Apple's `DeliveryStarvationDetector`
    /// refuses to fire unless `delivered_idle_ms` is present and at least
    /// sixteen seconds. VOD has never carried the key, so that detector has
    /// never been armed on the primary presentation; publishing it here would
    /// turn on an automatic session reopen for every VOD viewer as a side
    /// effect of adding a measurement. That may well be the right thing — the
    /// detector was written for copy-HLS — but it is a client-behaviour change
    /// that needs its own evidence on hardware, not a rider on this one. The
    /// field is read in-process by `DeliveryView::from_status`, which is what
    /// needs it.
    #[serde(skip)]
    pub delivered_idle_ms: i64,
    pub http_wait_count: usize,
    pub http_wait_oldest_ms: Option<i64>,
    pub http_wait_segment: Option<i64>,
    pub status_generated_unix_ms: i64,
    pub suspended: bool,
    #[serde(rename = "final")]
    pub final_: bool,
}

/// Cheap, bounded, additive Activity observations. No manifest or lease renewal.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct VodActivityObservation {
    pub control_demand: Option<String>,
    pub render_state: Option<String>,
    pub position_ms: Option<i64>,
    pub client_runway_ms: Option<i64>,
    /// Fresh accepted client runway clamped to the server's contiguous,
    /// materialized frontier. Missing proof is absent, never zero capacity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy_runway_ms: Option<u64>,
    pub control_age_ms: Option<u64>,
    pub producer_state: Option<String>,
    pub producer_hold: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_target: Option<DisplayTargetActivity>,
    /// The Dolby Vision processing this session's GPU is doing, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processing: Option<ProcessingActivity>,
}

/// What a processed rendition spends the node's hardware on, in an
/// operator's words: the delivered picture, the work, and the reason it was
/// chosen. Stopping the session (Activity → Stop playback) ends the graph.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ProcessingActivity {
    pub delivered: String,
    pub work: String,
    pub reason: String,
    /// The served base layer is the FEL-composed picture.
    pub fel_composed: bool,
    pub live_rendering: bool,
}

impl ProcessingActivity {
    pub(crate) const MAX_TEXT: usize = 256;
    pub(crate) fn bounded(&self) -> bool {
        [&self.delivered, &self.work, &self.reason]
            .iter()
            .all(|text| text.len() <= Self::MAX_TEXT)
    }
}

/// The session's display-target facts beside its current processing report:
/// what the client reported and what the policy concluded, for the Playback
/// info `Display target` row. Observation only.
#[derive(Debug, Clone)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct DvReportDisplay {
    pub(crate) display: Option<plurx_core::playback::caps::DisplayCaps>,
    pub(crate) note: Option<String>,
    /// Frozen beside the policy at session start; `None` for a route that
    /// carries no display-target policy.
    pub(crate) facts: Option<plurx_core::playback::dv_provenance::DvRowFacts>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct DisplayTargetActivity {
    pub reported_peak_nits: Option<i64>,
    pub peak_source: Option<plurx_core::playback::caps::DisplayPeakSource>,
    pub bucket_nits: Option<u32>,
    pub live_rendering: bool,
    pub note: String,
}

impl VodActivityObservation {
    pub(crate) fn bounded(&self) -> bool {
        self.processing
            .as_ref()
            .is_none_or(ProcessingActivity::bounded)
            && self.display_target.as_ref().is_none_or(|target| {
                target.note.len() <= 512
                    && target.bucket_nits.is_none_or(|nits| {
                        nits == 100
                            || plurx_core::transcode::dv_processing::DISPLAY_TARGET_BUCKETS
                                .contains(&nits)
                    })
            })
            && [
                &self.control_demand,
                &self.render_state,
                &self.producer_state,
                &self.producer_hold,
            ]
            .iter()
            .all(|value| value.as_ref().is_none_or(|text| text.len() <= 32))
    }
    pub(crate) fn demand(&self) -> Option<&'static str> {
        match self.control_demand.as_deref() {
            Some("active") => Some("active"),
            Some("hold") => Some("hold"),
            Some("end") => Some("end"),
            _ => None,
        }
    }
    pub(crate) fn render(&self) -> Option<&'static str> {
        match self.render_state.as_deref() {
            Some("starting") => Some("starting"),
            Some("rendering") => Some("rendering"),
            Some("waiting") => Some("waiting"),
            Some("stalled") => Some("stalled"),
            Some("seeking") => Some("seeking"),
            Some("ended") => Some("ended"),
            Some("failed") => Some("failed"),
            _ => None,
        }
    }
    pub(crate) fn producer(&self) -> &'static str {
        match self.producer_state.as_deref() {
            Some("failed") => "failed",
            Some("held") => "held",
            Some("running") => "running",
            Some("absent") => "absent",
            _ => "unknown",
        }
    }
}

/// The identity/lifetime slice needed by the shared activity inventory.
/// Producer diagnostics stay in [`VodSessionInfo`]; this shape deliberately
/// contains only facts that can be read without taking a rendition manifest
/// lock for every open activity page.
#[derive(Debug, Clone)]
pub struct VodDeliveryInfo {
    pub dolby_vision_refit: Option<crate::transcode::RefitPlaybackReport>,
    pub dv_refit_digest: Option<String>,
    pub dv_refit_identity_reason: Option<String>,
    pub observation: Option<VodActivityObservation>,
    pub id: String,
    pub method: crate::delivery::Method,
    pub file_id: i64,
    pub item_id: i64,
    pub item_title: String,
    pub user_name: String,
    /// The creating request's [`crate::delivery::client_label`], if known.
    pub client: Option<&'static str>,
    pub target_height: i64,
    pub started_unix: i64,
    pub idle_seconds: u64,
    /// What this delivery has actually handed the viewer.
    ///
    /// Carried so the activity view can say what a VOD session is costing.
    /// It previously reported a hard-coded zero with a delivery idle age
    /// derived from the session's last touch, which reads as a measurement
    /// and is not one — a handle that had been touched a second ago looked
    /// busy whether or not a single byte had moved.
    pub delivered_bytes: i64,
    pub delivered_bps: Option<i64>,
    pub delivered_idle_ms: i64,
    /// The peer whose remote START created this session, if any.
    pub placed_by_node_id: Option<String>,
}

/// What [`VodServe::try_create`] answers when the VOD presentation can serve
/// this request.
#[derive(Debug)]
pub struct VodStart {
    pub(super) incarnation: Arc<()>,
    pub session_id: String,
    pub duration_ms: i64,
    pub(crate) split: bool,
    pub(crate) vod_copy_layout: Option<crate::transcode::VodCopyLayout>,
}

#[cfg(all(test, target_os = "linux"))]
impl VodStart {
    pub(crate) fn fixture_muxed(session_id: String, duration_ms: i64) -> Self {
        Self {
            incarnation: Arc::new(()),
            session_id,
            duration_ms,
            split: false,
            vod_copy_layout: None,
        }
    }
}

/// Actual init-verified media and exact catalog provenance for one parent.
pub(crate) struct VerifiedContinuousFamily {
    pub versioned: bool,
    pub controlled: bool,
    pub family: plurx_core::transcode::VodPresentationFamily,
    pub video_budgets: Vec<plurx_core::transcode::VodRenditionBandwidth>,
    pub audio_budget: Option<plurx_core::transcode::VodRenditionBandwidth>,
    /// The source stream behind the shared soundtrack, for its NAME,
    /// LANGUAGE and stable rendition id.
    pub audio_source: Option<plurx_core::transcode::split_master::SplitAudioSource>,
    pub candidates: HashMap<String, plurx_core::playback::candidate::CandidateId>,
}

impl VerifiedContinuousFamily {
    /// The durable descriptor bound to the session. V1 is immutable; negotiated
    /// V2 may add the original companion under the same primary/audio anchor.
    /// Link rates remain recomputed client metadata, outside durable identity.
    pub(crate) fn description(&self) -> Result<Vec<u8>, VodError> {
        self.description_with(false)
    }

    /// What a client reads: the durable descriptor plus each rendition's
    /// declared link rate (`sustained_bps`), recomputed from the recipe on
    /// every serve. Clients cost Auto by it; the ceiling stays `peak_bps`.
    pub(crate) fn client_description(&self) -> Result<Vec<u8>, VodError> {
        self.description_with(true)
    }

    fn description_with(&self, link_rates: bool) -> Result<Vec<u8>, VodError> {
        let link_rate = |row: &mut serde_json::Value, rate: Option<u64>| {
            if let (true, Some(rate), Some(row)) = (link_rates, rate, row.as_object_mut()) {
                row.insert("sustained_bps".into(), rate.into());
            }
        };
        let mut video = Vec::new();
        for rung in self.family.video().rungs() {
            let candidate = self.candidates.get(rung.rendition_id()).ok_or_else(|| {
                VodError::ProducerFailed("family rung has no retained catalog identity".into())
            })?;
            let budget = self
                .video_budgets
                .iter()
                .find(|budget| budget.rendition_id == rung.rendition_id())
                .ok_or_else(|| {
                    VodError::ProducerFailed("family rung has no delivery budget".into())
                })?;
            let mut row = serde_json::json!({
                "candidate_id": candidate, "rendition_id": rung.rendition_id(),
                "init_id": rung.init_id(), "width": rung.facts().width,
                "height": rung.facts().height, "codec": rung.facts().codec,
                "timescale": rung.grid().numerator, "frame_ticks": rung.grid().denominator,
                "segment_ticks": rung.grid().segment_ticks(),
                "peak_bps": budget.peak_bps,
                "playlist": format!("video/{}/index.m3u8", rung.rendition_id()),
            });
            link_rate(&mut row, budget.sustained_bps);
            video.push(row);
        }
        let audio = self.family.audio().map(|audio| {
            let mut row = serde_json::json!({
                "rendition_id": audio.rendition_id(), "init_id": audio.init_id(),
                "codec": audio.facts().codec, "channels": audio.facts().channels,
                "timescale": plurx_core::transcode::VOD_AUDIO_RATE,
                "peak_bps": self.audio_budget.as_ref().map(|budget| budget.peak_bps),
                "playlist": format!("audio/{}/index.m3u8", audio.rendition_id()),
            });
            link_rate(
                &mut row,
                self.audio_budget
                    .as_ref()
                    .and_then(|budget| budget.sustained_bps),
            );
            row
        });
        let mut description = serde_json::json!({
            "version": if self.versioned { 2 } else { 1 }, "family_id": self.family.id(),
            "mode": if self.controlled { "controlled" } else { "autonomous_reserved" }, "master": "master.m3u8", "video": video, "audio": audio,
        });
        if self.versioned {
            description["family_revision"] = self.family.video().rungs().len().into();
        }
        let bytes = serde_json::to_vec(&description)
            .map_err(|error| VodError::ProducerFailed(error.to_string()))?;
        if bytes.len() > 32 * 1024 {
            return Err(VodError::ProducerFailed(
                "family description exceeds its bound".into(),
            ));
        }
        Ok(bytes)
    }
}

/// The durable request plus already resolved encoder recipes. Plain copy
/// callers need no encoder preparation and convert from their request alone.
pub(crate) struct VodRecipeRequest<'a> {
    /// This attachment's server-owned purpose, independent of Auto selection
    /// and the cached encoder recipe. Prepared work must name Speculative.
    pub(crate) admission_priority: crate::admission::Priority,
    /// One admitted preparation transferred to its exact executable recipe.
    /// The attached parent owns this credit; the cached Encoding never does.
    pub(crate) root_admission: Option<PreparedRootAdmission>,
    pub(crate) measured_candidate: Option<RetainedCandidateBinding>,
    pub(crate) retained_capture: RetainedOutputCapture,
    pub request: &'a SessionRequest,
    pub encoding: Option<Arc<crate::vodencode::Encoding>>,
    /// Resolved shared AAC for a continuous video attachment, never a second
    /// public session. Creation commits both private readers together.
    pub soundtrack: Option<Arc<crate::vodencode::Encoding>>,
    /// The second video of a two-rung autonomous attachment.
    pub companion: Option<(SessionRequest, Arc<crate::vodencode::Encoding>)>,
    /// Every soundtrack of an admitted split copy presentation, in source
    /// order, with the shared-audio request that resolves it. Empty means the
    /// ordinary muxed copy.
    pub split_soundtracks: Vec<(SessionRequest, Arc<crate::vodencode::Encoding>)>,
}

impl<'a> From<&'a SessionRequest> for VodRecipeRequest<'a> {
    fn from(request: &'a SessionRequest) -> Self {
        Self {
            admission_priority: crate::admission::Priority::Live,
            root_admission: None,
            measured_candidate: None,
            request,
            retained_capture: RetainedOutputCapture::New,
            encoding: None,
            soundtrack: None,
            companion: None,
            split_soundtracks: Vec::new(),
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) use vod_serve_create::bounded_adaptive_selected_recipe;

/// The actual private graph slot. Its last field reports after returning
/// the semaphore permit, even when the last alias is released off-task.
pub(crate) struct ProcessedInstanceAllowance {
    _permit: tokio::sync::OwnedSemaphorePermit,
    #[cfg(target_os = "linux")]
    release: std::sync::OnceLock<ProcessedOwnerRelease>,
}

impl From<tokio::sync::OwnedSemaphorePermit> for ProcessedInstanceAllowance {
    fn from(permit: tokio::sync::OwnedSemaphorePermit) -> Self {
        Self {
            _permit: permit,
            #[cfg(target_os = "linux")]
            release: std::sync::OnceLock::new(),
        }
    }
}

pub(crate) struct PreparedRootAdmission {
    pub(crate) reuse_scope: Option<[u8; 32]>,
    pub(crate) reused_parent: Option<ProcessedRootReuse>,
    pub(crate) instance_allowance: Option<Arc<ProcessedInstanceAllowance>>,
    pub(crate) instance_nonce: Option<[u8; 16]>,
    pub(crate) encoding: Arc<crate::vodencode::Encoding>,
    pub(crate) permit: crate::vodencode::EncodePermit,
}

/// Descriptive provenance retained only by an actual processed attachment.
/// It contains no lease, fallback request, executable or resource authority.
/// A staged successor must capture this together with the exact live root;
/// neither a serialized catalog row nor this seed alone admits any work.
#[derive(Clone)]
// Production consumers of this provenance require the Linux processing owner.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct ProcessedReuseSeed {
    pub(crate) query: crate::media_pool::QualityCatalogRequest,
    pub(crate) caps: plurx_core::playback::DeviceCaps,
    pub(crate) binding: crate::media_pool::PlanningBinding,
    pub(crate) selected: plurx_core::playback::candidate::QualityCandidate,
    pub(crate) owner_node_id: String,
    pub(crate) request_incarnation_id: String,
}

impl ProcessedReuseSeed {
    fn from_request(request: &SessionRequest) -> Option<Self> {
        let context = request.candidate_context.as_ref()?;
        context.selected_candidate.processed_dv.then_some(())?;
        Some(Self {
            query: context.catalog_query.clone()?,
            caps: context.canonical_caps.clone()?,
            binding: context.planning_binding.clone()?,
            selected: context.selected_candidate.clone(),
            owner_node_id: context.owner_node_id.clone()?,
            request_incarnation_id: request.request_id.clone()?,
        })
    }
}

/// Constructed only by the manager after validating a pending staged ledger.
/// Deserialization, catalog restoration and ordinary recovery cannot mint it.
// The fields are validated by the Linux-only staged-root restoration path.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct StagedProcessedPredecessor {
    pub(crate) session_id: String,
    pub(crate) incarnation_id: String,
    pub(crate) owner_node_id: String,
    pub(crate) owner_epoch: i64,
    pub(crate) successor_session_id: String,
    pub(crate) successor_incarnation_id: String,
}

/// Exact process-private predecessor, never a recipe-key lookup capability.
pub(crate) struct ProcessedRootReuse {
    session_id: String,
    scope: [u8; 32],
    owner: ResponseOwner,
    rendition: Arc<Rendition>,
    deadline: Instant,
}

impl ProcessedRootReuse {
    fn matches(&self, session: &Session, permit: &crate::vodencode::EncodePermit) -> bool {
        Instant::now() < self.deadline
            && session.renewable()
            && session.processed_reuse_scope == Some(self.scope)
            && Arc::ptr_eq(&session.lifecycle, &self.owner.lifecycle)
            && Arc::ptr_eq(&session.incarnation, &self.owner.incarnation)
            && session
                .rendition
                .as_ref()
                .is_some_and(|rendition| Arc::ptr_eq(rendition, &self.rendition))
            && session
                .root_admission
                .as_ref()
                .is_some_and(|current| current.same_reservation(permit))
            && self
                .rendition
                .retained_admission
                .current()
                .is_some_and(|current| current.same_reservation(permit))
            && !self.rendition.closed.load(Acquire)
            && self.rendition.failure().is_none()
            && self
                .rendition
                .source
                .as_ref()
                .is_none_or(|source| source.unchanged_in_place())
    }
}

/// Private dispatch-attested identity, never a client proof or catalog budget.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RetainedCandidateBinding {
    pub(crate) kind: SessionKind,
    pub(crate) normalized_geometry: bool,
    pub(crate) profile: Option<plurx_core::transcode::AutoQualityRateProfile>,
    pub(crate) candidate_id: plurx_core::playback::candidate::CandidateId,
    pub(crate) recipe_digest: [u8; 32],
    pub(crate) file_id: i64,
    pub(crate) audio_index: Option<i64>,
    pub(crate) audio_offset_ms: i64,
    pub(crate) subtitle_burn: Option<i64>,
    pub(crate) grade: plurx_core::transcode::OutputGrade,
    pub(crate) route: plurx_core::playback::candidate::CandidateRoute,
}

#[derive(Clone)]
pub(crate) enum RetainedOutputCapture {
    New,
    ReceiverUnavailable,
    Restore(Option<crate::transcode::RetainedOutputFacts>),
}

#[derive(Debug, Clone, Copy)]
pub struct VodAttribution<'a> {
    pub user_name: &'a str,
    pub item_title: &'a str,
    pub supersession_user: &'a str,
}

/// A cluster start's synchronous serving admission. The generation is
/// captured before any slow VOD preparation begins and is checked again at
/// the final reader/registry attachment, so a loss followed by recovery
/// cannot let an old admission publish new media.
pub(crate) struct VodServingAdmission {
    authority: crate::serving_fence::ServingAuthority,
    generation: u64,
    deadline: Instant,
    hooks: Box<dyn VodServingAdmissionHooks>,
}

/// The points of a [`VodServingAdmission`] that a test can pause at
/// (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8).
///
/// The admission holds one of these in every build, so its layout and the
/// await points of its final commit are the same in the test and release
/// binaries. Production installs [`NoopVodServingAdmissionHooks`]; the race
/// test installs a pausing implementation. A paused hook's timing is still a
/// test artefact: what this makes identical is the struct and the set of await
/// points, not scheduling.
pub(crate) trait VodServingAdmissionHooks: Send + Sync {
    /// The final reader/registry attachment asked for the commit guard, before
    /// the serving generation is checked again.
    fn before_commit(&self) -> crate::seam_hooks::HookFuture<'_>;
}

/// What production installs: the point is already ready.
pub(crate) struct NoopVodServingAdmissionHooks;

impl VodServingAdmissionHooks for NoopVodServingAdmissionHooks {
    fn before_commit(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
}

/// Startup policy for one negotiated ordinary hardware VOD placement.
/// The original local or remote owner task carries it through preparation.
#[derive(Clone)]
pub(crate) struct InitialHardwareStart {
    deadline: tokio::time::Instant,
    continuous: plurx_core::cluster::clock::ContinuousDeadline,
    pub(crate) peer: bool,
}

impl std::fmt::Debug for InitialHardwareStart {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("InitialHardwareStart")
            .field("deadline", &self.deadline)
            .field("peer", &self.peer)
            .finish_non_exhaustive()
    }
}

impl InitialHardwareStart {
    pub(crate) fn local(deadline: tokio::time::Instant) -> Option<Self> {
        #[cfg(target_os = "linux")]
        {
            Self::with_continuous(
                deadline,
                crate::media_pool::create_continuous_activation_deadline()?,
                false,
            )
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = deadline;
            None
        }
    }

    pub(crate) fn peer(
        deadline: tokio::time::Instant,
        proof: plurx_core::cluster::clock::ContinuousDeadline,
    ) -> Option<Self> {
        Self::with_continuous(deadline, proof, true)
    }

    fn with_continuous(
        deadline: tokio::time::Instant,
        continuous: plurx_core::cluster::clock::ContinuousDeadline,
        peer: bool,
    ) -> Option<Self> {
        let start = Self {
            deadline: deadline.min(continuous.monotonic_cutoff().ok()?.into()),
            continuous,
            peer,
        };
        start.entry_is_live().then_some(start)
    }

    pub(crate) fn deadline(&self) -> tokio::time::Instant {
        self.deadline
    }

    pub(crate) fn entry_is_live(&self) -> bool {
        tokio::time::Instant::now() < self.deadline && self.continuous.entry_remaining().is_ok()
    }

    pub(crate) fn grant_cutoff_unix_ms(&self) -> Option<i64> {
        let now_unix_ms = crate::media_sessions::unix_ms();
        let remaining = self.continuous.grant_remaining().ok()?.min(
            self.deadline
                .checked_duration_since(tokio::time::Instant::now())?,
        );
        let remaining_ms = i64::try_from(remaining.as_millis()).ok()?;
        if remaining_ms == 0 {
            return None;
        }
        now_unix_ms.checked_add(remaining_ms)
    }
}

tokio::task_local! {
    pub(crate) static INITIAL_HARDWARE_START: Option<InitialHardwareStart>;
}

pub(crate) fn initial_hardware_start() -> Option<InitialHardwareStart> {
    INITIAL_HARDWARE_START.try_with(Clone::clone).ok().flatten()
}

struct VodCreateFences<'a> {
    release_fence: Option<VodReleaseFence<'a>>,
    serving_admission: Option<VodServingAdmission>,
    viewer: Option<crate::state::PlaybackViewerDemand>,
    // Installed only by the private adaptive-attempt entrypoint after its
    // exact Store Adopt. Resolution may select this Arc, never build another.
    expected_attempt: Option<(&'a Arc<Rendition>, &'a Arc<AdoptedReaderTerminal>)>,
}

impl VodServingAdmission {
    pub(crate) fn new(
        authority: crate::serving_fence::ServingAuthority,
        generation: u64,
        deadline: Instant,
    ) -> Self {
        Self::with_hooks(
            authority,
            generation,
            deadline,
            Box::new(NoopVodServingAdmissionHooks),
        )
    }

    pub(crate) fn with_hooks(
        authority: crate::serving_fence::ServingAuthority,
        generation: u64,
        deadline: Instant,
        hooks: Box<dyn VodServingAdmissionHooks>,
    ) -> Self {
        Self {
            authority,
            generation,
            deadline,
            hooks,
        }
    }

    async fn commit_guard_before(&self) -> Option<tokio::sync::OwnedRwLockReadGuard<()>> {
        self.commit_guard_or_refusal_before().await.ok()
    }

    async fn commit_guard_or_refusal_before(
        &self,
    ) -> Result<tokio::sync::OwnedRwLockReadGuard<()>, crate::serving_fence::CommitGuardRefusal>
    {
        self.hooks.before_commit().await;
        self.authority
            .commit_guard_or_refusal_before(self.generation, self.deadline)
            .await
    }
}

/// The exact public-release generation that must remain closed across a slow
/// VOD resurrection's final registry attachment.
pub(crate) struct VodReleaseFence<'a> {
    transition: Arc<tokio::sync::Mutex<()>>,
    released: &'a AtomicBool,
    deadline: Option<Instant>,
    attachment_owner: Option<&'a StdMutex<Option<ResponseOwner>>>,
}

impl<'a> VodReleaseFence<'a> {
    pub(crate) fn new(transition: Arc<tokio::sync::Mutex<()>>, released: &'a AtomicBool) -> Self {
        Self {
            transition,
            released,
            deadline: None,
            attachment_owner: None,
        }
    }

    pub(crate) fn with_deadline(mut self, deadline: Instant) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// First-preparation cleanup is armed with registry commit, before any
    /// post-attachment await can lose its caller to cancellation.
    pub(crate) fn with_attachment_owner(
        mut self,
        owner: Option<&'a StdMutex<Option<ResponseOwner>>>,
    ) -> Self {
        self.attachment_owner = owner;
        self
    }
}

/// Playlist / segment answers. `None` from any method = "not a VOD session,
/// fall through to the legacy path" — the dispatch contract.
#[derive(Debug)]
pub enum VodError {
    /// Typed `segment_pending` 503.
    Pending { retry_after: Duration },
    /// Typed `producer_failed` 502.
    ProducerFailed(String),
    /// The materialize deadline expired with no producer ever started for
    /// the entry, because the encoder pool kept refusing its permit. Typed
    /// `transcode_capacity_pending` 503: a capacity answer, not a failure.
    CapacityUnavailable {
        reason: String,
        retry_after: Duration,
    },
    /// The producer delivered the entry's fragment; publication did not make
    /// it servable within the deadline. Typed `segment_publication_failed` 502.
    PublicationFailed(String),
    /// Original charged diagnostic and serialized body shared across waiters.
    FiniteMaterialization(Arc<crate::waitpool::FiniteWaitFailure>),
    /// 410 — the session ended for good.
    Gone(Terminal),
    /// A wait-pool cap was hit → typed 503, no wait.
    ///
    /// It carries *which* cap. The two mean different things to the client
    /// holding the refusal — one says this player is asking for too much at
    /// once, the other says the node is out of parked-request capacity — and
    /// collapsing them here is what left an operator unable to tell a single
    /// seek storm from a node whose ceiling is sized for a smaller deployment.
    Busy(crate::waitpool::WaitRefused),
    /// 500.
    Io(std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VodSupersedeError {
    Deadline,
}

/// An open, verified segment ready to stream.
#[derive(Debug)]
pub struct SegmentReady {
    /// Immutable plan duration, rounded outward to milliseconds; init is None.
    pub observed_media_duration_ms: Option<u32>,
    pub(crate) file: ready_file::ReadyFile,
    pub len: u64,
    /// Strong: rendition key + plan index + materialization instant + length.
    pub etag: String,
    /// The meter of the session this answer was opened for.
    ///
    /// Carried on the answer rather than looked up by the response, and not
    /// optional, so a segment cannot be served without something to count it
    /// with. The delivery rate remains advisory preparation and fleet
    /// telemetry; a body served against no meter would silently lose it.
    pub delivery: Arc<crate::meter::Meter>,
    pub(crate) retained_lease: Option<Arc<retained::RetainedVodArtifact>>,
    pub(crate) cache_pin: Option<crate::playback_cache::CachePin>,
    pub(crate) projection_scratch: Option<Arc<tokio::sync::OwnedSemaphorePermit>>,
}

// split: begin vod-reader
#[path = "vod/client_state.rs"]
mod client_state;
#[path = "vod/reader.rs"]
mod reader;
use client_state::{DemandTable, ReaderTable};
#[path = "vod/ready_file.rs"]
mod ready_file;
use reader::*;
#[cfg(target_os = "linux")]
#[path = "vod/finite_metadata.rs"]
mod finite_metadata;
pub(crate) use ready_file::{ReadyBytes, ReadyFile};
// split: end vod-reader

// split: begin vod-marker-prewarm
#[path = "vod/marker_prewarm.rs"]
mod marker_prewarm;
use marker_prewarm::*;
// split: end vod-marker-prewarm

// split: begin vod-session
#[path = "vod/session.rs"]
mod session;
pub(crate) use session::*;
#[path = "vod/adaptive_runway.rs"]
pub(crate) mod adaptive_runway;
// split: end vod-session

/// Everything the tasks share. `VodServe` is a thin handle over this so the
/// per-rendition driver and generation tasks can be `'static`.
struct Shared {
    source_identity: StdMutex<Option<crate::source_custody::SourceIdentity>>,
    base: PathBuf,
    runtime_cache: PathBuf,
    store: Arc<dyn Store>,
    resource_runtime: Option<Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
    #[cfg(target_os = "linux")]
    ordinary_collector: StdMutex<
        Option<
            plurx_core::adaptive_resources::runtime::ordinary_finite_collector::OrdinaryPoolClient,
        >,
    >,
    #[cfg(target_os = "linux")]
    ordinary_collector_required: AtomicBool,
    #[cfg(target_os = "linux")]
    ordinary_collector_draining: AtomicBool,
    /// Files a start was refused `vod_index_pending` for, newest first, for
    /// the node-local fragment-index pass to examine before its round-robin
    /// backlog ([`VodServe::local_index_demand`]). Bounded: it is a priority
    /// hint, and a refused start asks again.
    local_index_demand: StdMutex<VecDeque<i64>>,
    resume_predictions: vod_startup_prediction::ResumePredictions,
    /// Startup-discovered obsolete encoded generations. The directory remains
    /// present until its exact plan row is deleted, so cancellation or Store
    /// failure remains rediscoverable after either a later tick or restart.
    obsolete_encoded_generations: Mutex<VecDeque<ObsoleteEncodedGeneration>>,
    /// A live directory iterator makes discovery itself bounded, not merely
    /// deletion. It advances across ticks and begins a fresh pass at EOF.
    encoded_generation_scanner: Arc<StdMutex<EncodedGenerationScanner>>,
    cluster_node_id: Option<String>,
    cluster_index_root: Option<PathBuf>,
    cluster_calls: Option<crate::cluster::calls::PeerTransport>,
    cluster_directory: Option<crate::cluster::Directory>,
    /// The cluster's catalogue identity (`instance.id`), read once: it never
    /// changes, and v3 copy-index source keys are derived from it per start.
    catalog_namespace: tokio::sync::OnceCell<String>,
    /// The Analysis worker's inbox, attached once the job manager exists. A
    /// defective healthy v3 head is reported there; this serving path never
    /// claims or quarantines anything itself.
    copy_analysis: std::sync::OnceLock<Arc<crate::copy_analysis::CopyAnalysisRegistry>>,
    sessions: Mutex<HashMap<String, Session>>,
    /// Bounded by in-flight VOD request admission and cleaned by exact RAII.
    /// This closes lease loss against a slow resurrection before attachment.
    passive_grants: passive_grant::Registry,
    preparing_sessions: StdMutex<HashMap<String, usize>>,
    /// Per-session-id transition gates survive the remove/reattach gap via a
    /// weak registry. A reaper holds the strong gate through reader detach;
    /// resurrection upgrades the same gate before it can attach a successor.
    session_lifecycles: StdMutex<HashMap<String, Weak<Mutex<()>>>>,
    /// Per-rendition single-flight gates. Slow Store/filesystem/ffmpeg build
    /// work owns only its key; the node-wide rendition registry is held solely
    /// for short lookup/install/remove transactions.
    rendition_builds: shared::RenditionBuildDirectory,
    renditions: Mutex<HashMap<String, Arc<Rendition>>>,
    /// Exact finite native owner after the rich rendition leaves the serving
    /// registry. A same-key build must observe this under its build gate.
    #[cfg(target_os = "linux")]
    finite_closing: Mutex<std::collections::BTreeMap<String, shared::FiniteClosingRef>>,
    /// A collected finite close signals this when it starts waiting for its
    /// application owners and again once it has retired. The transcode
    /// manager then reconciles adaptive attempts at once, so an attempt's
    /// application lease and its terminal entry are released on those events
    /// rather than on the next repair tick.
    #[cfg(target_os = "linux")]
    finite_close_progress: Arc<Notify>,
    /// A successor generation waiting for its key's finite close to hand
    /// over the predecessor's charge, compatibility share and cache grant.
    #[cfg(target_os = "linux")]
    pending_successors: std::sync::Mutex<HashMap<String, succession::PendingSuccessor>>,
    /// Keys whose finite succession is in flight (single-flight per key).
    #[cfg(target_os = "linux")]
    successions: std::sync::Mutex<std::collections::HashSet<String>>,
    head_regeneration_slots: Arc<Semaphore>,
    pool: WaitPool,
    /// Node-wide un-admitted materialized bytes — `prodsched`'s working set.
    working_set: AtomicU64,
    /// One foreground pressure sweep at a time; ordinary production never waits for it.
    working_set_reclaim: Arc<Mutex<()>>,
    working_set_requests: StdMutex<HashMap<String, u64>>,
    /// Private media, never ordinary playback pressure, until physical cleanup.
    preparation_media: AtomicU64,
    preparation_storage: preparation_storage::StorageRegistry,
    /// Observes successful foreground graph attachments, not admission attempts.
    /// Lock order: this guard, private staged artifact, retained registry.
    /// No await while held; issued immutable artifacts are never revoked here.
    preparation_attachment: StdMutex<u64>,
    /// Bytes of admitted renditions, moved here from the working set at
    /// completion.
    completed_cache: AtomicU64,
    retained_artifacts: retained::RetainedArtifactRegistry,
    /// Fair starting point for the bounded terminal route-confirmation batch.
    terminal_eviction_cursor: AtomicU64,
    /// The registry's test points (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8),
    /// in every build. Production never fills the slot, so every point reads
    /// [`NoopVodSharedHooks`] (Decision D-M8-I).
    hooks: crate::seam_hooks::HookSlot<dyn VodSharedHooks>,
}

/// The points of the VOD registry ([`Shared`]) that a race test can pause at,
/// and one it can answer in place of the Store (TRANSCODE-DECOMPOSITION-PLAN
/// §3.9, M8).
///
/// The registry holds these in every build, so its layout and the await
/// points of the paths below are the same in the test and release binaries.
/// A paused hook's timing is still a test artefact: what this makes identical
/// is the struct and the set of await points, not scheduling. `Any` is a
/// supertrait only so a test can reach the test hooks behind the registry.
pub(crate) trait VodSharedHooks: std::any::Any + Send + Sync {
    #[cfg(all(test, target_os = "linux"))]
    fn before_finite_second_segment(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    #[cfg(target_os = "linux")]
    fn before_finite_metadata_reservation(&self, _key: &str) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    #[cfg(target_os = "linux")]
    fn before_successor_reattach(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    /// Production starts its ordinary driver. Custody controls can retain a
    /// scoped worker claim without qualifying normal producer scheduling.
    fn controlled_driver(
        &self,
        _encoding: Option<&Arc<crate::vodencode::Encoding>>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        None
    }
    fn private_cleanup_failure(&self, _phase: &str) -> bool {
        false
    }
    fn private_cleanup_failure_for(&self, phase: &str, _key: &str) -> bool {
        self.private_cleanup_failure(phase)
    }
    fn before_ordinary_materialize(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    fn after_cache_presence_observed(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    fn before_private_inventory_read(&self, _phase: &str) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    fn before_private_registration(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    fn before_private_marker(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    fn before_private_materialize(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    fn before_preparation_snapshot(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    /// An exact terminal replay holds the session's cleanup and is about to
    /// join the session-owned detach fence.
    fn before_terminal_replay_join(&self) -> crate::seam_hooks::HookFuture<'_>;
    /// A control command's sequence and playback anchor are committed, before
    /// any cancellable side effect of the command.
    fn after_control_applied(&self) -> crate::seam_hooks::HookFuture<'_>;
    /// A blocked segment GET finished its post-registration re-check and is
    /// about to wait.
    fn after_segment_wait_registered(&self) -> crate::seam_hooks::HookFuture<'_>;
    /// A blocked segment GET's wait answered ready, before it opens the file.
    fn before_segment_ready_open(&self) -> crate::seam_hooks::HookFuture<'_>;
    /// The session-owned terminal cleanup is about to detach the reader.
    fn before_terminal_detach(&self) -> crate::seam_hooks::HookFuture<'_>;
    /// A newly built rendition is installed and accounted, while its exact
    /// build gate is still held.
    fn after_rendition_installed(&self) -> crate::seam_hooks::HookFuture<'_>;
    /// Exact dormant removal has handed every cleanup resource to its detached
    /// settlement owner, which has not yet terminated the producer.
    fn after_dormant_purge_removed(&self) -> crate::seam_hooks::HookFuture<'_>;
    /// The durable route answer for `session_id` in place of the Store read,
    /// or `None` to read the Store: `Some(true)` for durably not live,
    /// `Some(false)` to retain the session, as a timeout or a Store error does.
    fn terminal_route_outcome(&self, session_id: &str) -> Option<bool>;
}

/// What production installs: every point is already ready, and the route is
/// always read from the Store.
pub(crate) struct NoopVodSharedHooks;

impl VodSharedHooks for NoopVodSharedHooks {
    fn before_terminal_replay_join(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn after_control_applied(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn after_segment_wait_registered(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn before_segment_ready_open(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn before_terminal_detach(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn after_rendition_installed(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn after_dormant_purge_removed(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn terminal_route_outcome(&self, _: &str) -> Option<bool> {
        None
    }
}

/// The registry's test hooks: one armable pause per point and a table of
/// route answers.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct VodSharedTestHooks {
    terminal_replay: crate::seam_hooks::PauseSlot,
    control_applied: crate::seam_hooks::PauseSlot,
    segment_wait_registered: crate::seam_hooks::PauseSlot,
    segment_ready: crate::seam_hooks::PauseSlot,
    terminal_detach: crate::seam_hooks::PauseSlot,
    rendition_installed: crate::seam_hooks::PauseSlot,
    dormant_purge: crate::seam_hooks::PauseSlot,
    terminal_route_outcomes: StdMutex<HashMap<String, TerminalRouteTestOutcome>>,
    ordinary_materialize: crate::seam_hooks::PauseSlot,
    #[cfg(target_os = "linux")]
    finite_second_segment: crate::seam_hooks::PauseSlot,
    #[cfg(target_os = "linux")]
    successor_reattach: crate::seam_hooks::PauseSlot,
    cache_presence: crate::seam_hooks::PauseSlot,
    private_marker: crate::seam_hooks::PauseSlot,
    private_registration: crate::seam_hooks::PauseSlot,
    inventory_entry: crate::seam_hooks::PauseSlot,
    inventory_marker: crate::seam_hooks::PauseSlot,
    private_materialize: crate::seam_hooks::PauseSlot,
    preparation_snapshot: crate::seam_hooks::PauseSlot,
    private_failures: StdMutex<HashSet<String>>,
}

#[cfg(test)]
impl VodSharedHooks for VodSharedTestHooks {
    #[cfg(target_os = "linux")]
    fn before_finite_second_segment(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.finite_second_segment.hold()
    }

    #[cfg(target_os = "linux")]
    fn before_successor_reattach(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.successor_reattach.hold()
    }

    fn controlled_driver(
        &self,
        encoding: Option<&Arc<crate::vodencode::Encoding>>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        driver::controlled_driver::spawn(encoding)
    }

    fn private_cleanup_failure_for(&self, phase: &str, key: &str) -> bool {
        let failures = self.private_failures.lock().expect("private failures");
        failures.contains(phase) || failures.contains(&format!("{phase}:{key}"))
    }

    fn before_ordinary_materialize(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.ordinary_materialize.hold()
    }
    fn after_cache_presence_observed(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.cache_presence.hold()
    }

    fn before_private_registration(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.private_registration.hold()
    }
    fn before_private_inventory_read(&self, phase: &str) -> crate::seam_hooks::HookFuture<'_> {
        match phase {
            "entry" => self.inventory_entry.hold(),
            "marker" => self.inventory_marker.hold(),
            _ => Box::pin(crate::seam_hooks::HookReady),
        }
    }

    fn private_cleanup_failure(&self, phase: &str) -> bool {
        self.private_failures
            .lock()
            .expect("private failures")
            .contains(phase)
    }
    fn before_private_marker(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.private_marker.hold()
    }
    fn before_private_materialize(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.private_materialize.hold()
    }
    fn before_preparation_snapshot(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.preparation_snapshot.hold()
    }

    fn before_terminal_replay_join(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.terminal_replay.hold()
    }

    fn after_control_applied(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.control_applied.hold()
    }

    fn after_segment_wait_registered(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.segment_wait_registered.hold()
    }

    fn before_segment_ready_open(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.segment_ready.hold()
    }

    fn before_terminal_detach(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.terminal_detach.hold()
    }

    fn after_rendition_installed(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.rendition_installed.hold()
    }

    fn after_dormant_purge_removed(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.dormant_purge.hold()
    }

    fn terminal_route_outcome(&self, session_id: &str) -> Option<bool> {
        // Timeout and Store error are both fail-closed retention outcomes;
        // the distinct variants exist so the regression inventory proves
        // both paths without depending on SQLite scheduler timing.
        self.terminal_route_outcomes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .map(|outcome| match outcome {
                TerminalRouteTestOutcome::Success => true,
                TerminalRouteTestOutcome::Timeout | TerminalRouteTestOutcome::Error => false,
            })
    }
}

#[cfg(test)]
impl Shared {
    /// The registry's test hooks, installed on first use.
    fn test_hooks(&self) -> &VodSharedTestHooks {
        let hooks: &dyn std::any::Any = self
            .hooks
            .get_or_install(|| Box::new(VodSharedTestHooks::default()));
        hooks
            .downcast_ref()
            .expect("the VOD registry's hook slot holds VodSharedTestHooks")
    }
}

pub struct VodServe {
    shared: Arc<Shared>,
    // This root is never reachable from Shared or the permanent service F.
    #[cfg(target_os = "linux")]
    ordinary_finalizer: Option<Arc<Mutex<plurx_core::adaptive_resources::runtime::ordinary_finite_collector::OrdinaryFinalizerLifecycle>>>,
}

impl VodServe {
    fn callback_handle(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            #[cfg(target_os = "linux")]
            ordinary_finalizer: None,
        }
    }

    /// Files whose start was refused `vod_index_pending`, newest first.
    pub(crate) fn local_index_demand(&self) -> Vec<i64> {
        self.shared
            .local_index_demand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .copied()
            .collect()
    }

    /// The local index pass has examined `file_id`; it no longer jumps the
    /// queue unless another start is refused for it.
    pub(crate) fn settle_local_index_demand(&self, file_id: i64) {
        self.shared
            .local_index_demand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|demanded| *demanded != file_id);
    }
}

fn repair_job_for_artifact(
    mut repair: plurx_core::store::NewClusterFragmentIndexJob,
    artifact: &plurx_core::store::ClusterFragmentIndexArtifact,
) -> plurx_core::store::NewClusterFragmentIndexJob {
    // Serving resolves a logical key through the durable head. Repair must
    // rebuild that resolved immutable generation, not the pre-resolution
    // logical key, or the head would continue pointing at an unavailable blob.
    repair.cache_key.clone_from(&artifact.cache_key);
    repair
}

// split: begin vod-serve
#[path = "vod/serve/construct.rs"]
mod vod_serve_construct;
#[path = "vod/serve/control.rs"]
mod vod_serve_control;
#[path = "vod/serve/create.rs"]
mod vod_serve_create;
#[path = "vod/startup_prediction.rs"]
mod vod_startup_prediction;
#[cfg(test)]
pub(crate) use vod_serve_create::AdmittedSourceVodRendition;
#[cfg(target_os = "linux")]
pub(crate) use vod_serve_create::PreparedAdaptiveRecipe;
pub(crate) use vod_serve_create::ReservedSourceVodRendition;
#[path = "vod/serve/delivery.rs"]
mod vod_serve_delivery;
#[path = "vod/serve/encoded_split.rs"]
mod vod_serve_encoded_split;
#[path = "vod/serve/end.rs"]
mod vod_serve_end;
#[path = "vod/serve/serve.rs"]
mod vod_serve_serve;
#[path = "vod/serve/split.rs"]
mod vod_serve_split;
// split: end vod-serve

// split: begin vod-shared
#[cfg(target_os = "linux")]
#[path = "vod/finite_finalizer.rs"]
mod finite_finalizer;
#[cfg(target_os = "linux")]
#[path = "vod/finite_profile.rs"]
mod finite_profile;
#[cfg(target_os = "linux")]
#[path = "vod/finite_software.rs"]
pub(crate) mod finite_software;
#[cfg(target_os = "linux")]
#[path = "vod/processed_terminal.rs"]
mod processed_terminal;
#[path = "vod/shared.rs"]
mod shared;
#[cfg(target_os = "linux")]
#[path = "vod/succession.rs"]
pub(crate) mod succession;
#[cfg(target_os = "linux")]
pub(crate) use processed_terminal::{
    AdoptedProcessedTerminal, ConfirmedAdoptedProcessedTerminal, OriginalProcessedRoot,
    ProcessedOwner, ProcessedOwnerRelease,
};

#[cfg(target_os = "linux")]
pub(crate) use shared::prepared_attempt_cleanup_frame_bytes;
#[cfg(target_os = "linux")]
pub(crate) use shared::AdaptiveBuildFailure;
#[cfg(target_os = "linux")]
pub(crate) use shared::PreparedAttemptCleanup;
#[cfg(target_os = "linux")]
pub(crate) use shared::PreparedAttemptCleanupTask;
#[cfg(target_os = "linux")]
pub(crate) use shared::{
    AdoptedFiniteTerminal, ConfirmedAdoptedFiniteTerminal, PreparedAttemptRendition,
};
// split: end vod-shared

// split: begin vod-driver
#[path = "vod/driver.rs"]
mod driver;
use driver::*;
// split: end vod-driver

// split: begin vod-marker-dispatch
#[path = "vod/marker_dispatch.rs"]
mod marker_dispatch;
use marker_dispatch::*;
// split: end vod-marker-dispatch

// split: begin vod-generation
#[path = "vod/generation.rs"]
mod generation;
#[cfg(test)]
pub(crate) use generation::copy_video_pipeline;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use generation::m7_copy_landing_clock;
use generation::*;
#[path = "vod/stream_format.rs"]
mod stream_format;
pub use stream_format::StreamFormat;

#[path = "vod/output_measurement.rs"]
mod output_measurement;
use output_measurement::PublishedOutputMeasurement;
#[cfg(target_os = "linux")]
#[path = "vod/background_artifact.rs"]
mod background_artifact;
#[path = "vod/copy_preparation.rs"]
mod copy_preparation;
#[path = "vod/preparation_storage.rs"]
pub(crate) mod preparation_storage;
#[path = "vod/resume_preparation.rs"]
mod resume_preparation;
#[path = "vod/retained.rs"]
pub(crate) mod retained;
#[path = "vod/retained_manifest.rs"]
mod retained_manifest;
#[cfg(target_os = "linux")]
pub(crate) use background_artifact::{
    StaticArtifactAdmission, StaticArtifactExposure, StaticArtifactPolicy, StaticArtifactRun,
};
// split: end vod-generation

// split: begin vod-plan
#[path = "vod/plan.rs"]
mod plan;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn m7_copy_policy(timescale: u32) -> plurx_core::fmp4::CutPolicy {
    plan::shipped_policy(timescale)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) async fn m7_read_muxer_init<R: tokio::io::AsyncRead + Unpin>(
    source: &mut R,
    limit: usize,
) -> std::io::Result<(Vec<u8>, plurx_core::fmp4::Init)> {
    init::read_muxer_init_bounded(source, limit).await
}
use plan::*;
// split: end vod-plan

// split: begin vod-init
#[path = "vod/init.rs"]
mod init;
use init::*;
// split: end vod-init

// split: begin vod-tests
#[cfg(test)]
#[path = "vod/tests.rs"]
mod tests;
// split: end vod-tests

#[path = "vod/serve/quality.rs"]
mod vod_serve_quality;

pub(crate) use vod_serve_quality::{QualityScheduleRequest, QualityScheduleResponse};

#[path = "vod/passive_grant.rs"]
mod passive_grant;
