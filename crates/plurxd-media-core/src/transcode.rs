//! On-the-fly HLS transcode sessions.
//!
//! When the decision engine says a file must be transcoded (HEVC/4K/HDR the
//! device can't take), we spawn one ffmpeg per session producing HLS segments
//! into a temp dir, and serve the playlist and segments over HTTP. Sessions
//! are reaped when idle. This is the session-based model; the deterministic
//! per-segment model that enables cluster failover is Phase 3's spike.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use plurx_core::domain::{
    CacheConsumerKind, CacheConsumerPin, OfflinePackage, PlaybackEvent, PretranscodeJob,
    PretranscodeWorkerCapabilities,
};
use plurx_core::error::StoreError;
use plurx_core::store::{keys, PublicationFence, PublicationStore, Store};
use plurx_core::transcode::{
    self, AttemptRestrictions, DecodeCacheIdentity, DecodeCapabilities,
    DecodeCapabilitySnapshotIdentity, DecodeCatalogMetadata, DecodeFacts, DecodePlanPolicy,
    DecodePolicySnapshot, DecodeSourceIdentity, EffectiveRateControl, Encoder, EncoderCaps,
    OutputGrade, Pacing, Pipeline, PipelineDigest, QualityRateControlValidation, QualityRc,
    RateMode, Recipe, ResolvedTranscode, SoftwareDecoder, ToneMap, TranscodeExecution,
    TranscodeMediaOptions, TranscodeOptions, TranscodeRequest, CACHE_RECIPE_VERSION,
};
use sha2::{Digest as _, Sha256};
use tokio::process::Child;
use tokio::sync::Mutex;

use crate::admission::Admission;
use crate::admission::TranscodeResourceEstimate;
use crate::admission::{
    Admissions, HwSlot, Priority, Workload, DEFAULT_MAX_HW_SESSIONS, QUEUE_WAIT,
};
use crate::copyseg;
use crate::ffmpeg::ffmpeg_bin;
use crate::ffmpeg::pacing_caps;
use crate::media_sessions::SessionSettlementGuard;
use crate::meter::Meter;

/// Namespace below the transcode work root which is owned by the Live TV
/// lifecycle rather than `TranscodeManager.sessions`.
pub const LIVE_TV_WORK_DIR_NAME: &str = "live-tv";

/// Idle timeout after which a session's ffmpeg is killed and its dir removed.
const SESSION_IDLE_SECS: u64 = crate::playback_control::ROLLING_LEASE_TIMEOUT_MS as u64 / 1_000;
/// Stable classification for a start that lost a bounded admission wait.
/// The HTTP layer maps only this class to 503; source, filesystem, and ffmpeg
/// failures remain server errors rather than being mislabeled as contention.
const RETRYABLE_CAPACITY_PREFIX: &str = "transcode capacity is temporarily unavailable: ";
/// One waitable capacity refusal with its own wait: this player's previous
/// start has not let go of it yet. Every other refusal of the class is
/// classified by [`capacity_refusal`]: waitable by default, terminal when its
/// producer names a code ([`terminal_capacity_error`]).
const REPLACEMENT_WAIT_PREFIX: &str =
    "transcode capacity is temporarily unavailable: waiting for this player's previous start: ";
/// What a client should wait before re-posting. One cooperative window: by
/// then the previous start has either let go or been reclaimed.
pub const REPLACEMENT_WAIT_RETRY_AFTER_SECS: u64 = 3;
/// Physical heavy-background admission, shared by all durable media workers.
pub const BACKGROUND_HEAVY_LIMIT: usize = 1;
/// Longer than any legitimate hold of a player's key.
///
/// The key is held from provisional creation through the durable activation
/// verdict and predecessor settlement, so the ceiling has to clear the longest
/// declared start budget plus those windows — not the cooperative wait, which
/// is only how long an arrival is willing to queue. A holder past this has
/// exceeded every budget it asked for and is wedged by definition; reclaiming
/// on any shorter clock destroys healthy starts, which is what the review of
/// the first version of this fix found.
const CLUSTER_REPLACEMENT_HOLD_CEILING: Duration = Duration::from_secs(120);
/// How many times one acquisition will re-enter the registry after finding the
/// gate it waited on had been retired underneath it. Bounded because each pass
/// spends real time from the caller's own deadline.
const MAX_CLUSTER_REPLACEMENT_REENTRIES: usize = 4;
const SERVING_FENCE_PREFIX: &str = "media serving authority is unavailable: ";
const START_INFRASTRUCTURE_PREFIX: &str = "media session infrastructure is unavailable: ";
/// A strict subset of the start-infrastructure class: a proof this start needs
/// about its source did not finish. Either the Dolby Vision pixel proof (a
/// probe timed out, could not start, or exited non-zero) or the held source's
/// check against its scan (out of time). Nothing was learned about the source, so this is a
/// "try again", never the `unsupported_build` verdict a refuted proof gives.
const SOURCE_PROOF_PENDING_PREFIX: &str =
    "media session infrastructure is unavailable: this source's proof did not finish: ";
/// How long descriptor-bound fact collection may borrow from a producer's
/// deadline.
///
/// The bound probe is an improvement on the stored-probe plan, not a
/// precondition for producing anything. Left unbounded it takes the whole
/// production window from a title whose source probes slowly, and the producer
/// then makes nothing — every cycle, forever, for that title. Bounded, the
/// worst case is ten seconds and a plan built from stored facts, which is what
/// every other path already uses. Ten seconds also bounds S-08's descriptor-
/// bound `idet` verification for flagged sources. The elapsed time is added
/// back to the production deadline so observing costs the encode nothing.
const DECODE_PLAN_PROBE_BUDGET: Duration = Duration::from_secs(10);
static PROBE_CHANGED_WARNING_EMITTED: AtomicBool = AtomicBool::new(false);

/// How long a mixed recovery waits for the CPU it newly needs.
///
/// Bounded rather than instantaneous because the usual reason the pool refuses
/// is a background producer holding a permit, and a background producer yields
/// — but only once a live waiter is registered, and only at its next
/// checkpoint. A single non-blocking try turns "wait two seconds" into
/// "destroy the session", because by this point the predecessor is already
/// terminated and its scratch already cleared. Bounded rather than unlimited
/// because §5 says to use the existing startup budget, not to invent a new
/// wait: a viewer is watching a stall while this runs.
const MIXED_RECOVERY_CAPACITY_WAIT: Duration = Duration::from_secs(5);

/// An initial hardware owner can defer to a compatible peer after a Busy
/// result. Give an incumbent background worker a bounded chance to yield
/// before returning Busy, within the start's existing placement deadline.
pub(crate) const INITIAL_HARDWARE_BACKGROUND_YIELD: Duration = Duration::from_secs(5);

// split: begin planning
#[cfg(target_os = "linux")]
#[path = "transcode/adaptive_attempts.rs"]
pub mod adaptive_attempts;
#[path = "transcode/deps.rs"]
mod deps;
pub use deps::{SubtitleJobs, TranscodeAppHooks, TranscodeDeps};
#[cfg(target_os = "linux")]
#[path = "transcode/adaptive_planning.rs"]
mod adaptive_planning;
#[cfg(target_os = "linux")]
#[path = "transcode/background_static.rs"]
mod background_static;
#[cfg(target_os = "linux")]
#[path = "transcode/fel_requalification.rs"]
pub(crate) mod fel_requalification;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "transcode/planner_worker.rs"]
pub mod planner_worker;
#[path = "transcode/planning.rs"]
mod planning;
#[cfg(any(test, feature = "test-support"))]
pub use planning::unverified_hevc_copy_enabled;
use planning::*;
// split: end planning

pub use plurxd_admission::request_helpers::ADMISSION_POLL;
const SCRATCH_SAMPLE_INTERVAL: Duration = Duration::from_secs(30);
const SCRATCH_SAMPLE_MAX_AGE: Duration = Duration::from_secs(45);
const CACHE_OFFER_VERDICT_TTL: Duration = Duration::from_secs(30);
const MAX_CACHE_OFFER_VERDICTS: usize = 256;
const MAX_CLUSTER_REPLACEMENT_GATES: usize = 4_096;
const CLUSTER_REPLACEMENT_GATE_WAIT: Duration = Duration::from_secs(3);
const MARKER_AMBIGUITY_TTL: Duration = Duration::from_secs(60);
const MAX_MARKER_AMBIGUITIES: usize = 4_096;
type RecentMarkerAmbiguities = Arc<std::sync::Mutex<RecentMarkerAmbiguityLedger>>;
const SHARED_LOOKUP_PIN_MS: i64 = 30_000;
/// One retained owner per actor-managed generation is sufficient, but the
/// global bound also protects the process when many request futures vanish
/// while their first-media commands are still queued.
const MAX_FIRST_MEDIA_SETTLEMENT_OWNERS: usize = 256;
const ROLLING_SCRATCH_CLEANUP_ATTEMPT: Duration = Duration::from_secs(5);
const ROLLING_SCRATCH_CLEANUP_RETRY: Duration = Duration::from_secs(5);
const ROLLING_SCRATCH_CLEANUP_ATTEMPTS: usize = 3;

// split: begin session-log
#[path = "transcode/session_log.rs"]
mod session_log;
pub use session_log::*;
// split: end session-log

// split: begin errors
#[path = "transcode/errors.rs"]
mod errors;
pub use errors::*;
// split: end errors

#[path = "transcode/dovi_proofs.rs"]
mod dovi_proofs;
use dovi_proofs::DoviProofs;

/// Stable classification for a start this ffmpeg build cannot perform at all.
///
/// Separate from a capacity error because the answers differ: capacity says
/// "try again", this says "this will never work here, and here is what is
/// missing". Both exist because the alternative — an unclassified `String` —
/// reaches the client as `ApiError::Internal`, which deliberately drops its
/// message. A refusal nobody can read is the anonymous failure this change
/// exists to remove.
const UNSUPPORTED_BUILD_PREFIX: &str = "this server's media tools cannot do that: ";

/// Stable classification for a malformed or stale bound reopen. The HTTP
/// layer returns this as a client error without exposing unrelated internals.
const INVALID_REOPEN_PREFIX: &str = "invalid stall reopen: ";

/// Stable classification for a request that cannot receive the immutable VOD
/// presentation. The live HLS presentation is not a recovery path: callers
/// must receive this verdict and either wait for the named prerequisite or
/// show the honest unsupported result.
const VOD_REFUSAL_PREFIX: &str = "vod presentation unavailable: ";
const CACHED_MEDIA_INTEGRITY_FAILURE: &str = "cached media failed an integrity check";

/// The class of what `encoder_and_grade_for` starts: every caller of it is a
/// session start (VOD or streamed) or a peer's media offer for one.
const SESSION_START_CLASS: crate::process_control::ChildClass =
    crate::process_control::ChildClass::Realtime;

/// The held source probe a VOD start runs under `ENGINE_PROBE_TIMEOUT`. A
/// viewer waits on it and a miss answers `vod_source_rescan_required`, so it
/// is realtime (plan P-02 §3.2.2).
const VOD_START_HELD_PROBE: crate::process_control::ChildWork =
    crate::process_control::ChildWork::realtime("held source probe for a session start");

/// What "Auto" resolves to — see [`TranscodeManager::auto_height`].
const AUTO_SOFTWARE_HEIGHT: i64 = 720;
/// Safe fallback when the source has no usable geometry, and the highest HDR
/// output this node's production probe has actually exercised. Known SDR
/// sources may follow validated hardware encoders to [`MAX_HEIGHT`].
const AUTO_HARDWARE_PROBED_HEIGHT: i64 = 1080;
pub use crate::playback_control::{MAX_HEIGHT, MIN_HEIGHT};

/// How long a segment request waits for ffmpeg to produce a not-yet-written
/// segment before giving up.
const SEGMENT_WAIT: Duration = Duration::from_secs(20);
/// A live HLS segment that was named by a playlist should already exist.
/// Record any material wait so a client-side freeze can be joined to producer
/// starvation instead of being inferred from a later timeout.
const SEGMENT_WAIT_EVENT_MIN: Duration = Duration::from_millis(250);

// split: begin http-wait
#[path = "transcode/rolling/http_wait.rs"]
mod http_wait;
use http_wait::*;
// split: end http-wait

/// Below this sustained storage rate, a material segment read is a stall.
/// Normalizing by bytes keeps the signal comparable when body read buffers
/// change size.
const SEGMENT_STALL_BYTES_PER_SECOND: f64 = (1024 * 1024) as f64;

/// Hold the first live transcode playlist until it has both two complete
/// segments and this much published media. The first playlist used to expose
/// one ~2 s segment while ffmpeg was already writing the rest; hls.js reached
/// that edge at the same instant it scheduled its first EVENT reload and
/// visibly stalled even when the encoder had finished the entire title.
///
/// Two nominal segments are the smallest useful head start. Media duration is
/// the actual contract rather than `TARGETDURATION` (a ceiling, not inventory),
/// and requiring two entries prevents one unusually long opening segment from
/// recreating the same live-edge race. Finished short titles escape through
/// `ENDLIST` rather than waiting for media that can never exist.
const TRANSCODE_START_CUSHION_MS: i64 = transcode::SEGMENT_SECONDS as i64 * 2 * 1_000;
/// How often a held playlist request re-asks. Naming the cadence keeps the
/// start cushion inside the same failure/cancellation surface: no detached task
/// survives a dropped HTTP request and a failed session still exits
/// immediately.
const PLAYLIST_WAIT_POLL: Duration = Duration::from_millis(100);

/// Compatibility mirror of the actor's bounded hardware startup budget. It
/// sizes only the HTTP playlist wait; it is not a timer or recovery owner.
/// The prepublication actor exclusively commits the 12-second verdict.
const ACTOR_HARDWARE_STARTUP_BUDGET: Duration = Duration::from_secs(12);
/// Compatibility mirror of the actor's bounded software startup/retry budget.
/// Like the hardware mirror, it sizes HTTP patience and owns no timer.
const ACTOR_SOFTWARE_STARTUP_BUDGET: Duration = Duration::from_secs(30);
/// How long ffmpeg's output timestamp may sit still. It is the actor's
/// progress budget for every actor-managed rolling producer.
/// How long a flow evaluation waits for the actor to order its desire.
///
/// This bounds a mailbox round trip, not a producer: it selects no recipe,
/// publishes no response and starts no process. A caller that cannot be
/// ordered within it simply does not signal, and the next evaluation tries
/// again.
const FLOW_INTENTION_BUDGET: Duration = Duration::from_secs(5);

const PROGRESS_STALL: Duration = Duration::from_secs(10);
/// The progress budget of a core copy, whose only progress is media arriving
/// one keyframe interval at a time. The segment contract bounds an interval,
/// and a source slower than real time cannot sustain playback, so a healthy
/// copy is never silent for longer than that before the ordinary budget runs.
#[cfg(target_os = "linux")]
const CORE_COPY_PROGRESS_STALL: Duration = Duration::from_secs(
    PROGRESS_STALL.as_secs() + plurx_core::transcode::ROLLING_PRESENTATION_TARGET_SECS as u64,
);
/// One typed copy-reader fact is a bounded actor ingress operation. This is
/// separate from the actor's own five-second two-fact rendezvous, which starts
/// only after the first exact-attempt completion/exit fact is accepted.
const COPY_READER_INGRESS_TIMEOUT: Duration = Duration::from_secs(5);
/// Repair cadence for a producer that has already been terminalized but whose
/// process reap could not yet be confirmed. This owner never makes playback
/// policy or replacement decisions; it only retains resources until physical
/// cleanup converges.
const PREPUBLICATION_REAP_RETRY: Duration = Duration::from_secs(5);
/// One supervisor terminate/reap request may not monopolize lifecycle
/// serialization. Timeout retains the child and permits for the next repair
/// attempt; it never treats an unconfirmed reap as success.
const PREPUBLICATION_REAP_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(2);
/// Slack on top of both exact actor startup budgets for scheduler latency,
/// predecessor reap, successor spawn/install, and the request's 100 ms file
/// observation cadence. It is deliberately independent of every retained
/// compatibility polling interval.
const PLAYLIST_WAIT_SLACK: Duration = Duration::from_secs(13);
/// How long a playlist request holds a still-starting session before giving up.
///
/// **Derived from the server's own startup-recovery budget, not chosen.** This
/// used to be an independent 30 s, sized against the copy path's publish gate
/// (`COPY_PUBLISH_GATE_SECS`) and never against the recovery it now has to
/// outlive. A hardware start gets `ACTOR_HARDWARE_STARTUP_BUDGET` before it
/// receives its one immutable retry and then the actor's software budget to
/// produce real output — 42 s of *legitimate, still-working* startup, all of
/// it past a 30 s wait. So a session the control transaction was in the middle
/// of rescuing had its playlist 404'd, and hls.js escalated that to a fatal
/// `levelLoadError`: the viewer was told the stream had permanently failed
/// while the server was still successfully starting it. A mid-film bitmap
/// subtitle burn is the likeliest session to need exactly that fallback — a
/// full re-encode plus a subtitle composite from a non-zero `-ss`, with no
/// direct-play or remux escape.
///
/// Holding rather than erroring is safe because the client's patience is
/// asymmetric (see [`TranscodeManager::playlist`]), and it costs nothing that
/// a *failed* session would pay: every terminal verdict still returns
/// immediately, so this bound is only ever spent on a session that is
/// genuinely still starting.
const PLAYLIST_WAIT_BUDGET: Duration = Duration::from_secs(
    ACTOR_HARDWARE_STARTUP_BUDGET.as_secs()
        + ACTOR_SOFTWARE_STARTUP_BUDGET.as_secs()
        + PLAYLIST_WAIT_SLACK.as_secs(),
);
/// How far behind the *download frontier* media is kept on disk, and why that
/// is not the same as "behind the playhead".
///
/// An HLS session's playlist grows for its whole life (event type), so without
/// pruning a full watch accumulates every segment — cheap at 720p, ~17 GB for
/// a 4K copy. The subtlety is what to measure from. The server knows the
/// highest segment a client has *fetched*, and a client fetches its whole
/// forward buffer ahead of what it is showing. A physical iPad running
/// AVPlayer fetched about 120 seconds ahead even with
/// `preferredForwardBufferDuration = 60`; that preference is not a hard cap.
/// Pruning at a fixed distance behind the frontier therefore deletes media the
/// viewer is about to watch — or is watching. Retention covers the observed
/// fetch lead, the back buffer the client keeps for scrubbing, and an
/// allowance for a retry or a playlist reload landing on something older.
const CLIENT_FORWARD_FETCH_SECS: i64 = 120;
const CLIENT_BACK_BUFFER_SECS: i64 = 30;
const RETRY_ALLOWANCE_SECS: i64 = 30;
const RETENTION_SECS: i64 =
    CLIENT_FORWARD_FETCH_SECS + CLIENT_BACK_BUFFER_SECS + RETRY_ALLOWANCE_SECS;
/// Maximum metadata handoffs performed while retention owns the producer-path
/// transition. Payload deletion happens detached after these bounded renames.
const RETENTION_HANDOFF_BATCH: usize = 32;
/// Why the retained live-HLS engine served a session, since this process
/// started. Indexed by `LiveRecoveryReason`.
///
/// This exists because the engine spends real encode time on real hardware and
/// nothing in the product said so. A `tracing::warn!` in a log file is not
/// attribution: an operator watching a GPU work could not find out what was
/// running, why it chose that work, or that a switch existed to stop it. The
/// count is exported as `plurx_live_hls_recovery_sessions_total{reason}` and
/// read back by the Developer readiness route, which names the switch.
static LIVE_RECOVERY_SESSIONS: [AtomicU64; LiveRecoveryReason::COUNT] =
    [const { AtomicU64::new(0) }; LiveRecoveryReason::COUNT];

// split: begin live-recovery
#[path = "transcode/live_recovery.rs"]
mod live_recovery;
pub(crate) use live_recovery::*;
pub use live_recovery::{
    live_recovery_prometheus, live_recovery_snapshot, ROLLING_FIRST_PUBLICATION_EVENT,
    ROLLING_START_EVENT,
};
#[cfg(feature = "test-support")]
pub use live_recovery::{
    rolling_first_publication_event, rolling_start_event, RollingFirstPublication,
};
// split: end live-recovery

/// The reason labels, in `live_recovery_snapshot()` order.
pub const LIVE_RECOVERY_LABELS: [&str; LiveRecoveryReason::COUNT] = LiveRecoveryReason::LABELS;

static RETENTION_SWEEP_ID: AtomicU64 = AtomicU64::new(0);
/// Default pace for an HLS session's input, as a multiple of realtime, and how
/// many seconds it may deliver flat-out first. Admin-overridable (see
/// [`keys::HLS_READRATE`] / [`keys::HLS_BURST_SECS`]).
pub const HLS_READRATE_DEFAULT: f64 = 2.0;
pub const HLS_BURST_SECS_DEFAULT: f64 = 90.0;
/// How far ahead of the download frontier a session may produce before it is
/// suspended — in seconds of published media, and in bytes on disk.
///
/// Both, because neither alone is a bound. 180 seconds is a few hundred
/// megabytes at a transcode rung and over a gigabyte of 4K copy, so a
/// time-only limit is not a disk contract; and a byte-only limit would starve
/// a low-bitrate stream of the reserve it could afford.
pub const HLS_AHEAD_MAX_SECS_DEFAULT: i64 = 180;
pub const HLS_AHEAD_MAX_BYTES_DEFAULT: i64 = 2 * 1024 * 1024 * 1024;
/// Media a still-starting session may always produce, whatever the client's
/// demand says.
///
/// **A starting client cannot report `active`.** The demand vocabulary is
/// derived from the player: the web client sends `hold` whenever
/// `video.paused` is true, and a `<video>` that has never received a byte is
/// paused. Apple and Android report the same shape from the same state. So
/// the first control of every session says `hold` — before playback, not
/// against it.
///
/// Honouring that hold before anything is published is a deadlock with no
/// exit. Production stops at zero, so no playlist is ever written; the
/// playlist request the client is blocked on spends the whole
/// [`PLAYLIST_WAIT_BUDGET`] and 503s; the client reports `manifestLoadTimeOut`
/// and shows "the server couldn't build the stream". The client cannot say
/// `active` until it plays, and it cannot play until this produces. Every
/// fallback to a fresh session — the transcode a refused remux escalates to,
/// most of all — died here, which turned one recoverable delivery fault into
/// a terminal one.
///
/// Startup admission is now actor-owned presentation state. Publication
/// volume cannot end the protection: only accepted Rendering progress does,
/// and the actor's non-renewing deadline bounds an abandoned client. The byte
/// limits remain active throughout because disk is a hard bound.
/// Ceiling on scratch across *all* live sessions. A per-session cap bounds one
/// runaway; it does nothing about four healthy 4K sessions filling the disk
/// between them.
pub const HLS_SCRATCH_MAX_BYTES_DEFAULT: i64 = 8 * 1024 * 1024 * 1024;
/// How long a snapshot of the ahead-window limits may serve flow control
/// before the settings are consulted again. The bound on how stale an
/// admin's change can look, and the whole cost of caching it.
const AHEAD_LIMITS_TTL: Duration = Duration::from_secs(2);
/// Repair cadence when no client request triggers flow control first. At the
/// default 2× pace this permits at most 30 seconds of additional production
/// between observations; keep the arithmetic pinned below.
const FLOW_CONTROL_REPAIR_INTERVAL: Duration = Duration::from_secs(15);

// split: begin progress
#[path = "transcode/producer/progress.rs"]
mod progress;
pub use progress::*;
// split: end progress

/// "No baseline yet". A distinct sentinel rather than `-1`, because these two
/// fields are *subtracted* — a sentinel inside the arithmetic's own range is a
/// value that can be silently differenced against a real one.
const SAMPLE_UNSET: i64 = i64::MIN;

/// A sample separated by more than this much wall clock spans a suspend or a
/// stall; dividing content by that gap reports a slowdown that never happened,
/// so such a sample re-baselines instead of contributing.
const RECENT_SAMPLE_MAX_GAP_MS: i64 = 5_000;
/// Samples closer together than this are noise -- ffmpeg emits progress about
/// twice a second and adjacent blocks carry real jitter.
const RECENT_SAMPLE_MIN_MS: i64 = 400;

// split: begin segment-index
#[path = "transcode/rolling/segment_index.rs"]
mod segment_index;
use segment_index::*;
// split: end segment-index

// split: begin flow
#[path = "transcode/rolling/flow.rs"]
mod flow;
pub use flow::*;
// split: end flow

// split: begin spawn
#[path = "transcode/producer/spawn.rs"]
mod spawn;
pub use spawn::*;
// split: end spawn

// split: begin prepublication
#[path = "transcode/rolling/prepublication.rs"]
mod prepublication;
use prepublication::*;
// split: end prepublication

// split: begin retirement
#[path = "transcode/rolling/retirement.rs"]
mod retirement;
use retirement::*;
// split: end retirement

// split: begin prepublication-executor
#[path = "transcode/producer/prepublication_executor.rs"]
mod prepublication_executor;
use prepublication_executor::*;
// split: end prepublication-executor

// split: begin attempt-child
#[path = "transcode/producer/attempt_child.rs"]
mod attempt_child;
use attempt_child::*;
// split: end attempt-child

// split: begin publication
#[path = "transcode/rolling/publication.rs"]
mod publication;
pub(crate) use publication::copy_range_startup_window_ms;
use publication::*;
// split: end publication

// split: begin session
#[path = "transcode/rolling/session.rs"]
mod session;
#[cfg(all(test, unix))]
pub async fn open_test_local_rolling_object(
    range: Arc<crate::copyrange::LocalCopyRange>,
    name: &str,
) -> std::io::Result<Option<BackingObject>> {
    RollingBacking::for_local_range(range)
        .await
        .open_object(std::path::Path::new("unused-writer-path"), name, None)
        .await
}
#[cfg(all(test, unix))]
pub async fn apply_test_local_rolling_lease(
    range: Arc<crate::copyrange::LocalCopyRange>,
    lease: &crate::playback_control::RollingLeaseSnapshot,
) -> Result<(), String> {
    RollingBacking::for_local_range(range)
        .await
        .apply_local_range_flow(lease)
        .await
        .expect("a local range owns this backing")
}
use session::*;
// split: end session

// split: begin response
#[path = "transcode/response.rs"]
mod response;
pub use response::*;
// split: end response

// split: begin media-origin
#[path = "transcode/media_origin.rs"]
mod media_origin;
pub use media_origin::*;
// split: end media-origin

// split: begin hls-codecs
#[cfg(feature = "test-support")]
pub use plurxd_media::hls_codecs::FrozenHlsCodecFacts;
use plurxd_media::hls_codecs::{copied_hls_codecs, served_copy_options};
// split: end hls-codecs

pub mod control_response;
#[cfg(target_os = "linux")]
#[path = "transcode/local_direct.rs"]
pub mod local_direct;
pub mod playlist_text;
pub mod session_description;
#[allow(dead_code)] // Finite owned actor API; ordinary Shared ingress remains closed.
#[path = "transcode/source_actor.rs"]
pub mod source_actor;
pub mod source_playback;
pub(crate) mod source_preparation;
mod source_subtitles;
pub mod start_plan;
pub mod start_response;

// split: begin cluster-adoption
#[path = "transcode/cluster_adoption.rs"]
mod cluster_adoption;
pub use cluster_adoption::*;
// split: end cluster-adoption

// split: begin session-request
#[path = "transcode/session_request.rs"]
mod session_request;
pub use session_request::*;
mod control_recipe;
pub use control_recipe::{
    candidate_request, effective_selection_from_request, grade_intent_from_request,
};
// split: end session-request

// split: begin requests
#[path = "transcode/requests.rs"]
mod requests;
use requests::*;
// split: end requests

// split: begin pretranscode-source
#[path = "transcode/pretranscode/source.rs"]
mod pretranscode_source;
pub use pretranscode_source::*;
// Old paths (PLAN.md shims): the admission types moved to crate::fragment_admission.
pub(crate) use crate::fragment_admission::{
    EncodedPreparationAdmission, FragmentAdmission, PRODUCER_POLL,
};
// split: end pretranscode-source

// split: begin pretranscode-renewal-tests
#[cfg(test)]
#[path = "transcode/tests/pretranscode_renewal.rs"]
mod pretranscode_renewal_tests;
// split: end pretranscode-renewal-tests

// split: begin pretranscode-parts
#[path = "transcode/pretranscode/parts.rs"]
mod pretranscode_parts;
pub use pretranscode_parts::*;
// split: end pretranscode-parts

// split: begin rate-control
#[path = "transcode/rate_control.rs"]
mod rate_control;
pub use rate_control::*;
// split: end rate-control

/// Live FEL reconstruction graphs one worker runs at once. Measured on a
/// Phoenix iGPU (VA-API decode, Vulkan compose, hevc_vaapi Main10): one 4K
/// FEL compose + encode sustains 1.4-1.7x real time. Concurrent graphs are not
/// measured, so a second play takes its ordinary route with the reason.
#[cfg(target_os = "linux")]
pub(crate) const LIVE_RECONSTRUCTION_SLOTS: usize = 1;

/// What the reconstructed 8.1 route does for one title on one node.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq)]
#[cfg(target_os = "linux")]
pub(crate) enum FelGate {
    Serve,
    /// The play keeps the plain conversion, with this reason.
    Decline(String),
    /// No verdict yet: ask for the title to be measured; the play keeps the
    /// plain conversion, saying it is being measured.
    Measure,
}

/// How often one node runs its stale-FEL pass (retire pre-v4 rows, then
/// list the stale titles its title loop dispatches), before the loop picks a
/// maintenance-class title.
/// The pass runs whatever the title-scan backlog, so it is time-bounded
/// instead of waiting for an empty maintenance page that a rebuilt backlog
/// never yields.
#[cfg(target_os = "linux")]
pub(crate) const FEL_STALE_PASS_INTERVAL: std::time::Duration =
    std::time::Duration::from_secs(10 * 60);

/// How long a live reconstructed 8.1 waits for a FEL qualification it has
/// asked to yield the worker's reconstruction slot. The qualification kills
/// and reaps its window children on the signal; that is well under a second.
/// The slot comes back only once those children are reaped, also when the
/// measurement was abandoned (its reaper releases it), so a child that will
/// not die costs the play its reconstructed start rather than running a
/// second graph beside it.
#[cfg(target_os = "linux")]
pub(crate) const QUALIFICATION_SLOT_YIELD: std::time::Duration = std::time::Duration::from_secs(5);

/// The reconstruction slot as a FEL qualification holds it: preemptible. A
/// live play that finds the slot taken cancels `preempt` (the qualification's
/// own cancellation) and waits for the permit. The permit is released before
/// the registration is cleared, so a racing play never sees a taken slot
/// with no one to ask.
///
/// A FEL qualification holds it until every child of the measurement is
/// reaped: the stage groups carry it, and an abandoned measurement's detached
/// reaper releases it only after the reap. The native FEL head render
/// (`native_fel.rs`) still releases it when its future is dropped.
#[cfg(target_os = "linux")]
pub(crate) struct QualificationSlot {
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    holder: Arc<std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>,
}

#[cfg(target_os = "linux")]
impl Drop for QualificationSlot {
    fn drop(&mut self) {
        let mut holder = self
            .holder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drop(self.permit.take());
        *holder = None;
    }
}

/// Node readings behind the Developer tab's FEL re-encode rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveReconstructionFacts {
    /// A FEL qualification holds the slot (a live play would preempt it).
    pub held_by_qualification: bool,
    pub device_present: bool,
    pub main10_vaapi_decode: bool,
    pub gpu_decode: bool,
    pub renderer_threads: usize,
    pub encoder_threads: usize,
    pub software_budget: usize,
    pub slots: usize,
    pub slots_in_use: usize,
}

/// How long a processed upgrade may spend rendering and verifying its first
/// window. The same 8 s the in-create qualification was allowed at most, now
/// spent after the viewer's first frame instead of before it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const PROCESSED_UPGRADE_TRIAL_BUDGET: Duration = Duration::from_secs(8);

/// Descriptive inputs to the one processed-upgrade planner. An Auto start
/// takes them from its candidate context. A start without one (a shared
/// Source's copy, or a viewer who chose Original or a manual rung) derives
/// them from its accepted capabilities, the rendition it runs and its
/// selection catalog query: [`ProcessedUpgradeAsk::accepted`].
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Debug)]
pub struct ProcessedUpgradeAsk {
    pub canonical_caps: Option<plurx_core::playback::DeviceCaps>,
    pub target_height: u32,
    pub grade: plurx_core::transcode::OutputGrade,
    pub names_processed: bool,
    pub route: plurx_core::playback::candidate::CandidateRoute,
    pub average_bps: Option<u64>,
    pub peak_bps: Option<u64>,
    pub recipe_digest: [u8; 32],
    pub required_fel_qualification: Option<PendingFelQualification>,
    pub catalog_query: Option<crate::media_pool::QualityCatalogRequest>,
    pub display_target: Option<plurx_core::transcode::dv_processing::DvDisplayTarget>,
    pub display_target_note: Option<String>,
    /// The title facts the Playback info rows report, frozen beside the
    /// display-target policy from the same probe snapshot. Observation only.
    pub dv_row_facts: Option<plurx_core::playback::dv_provenance::DvRowFacts>,
}
impl ProcessedUpgradeAsk {
    /// The ask of a start that has no Auto candidate. Nothing here is a
    /// measurement: the rate fields stay empty and the recipe digest zero,
    /// so the processed envelope is sized from the rendition's own rung and
    /// the held source rate, exactly as for a shared Source's copy.
    pub fn accepted(
        caps: plurx_core::playback::DeviceCaps,
        target_height: u32,
        grade: plurx_core::transcode::OutputGrade,
        copy: bool,
        catalog_query: crate::media_pool::QualityCatalogRequest,
    ) -> Self {
        use plurx_core::playback::candidate::CandidateRoute;
        Self {
            canonical_caps: Some(caps),
            target_height,
            grade,
            names_processed: false,
            route: if copy {
                CandidateRoute::Remux
            } else {
                CandidateRoute::Encode
            },
            average_bps: None,
            peak_bps: None,
            recipe_digest: [0; 32],
            required_fel_qualification: None,
            catalog_query: Some(catalog_query),
            display_target: None,
            display_target_note: None,
            dv_row_facts: None,
        }
    }

    pub(crate) fn from_candidate(context: &CandidateExecutionContext) -> Self {
        Self {
            canonical_caps: context.canonical_caps.clone(),
            target_height: context.selected_candidate.target_height,
            grade: context.selected_candidate.grade,
            names_processed: context.selected_candidate.processed_dv,
            route: context.selected_candidate.route,
            average_bps: context.selected_candidate.average_bps,
            peak_bps: context.selected_candidate.peak_bps,
            recipe_digest: context.recipe_digest,
            required_fel_qualification: context.required_fel_qualification.clone(),
            catalog_query: context.catalog_query.clone(),
            display_target: context.display_target,
            display_target_note: context.display_target_note.clone(),
            dv_row_facts: context.dv_row_facts.clone(),
        }
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct SourceProcessedWork {
    pub(crate) ask: ProcessedUpgradeAsk,
    pub(crate) authority: Arc<source_actor::SourceProducerAuthority>,
    pub(crate) assignment: plurx_core::sharing_source_sessions::SourceDispatchAssignment,
    pub(crate) producer: Arc<crate::prodrun::ProducerSlot>,
    pub(crate) cancel: tokio_util::sync::CancellationToken,
}

/// One verified processed upgrade: the successor request (its incarnation
/// already the staged successor's), the candidate it plays, and the exact
/// prepared root its first window was produced on.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct ProcessedUpgradeTrial {
    pub request: SessionRequest,
    pub candidate: plurx_core::playback::candidate::QualityCandidate,
    pub root: crate::vodserve::PreparedRootAdmission,
    /// Exact frame-grid entry held by a fresh trial. A reused live parent
    /// has no new private window; its existing coverage is checked on attach.
    pub prepared_window: Option<std::ops::Range<i64>>,
}

pub(crate) struct HeldProcessedUpgradeRoot {
    context: Box<CandidateExecutionContext>,
    root: crate::vodserve::PreparedRootAdmission,
    deadline: Instant,
}

/// The holder's claim on a [`HeldProcessedUpgradeRoot`]. Dropped when staging
/// ends: a root the successor's first preparation did not take is freed then
/// (its admission credit and graph allowance with it), not at a timer.
pub struct ProcessedUpgradeRootLease {
    roots: Arc<std::sync::Mutex<HashMap<String, HeldProcessedUpgradeRoot>>>,
    incarnation_id: String,
}

impl HeldProcessedUpgradeRoot {
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn into_root(self) -> crate::vodserve::PreparedRootAdmission {
        self.root
    }
}

impl Drop for ProcessedUpgradeRootLease {
    fn drop(&mut self) {
        let unclaimed = self
            .roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.incarnation_id);
        drop(unclaimed);
    }
}

pub struct TranscodeManager {
    build_label: &'static str,
    #[cfg(target_os = "linux")]
    resource_runtime: Option<Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
    #[cfg(target_os = "linux")]
    adaptive_attempts: adaptive_attempts::AdaptiveAttemptRegistry,
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    finite_planner_decode_policy: DecodePolicySnapshot,
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    finite_planner_software_threads: usize,
    #[cfg(target_os = "linux")]
    static_artifact_runs: background_static::StaticArtifactRuns,
    source_identity: Option<crate::source_custody::SourceIdentity>,
    #[cfg(unix)]
    copy_observation_dir: Option<PathBuf>,
    #[allow(dead_code)] // The private Source HTTP actor consumer is being integrated.
    source_workers: source_actor::SourceWorkerRegistry,
    #[cfg(target_os = "linux")]
    local_direct_owners: local_direct::LocalDirectOwners,
    store: Arc<dyn Store>,
    work_dir: PathBuf,
    #[cfg(target_os = "linux")]
    native_fel_head: Mutex<Option<Arc<manager_native_fel::NativeFelHead>>>,
    #[cfg(target_os = "linux")]
    native_fel_target: std::sync::Mutex<Option<manager_native_fel::FelHeadTarget>>,
    #[cfg(target_os = "linux")]
    native_fel_backend: std::sync::Mutex<Option<String>>,
    /// The VOD presentation's serving runtime (plan §2). Sessions created
    /// under `presentation:"vod"` live here rather than in `sessions`; every
    /// serving entry point dispatches to it first and falls through when the
    /// id is not one of its own.
    vod: Arc<crate::vodserve::VodServe>,
    /// Writable XDG cache inherited by ffmpeg and libraries such as fontconfig.
    runtime_cache: PathBuf,
    /// Extracted text subtitles shared with the WebVTT endpoint.
    subtitle_cache: PathBuf,
    subtitle_calls: Option<crate::cluster::calls::PeerTransport>,
    subtitle_directory: Option<crate::cluster::Directory>,
    subtitle_jobs: Option<Arc<dyn SubtitleJobs>>,
    caps: EncoderCaps,
    /// Portable decoder names inventoried from this exact ffmpeg at boot.
    decoders: Vec<String>,
    /// The diagnostic contracts this process resolved for its own FFmpeg.
    ///
    /// Handed to the manager rather than reached for, so the readiness this
    /// node publishes is computed from a value someone had to supply — and so
    /// a test can supply one. The default is the empty policy, which is the
    /// honest answer for a manager nobody told anything.
    diagnostic_policy: std::sync::Arc<crate::decoder_health::DiagnosticPolicy>,
    /// Which decoder this build was measured to select, per codec.
    ///
    /// Empty until the boot probe runs, and empty forever on a build whose
    /// codecs cannot be probed. Read only by qualified planning: naming a
    /// decoder changes an artifact's identity, and doing that for every node
    /// on the strength of a boot probe would rotate an unqualified fleet's
    /// cache for a value nothing yet enforces.
    measured_decoders: plurx_core::transcode::decoder_inventory::MeasuredDecoders,
    /// Live operator authorization for the one-shot decoder fallback. Unlike
    /// artifact qualification this changes no cache identity, so the Settings
    /// checkbox can apply immediately to attempts created after the write.
    automatic_decoder_recovery: AtomicBool,
    /// Saved operator choice; captured with one node-local compatibility
    /// report for each new immutable plan, never used as a probe gate.
    macos_video_processing_enabled: Arc<AtomicBool>,
    /// Independent operator choice for newly negotiated HEVC output.
    macos_hevc_output_enabled: AtomicBool,
    /// Serialize durable preference writes and replicated reload publication;
    /// a stale read cannot overwrite a just-saved hot value.
    macos_video_preference_update: Mutex<()>,
    macos_video_probe: Arc<crate::macos_video::MacosVideoProbe>,
    /// The manager's test points (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8), in
    /// every build. Production never fills the slot, so every point reads
    /// [`NoopTranscodeManagerHooks`] (Decision D-M8-I).
    hooks: crate::seam_hooks::HookSlot<dyn TranscodeManagerHooks>,
    /// Descriptor-bound per-source decode facts, scoped to the configured
    /// FFprobe build rather than to a mutable pathname.
    decode_facts: Arc<crate::decode_facts::DecodeFactCache>,
    decode_probe_identity: crate::system_info::DecodeProbeBinding,
    /// Scan checks still running, shared by every start of the same source.
    source_scans: manager_source_scans::SourceScans,
    candidate_production_proofs: Arc<crate::vodencode::CandidateProductionProofs>,
    /// Whole-track packet censuses this process has already proved.
    #[cfg(unix)]
    pub(crate) proven_packets: crate::copy_analysis::packet_work::ProvenPackets,
    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    processed_candidate_hints: manager_candidates::ProcessedCandidateHints,
    #[cfg(target_os = "linux")]
    processed_preparation_slot: Arc<tokio::sync::Semaphore>,
    #[cfg(target_os = "linux")]
    processed_instance_slots: Arc<tokio::sync::Semaphore>,
    /// Verified processed-upgrade roots waiting for the prepared successor
    /// they were trialled for, by its incarnation. See
    /// [`ProcessedUpgradeRootLease`].
    processed_upgrade_roots: Arc<std::sync::Mutex<HashMap<String, HeldProcessedUpgradeRoot>>>,
    /// Live FEL reconstruction (BL+EL composed on the GPU, then re-encoded):
    /// one graph per worker until concurrent reconstruction is measured. Its
    /// permit lives in the graph's runtime recipe, so it is held exactly as
    /// long as the graph that spends the GPU.
    #[cfg(target_os = "linux")]
    pub(crate) processed_reconstruction_slots: Arc<tokio::sync::Semaphore>,
    /// The FEL qualification holding the reconstruction slot, if any: its
    /// cancellation, which a live play triggers to take the slot.
    #[cfg(target_os = "linux")]
    pub(crate) reconstruction_qualification:
        Arc<std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>,
    /// This node's stale-FEL titles, dispatched one targeted turn at a time.
    #[cfg(target_os = "linux")]
    fel_requalification: std::sync::Mutex<fel_requalification::FelRequalification>,
    /// When this node last ran its stale-FEL pass.
    #[cfg(target_os = "linux")]
    fel_stale_pass_at: std::sync::Mutex<Option<std::time::Instant>>,
    /// Validated hot rate-control state. Published only after every usable
    /// family has completed its production-argument probe.
    rate_control: std::sync::RwLock<RateControlSnapshot>,
    /// The published request and its measured path coverage.
    ///
    /// Published rather than read per plan, for the same reason the rate
    /// control is: changing which paths use a different artifact name between
    /// claim and settlement would settle one identity's bytes under another's
    /// key. Each plan then intersects this stable request with its own exact
    /// measured diagnostic contract; uncovered paths keep their old identity.
    artifact_qualification: std::sync::RwLock<ArtifactQualificationReadiness>,
    /// Serializes probe → durable settings → publication. Without this, two
    /// concurrent admin PUTs can leave the store describing one request and
    /// the in-memory effective snapshot describing the other.
    rate_control_update: Mutex<()>,
    /// The tone-map graph this node proved it can run, or [`Pipeline::Cpu`]
    /// when nothing did. A per-session decision still filters it — see
    /// [`Pipeline::for_session`] — because a proven graph is a claim about the
    /// box, not about the session.
    pipeline: Pipeline,
    /// Saved node choice, activated with its tone-map graph at startup.
    encoder_override: Option<String>,
    /// The hardware budget, and what this box has learned about its own speed.
    admissions: Admissions,
    /// Where finished transcodes live, and what identifies them here. `None`
    /// until configured, which is a real state rather than a placeholder: a
    /// node with no cache root simply always misses, and every path below is
    /// written so that a miss is the ordinary case.
    cache: Option<CacheConfig>,
    shared_cache: Option<Arc<crate::shared_cache::SharedCacheCoordinator>>,
    /// Last completed cache-filesystem capacity sample. Request and scheduler
    /// paths read only this atomic projection: `statvfs` can block forever on
    /// a hard network mount and therefore belongs to one non-accumulating
    /// background worker, never the async media-serving runtime.
    scratch_bytes_free: AtomicI64,
    /// Wall-clock completion time of the free-space sample. A previously
    /// positive sample fails closed once it is too old, including while a
    /// later `statvfs` call remains stuck on a hard mount.
    scratch_sampled_at_unix_ms: AtomicI64,
    /// Even outside publication, odd while the two sample atomics change.
    /// Readers accept bytes only when both generation reads match.
    scratch_sample_generation: AtomicU64,
    /// One authoritative charge per rolling scratch incarnation. Admission,
    /// growth, retirement conversion and release all linearize here, so a
    /// session moving between the live and retired registries can no longer
    /// be counted twice — registry membership is not part of the charge.
    scratch_ledger: Arc<crate::scratch_ledger::ScratchLedger>,
    /// The configured global ceiling, published for the writers that have to
    /// consult it outside an `async` settings read — the native copy writer
    /// asks it before every object it publishes.
    scratch_cap: Arc<AtomicI64>,
    /// Rung by a scratch writer when its allocation starts or stops waiting
    /// on a refused grant. The reaper answers with a flow evaluation.
    scratch_starved: Arc<tokio::sync::Notify>,
    /// Shared with cache housekeeping. A row can say bytes exist, but only
    /// this registry can say an HTTP session on this node is using them now.
    cache_readers: crate::cachekeep::ActiveCacheReaders,
    /// Fresh, byte-verified cache facts used by speculative placement. A hard
    /// cache mount may strand one verifier, but the semaphore and pending
    /// entry ensure offers never submit a second filesystem operation behind
    /// it. Offers fail closed until the background verdict arrives.
    cache_offer_verdicts: Arc<std::sync::Mutex<HashMap<String, CacheOfferVerdict>>>,
    cache_offer_verifier: Arc<tokio::sync::Semaphore>,
    /// Arc-owned so an accepted retirement can remove its exact Session after
    /// the initiating request, reaper, or takeover future has disappeared.
    /// The detached owner never needs to retain the complete manager merely
    /// to converge one registry entry.
    sessions: Arc<Mutex<HashMap<String, Arc<Session>>>>,
    /// Read-only object owners moved here after producer retirement. They
    /// authorize only already-promised segment/init bytes and disappear at
    /// the finite RFC removal deadline; no control or flow path reads them.
    retired_presentations: RetiredPresentations,
    /// Compact selected-copy close selectors survive rich Session removal and
    /// retry their original journal operation on the existing reap cadence.
    #[cfg(target_os = "linux")]
    retired_copy_tickets:
        Arc<std::sync::Mutex<std::collections::BTreeMap<uuid::Uuid, SelectedCopyTerminalTicket>>>,
    #[cfg(target_os = "linux")]
    retired_copy_cursor: std::sync::Mutex<Option<uuid::Uuid>>,
    /// Recently retired rolling presentations remain ambiguous for delayed
    /// fire-and-forget marker beacons after their live registry row is gone.
    recent_marker_ambiguities: RecentMarkerAmbiguities,
    /// Rolling generations whose producer failed for good before first
    /// publication. The lease loop reads it to end their durable routes
    /// instead of holding them open for a takeover that would rerun the
    /// same recipe.
    terminal_producer_failures: Arc<TerminalProducerFailures>,
    /// Bounded terminal operations outlive rolling-session cleanup so an
    /// exact End can retry the original immutable durable acknowledgement
    /// after one Store-attempt window expires.
    terminal_controls: std::sync::Mutex<HashMap<String, RollingTerminalOperation>>,
    cluster_replacement_gates: Arc<ClusterReplacementGates>,
    /// Exact per-capability exclusion between late registration/resurrection
    /// and public release. Active releases retain a strong gate; an operation
    /// that began earlier retains the same gate through its final insertion,
    /// so completing the durable End cannot erase the generation change out
    /// from under a delayed adopter.
    session_release_gates: Arc<SessionReleaseGates>,
    /// Authoritative synchronous serving projection shared with AppState.
    /// Response publication never waits for the teardown watch to mirror it.
    serving_authority: crate::serving_fence::ServingAuthority,
    /// Process-local quorum serving authority. The router rejects ordinary
    /// starts before they reach the manager; this second edge closes the
    /// transition race between that check and publishing a spawned child.
    serving_ready: AtomicBool,
    /// Monotonic counterpart to `serving_ready`: the generation the fence
    /// loop last resolved. Recovery may reopen the process, but registrations
    /// admitted under an older generation still refuse themselves.
    serving_loss_generation: AtomicU64,
    /// How the current (or last) outage stands, published by
    /// `serving_fence_loop`, the one owner of the outage budget. HTTP reads
    /// it to hold a running stream's request across a short outage; nothing
    /// that reads it can spend or reset the budget.
    outage_resolution: tokio::sync::watch::Sender<crate::serving_fence::OutageResolution>,
    /// Whether `serving_fence_loop` is running to publish `outage_resolution`.
    /// Without it nothing resolves an outage, so a waiter fails fast as it
    /// did before the hold existed.
    outage_owner_active: AtomicBool,
    /// Lock-free projection for Prometheus. The session map remains the
    /// authority; every production insert/removal publishes its resulting
    /// length while holding that map's lock.
    active_session_count: Arc<AtomicUsize>,
    /// Process-local, closed-cardinality inventory of the encoder contract
    /// selected by successful session starts. These counters deliberately
    /// live beside the boot-probed caps: `/metrics` can compare what this
    /// process proved with what playback actually selected without a Store
    /// read or a request-derived label.
    codec_qualification: Arc<CodecQualificationMetrics>,
    /// Creation requests by `request_id` — reserved *before* work starts, so
    /// two concurrent creates with the same id cannot both pass the check and
    /// spawn two encoders (the check-then-act race this map used to have).
    /// Each value carries client intent, the normalized stall target, and the
    /// create state. Small by construction — a `Ready`
    /// entry is dropped as soon as its session is gone, an `InFlight` one the
    /// moment its create resolves or is abandoned, and one player instance
    /// has one in flight at a time.
    ///
    /// A `std` mutex rather than tokio's, never held across an await: the
    /// abandoned-create cleanup runs in a `Drop` impl, and `Drop` cannot
    /// await.
    requests: std::sync::Mutex<HashMap<String, RequestEntry>>,
    /// See [`ProducerTuning`]. Always the default outside tests.
    producer: ProducerTuning,
    /// Scheduled and user-requested cache producers share one writer. A queued
    /// offline request asks speculative work to stop at its next published
    /// segment boundary, then takes this gate before resuming its own claim.
    background_producer: Arc<Mutex<()>>,
    /// Shared by every heavy durable worker, independently of CPU/GPU cost.
    /// The owned guard follows the physical child through cancellation/join.
    background_heavy: Arc<tokio::sync::Semaphore>,
    /// Readable manual library jobs currently waiting for a local heavy turn.
    /// A cancelled waiter removes itself before maintenance resumes.
    interactive_library_waiters: tokio::sync::watch::Sender<usize>,
    /// Playback qualification demand waiting for the heavy lane. This reclaims
    /// maintenance work without pretending a foreground encoder is waiting.
    playback_qualification_waiters: tokio::sync::watch::Sender<usize>,
    /// A viewer's caption speech waiting for the heavy lane, which it shares
    /// with background work. A parked scan holding that lane cancels for it
    /// ([`Self::background_park_refused`]).
    progressive_speech_waiters: tokio::sync::watch::Sender<usize>,
    /// Held by the pictures of an opened video while they run beside the job
    /// that has `background_heavy`.
    pictures_beside: Arc<tokio::sync::Semaphore>,
    /// Jobs that got `background_heavy` and wait for those pictures to leave.
    pictures_asked_aside: tokio::sync::watch::Sender<usize>,
    /// When a text translation a viewer is watching last asked for a slice.
    viewer_text_asked: tokio::sync::watch::Sender<Option<std::time::Instant>>,
    offline_waiting: AtomicBool,
    /// Whether this daemon's ffmpeg can strip a Dolby Vision configuration —
    /// probed at boot ([`crate::ffmpeg::has_dovi_rpu`]).
    ///
    /// Its own field because the copy path used to derive this from the
    /// *cache config*, which happens to carry a copy of the ffmpeg version
    /// string: a node with no cache configured would answer "no dovi_rpu"
    /// whatever ffmpeg it was running, leave the DV configuration in every
    /// remux, and have browsers that cannot decode DV refuse the stream.
    dv_strippable: bool,
    /// Whether this node converts Dolby Vision Profile 7 to 8.1 in the copy
    /// pipe. Not a probe — the conversion is plurx's own code — but an
    /// operator switch, and it sits beside `dv_strippable` because the two
    /// answer the same shape of question about the same pipeline.
    dv_convertible: bool,
    /// Whether boot proved the exact software/tonemapx/software renderer used
    /// for non-backward-compatible Dolby Vision.
    dovi_reshape: bool,
    /// The hardware encoders boot proved that reshape with
    /// ([`crate::ffmpeg::measure_dovi_reshape_hardware`]). A session reads
    /// this record; it never probes a pairing itself.
    dovi_reshape_hardware: Vec<plurx_core::transcode::Encoder>,
    /// Whether this daemon's ffmpeg proved the HDR10 passthrough renderer at
    /// boot ([`crate::ffmpeg::has_dovi_passthrough`]). Its own field, and its
    /// own probe: the SDR reshape graph proves nothing about a PQ output.
    dovi_passthrough: bool,
    /// Whether boot also proved the P010 upload → QSV Main10 encode half.
    /// This is the measured route that makes the 2160p HDR10 rung realtime.
    dovi_passthrough_qsv: bool,
    hdr10_passthrough: bool,
    hdr10_passthrough_qsv: bool,
    /// The VA-API Main10 encode proof. Unlike its siblings it can turn true
    /// after boot (`recheck_hdr10_passthrough_vaapi`), never back.
    hdr10_passthrough_vaapi: AtomicBool,
    /// Per-source Profile 5 pixel proofs: remembered verdicts and the proofs
    /// in flight ([`DoviProofs`]).
    dovi_proofs: DoviProofs,
    /// The ahead-window limits, snapshotted ([`AHEAD_LIMITS_TTL`]).
    ///
    /// Flow control consults the limits on every segment publish and
    /// frontier advance — which used to mean three SQLite round-trips a
    /// time, through the store's one serialized connection, on the hottest
    /// control path the server has (review §2.6). The keys are API-settable
    /// with no UI knob, so a two-second staleness bound is invisible to an
    /// operator and removes the reads from the path entirely.
    cached_limits: std::sync::RwLock<Option<(Instant, AheadLimits)>>,
    /// Shortens [`PLAYLIST_WAIT_BUDGET`] for tests that need the deadline to
    /// actually elapse. Zero (always, in production) means the real budget —
    /// see [`TranscodeManager::playlist_wait`].
    playlist_wait_override_ms: std::sync::atomic::AtomicU64,
    /// Complete-output queue publications handed off by VOD starts. Create
    /// never waits on the catalog rebuild, source fences or replicated
    /// enqueue; [`TranscodeManager::output_enqueue_loop`] owns them.
    output_enqueue: OutputEnqueueQueue,
    /// The viewer's mid-playback "stop retaining output" choices and the
    /// complete-output rows each session's own start created, so turning it
    /// off can cancel exactly that session's work. Process-local, like the
    /// sessions it describes.
    retain_output: std::sync::Mutex<RetainOutputLedger>,
}

/// How long a mid-playback retention choice or a queued-row record is kept.
/// Longer than any one playback; bounded so the ledger cannot grow forever.
const RETAIN_OUTPUT_LEDGER_TTL: Duration = Duration::from_secs(12 * 60 * 60);
/// Hard bound on each ledger map, whatever the TTL leaves.
const RETAIN_OUTPUT_LEDGER_MAX: usize = 4096;

/// See [`TranscodeManager::stop_output_retention`].
#[derive(Default)]
pub(crate) struct RetainOutputLedger {
    /// Sessions whose viewer turned output retention off.
    refused: HashMap<String, Instant>,
    /// The complete-output job each session's start reached, whether it
    /// created the row or dedup-joined one, and when.
    queued: HashMap<String, QueuedOutput>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct QueuedOutput {
    job_id: String,
    /// This session's enqueue created the row (not a dedup join).
    created: bool,
    at: Instant,
}

/// Drop the oldest entries of `map` until at most `max` remain.
fn evict_oldest<V>(map: &mut HashMap<String, V>, max: usize, at: impl Fn(&V) -> Instant) {
    if map.len() <= max {
        return;
    }
    let mut ages = map
        .iter()
        .map(|(key, value)| (at(value), key.clone()))
        .collect::<Vec<_>>();
    ages.sort_unstable();
    for (_, key) in ages.into_iter().take(map.len() - max) {
        map.remove(&key);
    }
}

impl RetainOutputLedger {
    fn prune(&mut self, now: Instant) {
        self.refused
            .retain(|_, at| now.duration_since(*at) < RETAIN_OUTPUT_LEDGER_TTL);
        self.queued
            .retain(|_, row| now.duration_since(row.at) < RETAIN_OUTPUT_LEDGER_TTL);
    }

    /// The job `session_id` may cancel: one its own start created, that no
    /// other session on this node has joined. A row someone else shares is
    /// theirs too and stays.
    fn cancellable(&self, session_id: &str, row: &QueuedOutput) -> Option<String> {
        let shared = self
            .queued
            .iter()
            .any(|(other, joined)| other != session_id && joined.job_id == row.job_id);
        (row.created && !shared).then(|| row.job_id.clone())
    }

    /// Record the refusal; returns the job this session may cancel, if any.
    fn refuse(&mut self, session_id: &str) -> Option<String> {
        let now = Instant::now();
        self.prune(now);
        self.refused.insert(session_id.to_owned(), now);
        evict_oldest(&mut self.refused, RETAIN_OUTPUT_LEDGER_MAX, |at| *at);
        let row = self.queued.remove(session_id)?;
        self.cancellable(session_id, &row)
    }

    fn refused(&self, session_id: &str) -> bool {
        self.refused.contains_key(session_id)
    }

    /// Record the row this session's start reached. Returns the job to
    /// cancel at once when the session already refused retention.
    fn record_queued(&mut self, session_id: &str, job_id: String, created: bool) -> Option<String> {
        let now = Instant::now();
        self.prune(now);
        let row = QueuedOutput {
            job_id,
            created,
            at: now,
        };
        if self.refused.contains_key(session_id) {
            return self.cancellable(session_id, &row);
        }
        self.queued.insert(session_id.to_owned(), row);
        evict_oldest(&mut self.queued, RETAIN_OUTPUT_LEDGER_MAX, |row| row.at);
        None
    }

    /// A session that ended has nothing left to opt out of.
    fn forget(&mut self, session_id: &str) {
        self.refused.remove(session_id);
        self.queued.remove(session_id);
    }
}

#[cfg(test)]
mod retain_output_ledger_tests {
    use super::*;

    #[test]
    fn refusing_hands_back_only_an_unshared_row_this_session_created() {
        let mut ledger = RetainOutputLedger::default();
        assert_eq!(ledger.record_queued("a", "job-a".into(), true), None);
        assert_eq!(ledger.record_queued("b", "job-b".into(), true), None);
        assert!(!ledger.refused("a"));
        assert_eq!(ledger.refuse("a").as_deref(), Some("job-a"));
        assert!(ledger.refused("a"));
        assert!(!ledger.refused("b"), "another session is untouched");
        assert_eq!(
            ledger.refuse("a"),
            None,
            "idempotent: the row was handed back once"
        );
        assert_eq!(
            ledger
                .record_queued("a", "job-late".into(), true)
                .as_deref(),
            Some("job-late"),
            "a row created after the refusal is cancelled at once"
        );
        // A dedup join is never the joiner's to cancel, and a row another
        // session joined is no longer its creator's alone.
        assert_eq!(ledger.record_queued("c", "job-b".into(), false), None);
        assert_eq!(ledger.refuse("b"), None, "c shares job-b");
        assert_eq!(ledger.refuse("c"), None, "c only joined job-b");
    }

    #[test]
    fn the_ledger_evicts_its_oldest_entries_and_forgets_ended_sessions() {
        let mut ledger = RetainOutputLedger::default();
        for index in 0..=RETAIN_OUTPUT_LEDGER_MAX {
            ledger.refuse(&format!("s{index}"));
        }
        assert_eq!(ledger.refused.len(), RETAIN_OUTPUT_LEDGER_MAX);
        assert!(!ledger.refused("s0"), "the oldest goes first");
        assert!(ledger.refused(&format!("s{RETAIN_OUTPUT_LEDGER_MAX}")));
        ledger.forget(&format!("s{RETAIN_OUTPUT_LEDGER_MAX}"));
        assert!(!ledger.refused(&format!("s{RETAIN_OUTPUT_LEDGER_MAX}")));

        for index in 0..=RETAIN_OUTPUT_LEDGER_MAX {
            ledger.record_queued(&format!("q{index}"), format!("job-{index}"), true);
        }
        assert_eq!(ledger.queued.len(), RETAIN_OUTPUT_LEDGER_MAX);
        assert!(
            !ledger.queued.contains_key("q0"),
            "the oldest row goes first"
        );
        let newest = format!("q{RETAIN_OUTPUT_LEDGER_MAX}");
        assert!(ledger.queued.contains_key(&newest));
        ledger.forget(&newest);
        assert!(!ledger.queued.contains_key(&newest));
    }
}

/// Starts that may hand off before the owned worker drains. Beyond this a
/// start does not queue its preparation; the title's next start offers it.
const OUTPUT_ENQUEUE_CAPACITY: usize = 64;

/// One complete-output queue publication handed off by a VOD start.
pub(crate) struct OutputEnqueue {
    request: SessionRequest,
    file: plurx_core::domain::MediaFile,
    settings: crate::vodserve::VodSettings,
    encoding: Option<Arc<crate::vodencode::Encoding>>,
    session_id: String,
    queued_at: Instant,
}

/// Bounded hand-off from session create to the single owned enqueue worker.
pub(crate) struct OutputEnqueueQueue {
    sender: tokio::sync::mpsc::Sender<OutputEnqueue>,
    receiver: std::sync::Mutex<Option<tokio::sync::mpsc::Receiver<OutputEnqueue>>>,
}

impl OutputEnqueueQueue {
    fn new() -> Self {
        let (sender, receiver) = tokio::sync::mpsc::channel(OUTPUT_ENQUEUE_CAPACITY);
        Self {
            sender,
            receiver: std::sync::Mutex::new(Some(receiver)),
        }
    }
}

// split: begin manager-hooks
#[path = "transcode/manager_hooks.rs"]
mod manager_hooks;
#[cfg(feature = "test-support")]
pub use manager_hooks::NoopTranscodeManagerHooks;
pub(crate) use manager_hooks::*;
// split: end manager-hooks

// split: begin metrics
#[path = "transcode/metrics.rs"]
mod metrics;
pub use metrics::*;
// split: end metrics

const QUALIFICATION_ENCODERS: [Encoder; 5] = [
    Encoder::Software,
    Encoder::Nvenc,
    Encoder::Qsv,
    Encoder::Vaapi,
    Encoder::VideoToolbox,
];
const QUALIFICATION_GRADES: [OutputGrade; 2] = [OutputGrade::Sdr, OutputGrade::Hdr10];
const QUALIFICATION_PIPELINES: [Pipeline; 18] = [
    Pipeline::VppQsv,
    Pipeline::TonemapVaapi,
    Pipeline::Libplacebo,
    Pipeline::TonemapOpencl,
    Pipeline::DoviTonemapx,
    Pipeline::DoviPassthrough,
    Pipeline::Hdr10Passthrough,
    Pipeline::Cpu,
    Pipeline::LibplaceboVaapi,
    Pipeline::TonemapCuda,
    Pipeline::VtScaleSdr,
    Pipeline::VtToneMapMetal,
    Pipeline::VtScaleHdr10,
    Pipeline::DoviStrictTonemapx,
    Pipeline::VtDoviTonemapx,
    Pipeline::VtDoviMetal,
    Pipeline::DoviMetal,
    Pipeline::LibplaceboSoftware,
];

// split: begin terminal-admission
#[path = "transcode/rolling/terminal_admission.rs"]
mod terminal_admission;
use terminal_admission::*;
// split: end terminal-admission

// split: begin manager
#[path = "transcode/manager/cache.rs"]
mod manager_cache;
#[path = "transcode/manager/candidates.rs"]
mod manager_candidates;
#[cfg(feature = "test-support")]
pub use manager_candidates::assert_prepared_candidates_at_hls_admission_for_test;
#[cfg(any(test, feature = "test-support"))]
pub use manager_candidates::copy_candidate_recipe_digest;
pub use manager_candidates::{planning_hwaccel_preference, QUALITY_PLANNING_KEYS};
#[path = "transcode/content_encoding.rs"]
mod content_encoding;
#[path = "transcode/manager/construct.rs"]
mod manager_construct;
#[path = "transcode/manager/control.rs"]
mod manager_control;
#[path = "transcode/manager/create.rs"]
mod manager_create;
#[cfg(feature = "test-support")]
pub use manager_create::{
    assert_cached_output_attachment_enqueue_for_test,
    assert_first_preparation_seals_actual_choice_for_test,
};
#[path = "transcode/manager/describe.rs"]
mod manager_describe;
pub(crate) use manager_describe::CapacityLimits;
#[cfg(unix)]
#[path = "transcode/manager/local_range_start.rs"]
mod manager_local_range_start;
#[cfg(all(test, unix))]
pub(crate) use manager_local_range_start::attach_test_local_rolling_range;
#[path = "transcode/manager/maintenance.rs"]
mod manager_maintenance;
#[cfg(target_os = "linux")]
#[path = "transcode/manager/native_cra_resume.rs"]
mod manager_native_cra_resume;
#[cfg(target_os = "linux")]
#[path = "transcode/manager/native_fel.rs"]
mod manager_native_fel;
#[cfg(any(target_os = "linux", test))]
#[path = "transcode/manager/object_render_opening.rs"]
mod manager_object_render_opening;
#[path = "transcode/manager/plan.rs"]
mod manager_plan;
#[path = "transcode/manager/produce.rs"]
mod manager_produce;
#[path = "transcode/manager/publication.rs"]
mod manager_publication;
#[path = "transcode/manager/rolling_retained.rs"]
mod manager_rolling_retained;
#[path = "transcode/manager/source_scans.rs"]
mod manager_source_scans;
#[path = "transcode/manager/start.rs"]
mod manager_start;
// split: end manager

// split: begin retention
#[path = "transcode/rolling/retention.rs"]
mod retention;
pub use retention::*;
// split: end retention

// split: begin ladder
#[path = "transcode/ladder.rs"]
mod ladder;
pub use ladder::*;
// split: end ladder

#[cfg(any(test, feature = "test-support"))]
#[path = "transcode/test_mount_support.rs"]
mod test_mount_support;
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub use manager_start::rolling_busy_refusal_for_test;
#[cfg(feature = "test-support")]
pub use session::fence_refused_registration_error_for_test;
#[cfg(any(test, feature = "test-support"))]
pub use test_mount_support::activate_control_route;
#[cfg(feature = "test-support")]
pub use test_mount_support::{
    assert_planned_chain_at_ingress_for_test, media_offer_manager_for_test,
    seed_file_with_probe_at, transcoded_hls_codecs_for_plan_for_test,
    with_full_scratch_budget_for_test,
};

#[cfg(all(unix, feature = "test-support", feature = "cluster-integration-tests"))]
#[path = "transcode/rolling_grid_fixture.rs"]
mod rolling_grid_fixture;

// split: begin test-support
#[cfg(any(test, feature = "test-support"))]
#[path = "transcode/test_support.rs"]
mod test_support;
#[cfg(test)]
pub(crate) use test_support::*;
#[cfg(test)]
pub(crate) type HlsDeliveryFixture =
    test_support::HlsDeliveryFixture<test_support::MediaHlsDeliveryFixtureHost>;
#[cfg(feature = "test-support")]
pub use test_support::{
    assert_reap_loop_retirement_for_test, require_ffmpeg,
    HlsDeliveryFixture as HlsDeliveryFixtureForHost, HlsDeliveryFixtureHost,
};
// split: end test-support

// split: begin transcode-tests
#[cfg(test)]
#[path = "transcode/tests.rs"]
pub(crate) mod tests;
// split: end transcode-tests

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
        constrained_baseline: bool,
        max_wait: std::time::Duration,
    ) -> Result<crate::live_tv::LiveVideoAdmission, String> {
        let admission = TranscodeManager::admit_live_tv(
            self,
            source_height,
            codec,
            hdr,
            target_height,
            constrained_baseline,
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

#[async_trait::async_trait]
impl plurxd_telemetry::diagnostics::SnapshotTranscode for TranscodeManager {
    async fn usage(&self) -> ((usize, usize), usize) {
        (self.hardware_slots().await, self.active_sessions().await)
    }
}
