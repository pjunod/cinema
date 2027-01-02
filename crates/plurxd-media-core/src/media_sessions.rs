//! Cluster placement transport and liveness for capability-authenticated HLS.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::http::{header, HeaderName, Response, StatusCode};
use futures_util::{future::BoxFuture, stream, StreamExt};
use plurx_core::cluster::clock::{
    ClockDecision, ClockRefusal, ClusterClockGuard, OwnedClockAcquisitionTicket,
};
#[cfg(test)]
use plurx_core::cluster::membership::MembershipManager;
#[cfg(test)]
use plurx_core::domain::MEDIA_SESSION_HANDOFF_SAFETY_WINDOW_MS;
use plurx_core::domain::{
    MediaSessionActivation, MediaSessionEnd, MediaSessionProjectionCompletion, MediaSessionRenewal,
    MediaSessionRoute, MediaSessionTakeover, MediaSessionTakeoverCursor, OwnedMediaSessionLease,
    MEDIA_SESSION_PUBLICATION_BLOCKED,
};
use plurx_core::error::StoreError;
use plurx_core::store::{AppliedView, StampCheck, Store, ViewSource};
use plurx_core::transcode::OutputGrade;
use serde::{Deserialize, Serialize};
#[cfg(target_os = "linux")]
use uuid::Uuid;

use crate::cluster::calls::{
    deadline_after, PeerAuthMode, PeerResponse, PeerTransport, PeerTransportError,
};
use crate::media_pool::MediaOfferRequest;
use crate::playback_control::quality_control;
use crate::settings_changes::{Proved, SettingsChangeSource};
use crate::transcode::{
    ClusterReplacementGuard, SessionAdoptionToken, SessionKind, SessionRequest,
    SessionTakeoverStart, StartInfo, TranscodeManager,
};

pub const START_PATH: &str = "/internal/cluster/media/sessions/start";
pub const PREPARE_PATH: &str = "/internal/cluster/media/sessions/prepare";
pub const ACTIVATE_PATH: &str = "/internal/cluster/media/sessions/activate";
pub const ABORT_PATH: &str = "/internal/cluster/media/sessions/abort";
/// Versioned physical-attempt worker protocol. Store rows remain the
/// authority for phase and identity; these bodies carry no native proof.
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "The physical-attempt transport is currently entered only by Linux native workers; keep stable protocol names for unsupported-platform routing and compatibility."
    )
)]
pub const ADAPTIVE_ATTEMPT_PREPARE_PATH: &str = "/internal/cluster/media/adaptive-attempts/prepare";
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "The physical-attempt transport is currently entered only by Linux native workers; keep stable protocol names for unsupported-platform routing and compatibility."
    )
)]
pub const ADAPTIVE_ATTEMPT_ADOPT_PATH: &str = "/internal/cluster/media/adaptive-attempts/adopt";
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "The physical-attempt transport is currently entered only by Linux native workers; keep stable protocol names for unsupported-platform routing and compatibility."
    )
)]
pub const ADAPTIVE_ATTEMPT_CANCEL_PATH: &str = "/internal/cluster/media/adaptive-attempts/cancel";
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "The physical-attempt transport is currently entered only by Linux native workers; keep stable protocol names for unsupported-platform routing and compatibility."
    )
)]
pub const ADAPTIVE_ATTEMPT_STATUS_PATH: &str = "/internal/cluster/media/adaptive-attempts/status";
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "The physical-attempt transport is currently entered only by Linux native workers; keep stable protocol names for unsupported-platform routing and compatibility."
    )
)]
pub const ADAPTIVE_ATTEMPT_VERSION: u16 = 1;
pub const RELAY_PATH: &str = "/internal/cluster/media/sessions/relay";
pub const CONTROL_PATH: &str = "/internal/cluster/media/sessions/control";
pub const MAX_CONTROL_REQUEST_BYTES: usize = 96 * 1024;
#[cfg(any(target_os = "linux", test))]
pub use plurxd_media::planning::MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES;
pub const MAX_ACTIVATION_REQUEST_BYTES: usize = 128 * 1024;
pub const REMOTE_START_OWNERSHIP_HEADER: &str = "x-plurx-start-ownership";
const SOURCE_LOCATE_PATH: &str = "/internal/cluster/sharing/source/locate";
pub const SOURCE_LOCATE_FILESYSTEM_HEADER: &str = "x-plurx-source-locate";
pub const SOURCE_LOCATE_FILESYSTEM_V1: &str = "filesystem-v1";
pub const REMOTE_START_OWNERSHIP_V1: &str = "created-v1";
pub use plurxd_cluster::cluster::calls::REMOTE_START_HDR10PLUS_HEADER;
/// Durable marker carried by a prepared successor's persisted start response.
///
/// The preparation ledger authorizes media before commit. Commit removes that
/// ledger row, so this marker plus the playback pointer is the durable proof
/// that the same primed successor may continue serving while its control-plane
/// publication fence waits for predecessor projection.
pub const PREPARED_SUCCESSOR_PLAN_NOTE: &str = "prepared_quality_handoff";

const MAX_START_RESPONSE_BYTES: usize = 128 * 1024;
#[cfg(target_os = "linux")]
pub const ADAPTIVE_PREVIEW_BYTES: usize = 32 * 1024;
pub const START_DEADLINE: Duration = plurx_core::cluster::timing::media::START_DEADLINE;
pub const OWNER_ASSIGNMENT_DEADLINE: Duration =
    plurx_core::cluster::timing::media::OWNER_ASSIGNMENT_DEADLINE;
pub const ACTIVATION_STORE_DEADLINE: Duration =
    plurx_core::cluster::timing::media::ACTIVATION_STORE_DEADLINE;
const ABORT_DEADLINE: Duration = plurx_core::cluster::timing::media::ABORT_DEADLINE;
/// Post-header streaming is deliberately disjoint from the request's
/// preparation budget. A media lookup may spend almost its whole request
/// deadline before headers exist; every admitted local or relayed body then
/// gets this one bounded lifetime.
pub const MAX_ADMITTED_MEDIA_BODY_LIFETIME: Duration =
    plurx_core::cluster::timing::media::MAX_ADMITTED_MEDIA_BODY_LIFETIME;
/// How long a media response's bytes play for, in milliseconds. The node that
/// holds the segment knows it; the node the device is connected to needs it to
/// tell a slow delivery from a prompt one, and takes it off the answer.
pub const PLAYING_TIME_HEADER: &str = "x-plurx-playing-time-ms";

/// Bytes requested from storage per read while streaming a media body.
///
/// Tokio's file reader performs one blocking-pool hop per read and caps an
/// individual read at 2 MiB. Every file-backed media body shares it: direct
/// play and ranges (`serve_file_range`), both HLS pumps, offline transfers
/// and the internal fragment-index blob endpoint.
///
/// 128 KiB, not 256 KiB, on measurement (docs/streaming/MEDIA-BODY-BUFFERS.md
/// Decision 1, §5.1.1). The two sizes were indistinguishable on direct-play
/// throughput and HLS latency, and both cut storage reads 32-64x against the
/// 4 KiB default, but `ReaderStream::with_capacity` reserves the buffer
/// eagerly and tokio sizes its blocking read to match, so the size is paid by
/// every open body whatever it carries: 256 KiB cost about 1.8 MiB per
/// concurrent large body over 4 KiB, 128 KiB about 1.1 MiB.
///
/// This is a storage-efficiency number only. It is deliberately *not* the
/// unit the HLS pump proves delivery in; see `MEDIA_BODY_ACK_GRANULARITY`.
pub const MEDIA_BODY_READ_BUFFER: usize = 128 * 1024;
/// Bytes of a media body proved delivered per downstream acknowledgement.
///
/// The HLS pump counts bytes, renews the playback lease and completes an
/// object only after the body side has acknowledged a chunk, so this constant
/// *is* the resolution of that proof: the most a response can over-credit,
/// and the smallest object for which a single body poll can look like a
/// complete delivery. Keeping it at 4 KiB bounds both at 4 KiB no matter how
/// large `MEDIA_BODY_READ_BUFFER` grows -- one storage read is split into
/// this many-byte pieces, which is a refcount bump on the buffer the read
/// already filled, not a copy. Raising the read size without this split would
/// raise the proof granularity with it and let any object at or below the
/// read size commit on one poll.
pub const MEDIA_BODY_ACK_GRANULARITY: usize = 4 * 1024;
/// Longest authenticated public/relay resource envelope before response
/// headers, including accepted inter-node clock disagreement. This is the
/// playlist ceiling; segment and short-control envelopes are smaller.
pub(crate) const MAX_ADMITTED_MEDIA_PREHEADER_LIFETIME: Duration =
    plurx_core::cluster::timing::media::MAX_ADMITTED_MEDIA_PREHEADER_LIFETIME;
/// Once authoritative Store state is terminal, this outlives both the full
/// pre-header envelope and body lifetime of every response admitted under the
/// predecessor generation. Exact control projection normally settles
/// immediately; this is the crash/partition proof boundary.
pub const TERMINAL_PROJECTION_SAFETY_WINDOW: Duration =
    plurx_core::cluster::timing::media::TERMINAL_PROJECTION_SAFETY_WINDOW;
const _: () = assert!(
    TERMINAL_PROJECTION_SAFETY_WINDOW.as_secs()
        == MAX_ADMITTED_MEDIA_PREHEADER_LIFETIME.as_secs()
            + MAX_ADMITTED_MEDIA_BODY_LIFETIME.as_secs()
            + 10
);
/// Once the downstream is actively polling, a local reader or remote owner
/// that produces no next body item for this long is failed. This is an
/// upstream no-progress bound, not a refresh of the total body lifetime.
pub const MEDIA_BODY_NO_PROGRESS_TIMEOUT: Duration =
    plurx_core::cluster::timing::media::MEDIA_BODY_NO_PROGRESS_TIMEOUT;
/// A relay pump may read only this many chunks ahead of its downstream. The
/// independently driven task owns the peer response and both body timers;
/// dropping the HTTP body drops the receiver and cancels that sole owner.
const RELAY_BODY_CHANNEL_CAPACITY: usize = 2;
const LEASE_INTERVAL: Duration = plurx_core::cluster::timing::media::LEASE_INTERVAL;
pub const LEASE_TTL_MS: i64 = plurx_core::cluster::timing::media::LEASE_TTL_MS;
/// A takeover claim must survive provisional publication plus the worst-case
/// first ordinary renewal path. After that first renewal it returns to the
/// normal 12-second lease. The longer one-shot claim is an ownership fence,
/// not an inactivity or playback-progress watchdog.
const TAKEOVER_CLAIM_LEASE_TTL_MS: i64 =
    plurx_core::cluster::timing::media::TAKEOVER_CLAIM_LEASE_TTL_MS;
/// Begins on the worker before the start response leaves it, so it must
/// strictly outlive ingress placement, owner assignment, the fixed activation
/// lease, and a scheduling margin. There is no independent reconciliation or
/// confirmation watchdog: the activation transaction owns one lease deadline.
pub const REMOTE_ACTIVATION_CONFIRMATION_WINDOW: Duration =
    plurx_core::cluster::timing::media::REMOTE_ACTIVATION_CONFIRMATION_WINDOW;
const MAX_MEDIA_MILLIS: i64 = 366 * 24 * 60 * 60 * 1_000;
/// How long the route cache holds a fact it observed directly (a row this
/// process committed, or a quorum read) while this replica is not proven to
/// contain it: the serving proof's own lease, and no other clock (§4.4).
const OBSERVED_ROUTE_LEASE: Duration = plurx_core::cluster::timing::serving::QUORUM_WATERMARK_LEASE;
const MAX_ROUTE_CACHE_ENTRIES: usize = 4_096;
const MAX_CONTROL_RATE_ENTRIES: usize = 4_096;
const CONTROL_RATE_WINDOW: Duration = Duration::from_secs(1);
const CONTROL_RATE_PER_SESSION: u32 = 8;
const QUALITY_RATE_PER_SESSION: u32 = 32;
const CONTROL_RATE_GLOBAL: u32 = 512;
/// Maximum authenticated clock disagreement accepted on a relayed resource
/// deadline. This is deliberately small: it is only tolerance for wall-clock
/// conversion between workers, never extra request work minted at the owner.
const RELAY_DEADLINE_CLOCK_SKEW_ALLOWANCE: Duration =
    plurx_core::cluster::timing::media::RELAY_DEADLINE_CLOCK_SKEW_ALLOWANCE;
/// The public playlist path reserves 55 seconds for rolling startup and five
/// seconds for publication. Keep this wire-envelope ceiling synchronized with
/// that externally visible request lifetime rather than trusting a peer to
/// choose an arbitrary absolute deadline.
const RELAY_PLAYLIST_MAX_LIFETIME: Duration =
    plurx_core::cluster::timing::media::RELAY_PLAYLIST_MAX_LIFETIME;
/// Public status, subtitle-segment, and release requests only perform bounded
/// response publication/control work.
const RELAY_SHORT_MAX_LIFETIME: Duration =
    plurx_core::cluster::timing::media::RELAY_SHORT_MAX_LIFETIME;
/// A media segment can spend 30 seconds in a VOD blocked GET plus the five
/// second publication fence.
const RELAY_SEGMENT_MAX_LIFETIME: Duration =
    plurx_core::cluster::timing::media::RELAY_SEGMENT_MAX_LIFETIME;
const ROUTE_QUERY_SHARDS: usize = 32;
const ROUTE_GENERATION_SHARDS: usize = 4_096;
const ROUTE_QUERY_DEADLINE: Duration = plurx_core::cluster::timing::media::ROUTE_QUERY_DEADLINE;
const LEASE_RENEWAL_BATCH: usize = 256;
const LEASE_RENEWAL_FANOUT: usize = 16;
const LEASE_RENEWAL_DEADLINE: Duration = plurx_core::cluster::timing::media::LEASE_RENEWAL_DEADLINE;
const LEASE_RENEWAL_MIN_REMAINING_MS: i64 =
    plurx_core::cluster::timing::media::LEASE_RENEWAL_MIN_REMAINING_MS;
const MAX_STALE_SETTLEMENTS_PER_TICK: usize = 64;
const STALE_SETTLEMENT_DEADLINE: Duration =
    plurx_core::cluster::timing::media::STALE_SETTLEMENT_DEADLINE;
/// A candidate must still own the complete exact-read window. Routes closer
/// to expiry are left active so a survivor can claim them instead of a stale
/// local cleanup racing that handoff.
const STALE_SETTLEMENT_MIN_RUNWAY_MS: i64 =
    plurx_core::cluster::timing::media::STALE_SETTLEMENT_MIN_RUNWAY_MS;
const STALE_SETTLEMENT_RETRY_BACKOFF: Duration =
    plurx_core::cluster::timing::media::STALE_SETTLEMENT_RETRY_BACKOFF;
const STALE_SETTLEMENT_MAX_BACKOFF: Duration =
    plurx_core::cluster::timing::media::STALE_SETTLEMENT_MAX_BACKOFF;
/// Public DELETE admits at most this many distinct commit-unknown capabilities
/// at once. Reconciliation itself uses a much smaller fan-out below, so a
/// failed Store cannot turn the fail-closed registry into request-amplified
/// background load.
const MAX_PENDING_RELEASE_RECONCILIATIONS: usize = 128;
const RELEASE_RECONCILIATION_SHARDS: usize = 32;
const RELEASE_RECONCILIATION_FANOUT: usize = 4;
const RELEASE_RECONCILIATION_RETRY_BACKOFF: Duration =
    plurx_core::cluster::timing::media::RELEASE_RECONCILIATION_RETRY_BACKOFF;
const RELEASE_RECONCILIATION_MAX_BACKOFF: Duration =
    plurx_core::cluster::timing::media::RELEASE_RECONCILIATION_MAX_BACKOFF;
const RELEASE_CLEANUP_CAPACITY: usize = 128;
const TAKEOVER_INTERVAL: Duration = plurx_core::cluster::timing::media::TAKEOVER_INTERVAL;
const TAKEOVER_DEADLINE: Duration = plurx_core::cluster::timing::media::TAKEOVER_DEADLINE;
const TAKEOVER_BATCH: usize = 16;
const TAKEOVER_FANOUT: usize = 4;
const TAKEOVER_OVERLAP_MARGIN_MS: i64 =
    plurx_core::cluster::timing::media::TAKEOVER_OVERLAP_MARGIN_MS;
const TAKEOVER_CLEANUP_DEADLINE: Duration =
    plurx_core::cluster::timing::media::TAKEOVER_CLEANUP_DEADLINE;
/// Commit-unknown takeover settlement owns only the fixed lease proposed by
/// the CAS. Store attempts are kept short enough to make several exact reads
/// inside that lease; immediate failures back off so an unavailable Store
/// cannot become a busy loop.
const TAKEOVER_RECONCILIATION_STORE_DEADLINE: Duration =
    plurx_core::cluster::timing::media::TAKEOVER_RECONCILIATION_STORE_DEADLINE;
const TAKEOVER_RECONCILIATION_RETRY_BACKOFF: Duration =
    plurx_core::cluster::timing::media::TAKEOVER_RECONCILIATION_RETRY_BACKOFF;
/// Enough authority to finish one bounded publication mutation and still
/// reach the next ordinary lease tick, complete its owner inventory, and
/// enter the renewal Store with the full fail-closed admission window.
const TAKEOVER_PUBLICATION_MIN_RUNWAY: Duration =
    plurx_core::cluster::timing::media::TAKEOVER_PUBLICATION_MIN_RUNWAY;

fn try_admit_takeover_settlement() -> Option<tokio::sync::OwnedSemaphorePermit> {
    static SLOTS: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    Arc::clone(SLOTS.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(TAKEOVER_BATCH))))
        .try_acquire_owned()
        .ok()
}

/// Physical cleanup is independent from the durable release verdict but must
/// still have finite ownership. Saturation deliberately falls back to lease
/// loss/stale settlement instead of delaying or relabelling a committed End.
pub(crate) fn try_admit_release_cleanup() -> Option<tokio::sync::OwnedSemaphorePermit> {
    static SLOTS: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    Arc::clone(
        SLOTS.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(RELEASE_CLEANUP_CAPACITY))),
    )
    .try_acquire_owned()
    .ok()
}
/// Width of the HLS sequence range each ownership epoch gets to itself.
///
/// ffmpeg's HLS muxer carries the segment number through a C `int`, so any
/// floor above `i32::MAX` is silently truncated and the muxer writes a
/// negative filename that no allowlist accepts — every segment 404s. A
/// million-wide range keeps roughly two thousand epochs inside that ceiling,
/// which is far more failovers than one playback session can survive.
pub(crate) const TAKEOVER_SEQUENCE_STRIDE: i64 = 1_000_000;

/// Session ids whose durable route must survive a process-local transition,
/// counted rather than set-valued.
///
/// Takeover and same-player replacement both have a bounded interval where a
/// durable owner exists but the old worker is absent: takeover has not yet
/// published its adopted worker, while replacement has retired the predecessor
/// before the successor activation CAS. Overlapping attempts are ordinary, so
/// a plain set would let one guard drop un-protect another mid-settlement.
static SESSION_SETTLEMENT_PROTECTED: LazyLock<StdMutex<HashMap<String, usize>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

/// Keeps one durable session route out of stale settlement while its local
/// worker lifecycle is deliberately between generations. The lease loop must
/// neither end it for having no worker nor renew it without a frontier.
pub(crate) struct SessionSettlementGuard {
    session_id: String,
}

impl SessionSettlementGuard {
    /// Infallible by construction. A poisoned registry must not be able to
    /// turn this protection off — failing open here silently re-enables the
    /// races the guard exists to close, for the rest of the process.
    pub(crate) fn begin(session_id: &str) -> Self {
        *SESSION_SETTLEMENT_PROTECTED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(session_id.to_owned())
            .or_insert(0) += 1;
        Self {
            session_id: session_id.to_owned(),
        }
    }
}

/// Adaptive owners already have fixed controller slots. Keep their settlement
/// protection in fixed UUID storage too: no String or retained HashMap growth
/// is acquired by a finite role. Lease snapshots still allocate bounded IDs.
#[cfg(target_os = "linux")]
static ADAPTIVE_SETTLEMENT_PROTECTED: StdMutex<
    [Option<(Uuid, usize)>; crate::transcode::adaptive_attempts::MAX_LOCAL_ATTEMPTS],
> = StdMutex::new([None; crate::transcode::adaptive_attempts::MAX_LOCAL_ATTEMPTS]);

#[cfg(target_os = "linux")]
pub(crate) struct AdaptiveSessionSettlementGuard {
    session_id: Uuid,
}

#[cfg(target_os = "linux")]
impl AdaptiveSessionSettlementGuard {
    pub(crate) fn try_begin(session_id: Uuid) -> Option<Self> {
        if session_id.is_nil() {
            return None;
        }
        let mut slots = ADAPTIVE_SETTLEMENT_PROTECTED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, holders)) = slots.iter_mut().flatten().find(|(id, _)| *id == session_id) {
            *holders = holders.checked_add(1)?;
        } else {
            *slots.iter_mut().find(|slot| slot.is_none())? = Some((session_id, 1));
        }
        Some(Self { session_id })
    }
}

fn adaptive_publication_in_progress(session_id: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        Uuid::parse_str(session_id).is_ok_and(|session_id| {
            ADAPTIVE_SETTLEMENT_PROTECTED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .flatten()
                .any(|(id, _)| *id == session_id)
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = session_id;
        false
    }
}

#[cfg(target_os = "linux")]
impl Drop for AdaptiveSessionSettlementGuard {
    fn drop(&mut self) {
        let mut slots = ADAPTIVE_SETTLEMENT_PROTECTED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(slot) = slots
            .iter_mut()
            .find(|slot| slot.as_ref().is_some_and(|(id, _)| *id == self.session_id))
        else {
            return;
        };
        let Some((_, holders)) = slot else {
            return;
        };
        *holders = holders.saturating_sub(1);
        if *holders == 0 {
            *slot = None;
        }
    }
}

const TAKEOVER_BUCKETS_MS: [u64; 7] = [100, 250, 500, 1_000, 2_500, 5_000, 10_000];
/// Index into the metric arrays. Named because "2" appearing on four
/// unrelated return paths is how an operator ends up reading a histogram that
/// counts the wrong thing.
const TAKEOVER_METHOD_COPY: usize = 0;
const TAKEOVER_METHOD_TRANSCODE: usize = 1;
const TAKEOVER_METHOD_UNKNOWN: usize = 2;
const TAKEOVER_WON: usize = 0;
const TAKEOVER_LOST: usize = 1;
const TAKEOVER_SKIPPED: usize = 2;
const TAKEOVER_FAILED: usize = 3;

struct TakeoverMetrics {
    outcomes: [[AtomicU64; 4]; 3],
    buckets: [[AtomicU64; 8]; 3],
    duration_micros: [AtomicU64; 3],
}

static TAKEOVER_METRICS: LazyLock<TakeoverMetrics> = LazyLock::new(|| TakeoverMetrics {
    outcomes: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU64::new(0))),
    buckets: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU64::new(0))),
    duration_micros: std::array::from_fn(|_| AtomicU64::new(0)),
});

struct TakeoverMetricGuard {
    method: usize,
    outcome: usize,
    started: Instant,
}

/// Every process-local capability that must move together after a takeover
/// claim becomes commit-unknown. Keeping this as one move-only value makes it
/// impossible for a request deadline to drop the worker while leaving either
/// the release generation or replacement serialization behind.
struct PendingTakeoverSettlement<W = TakeoverWorkerGuard, A = SessionAdoptionToken> {
    original: MediaSessionRoute,
    claim: MediaSessionTakeover,
    provisional_id: String,
    worker: W,
    adoption: A,
    monotonic_expiry: tokio::time::Instant,
    claim_cache_generation: u64,
    metric: TakeoverMetricGuard,
}

struct TakeoverClockAdmission {
    ticket: OwnedClockAcquisitionTicket,
    monotonic_expiry: tokio::time::Instant,
}

impl TakeoverClockAdmission {
    fn claim(
        &self,
        original: &MediaSessionRoute,
        next_owner_node_id: &str,
    ) -> MediaSessionTakeover {
        let now_ms = self.ticket.now_ms();
        MediaSessionTakeover {
            incarnation_id: original.incarnation_id.clone(),
            expected_owner_node_id: original.owner_node_id.clone(),
            expected_owner_epoch: original.owner_epoch,
            next_owner_node_id: next_owner_node_id.to_owned(),
            now_ms,
            lease_expires_at_ms: now_ms.saturating_add(TAKEOVER_CLAIM_LEASE_TTL_MS),
        }
    }
}

/// `owner_node_id` is the route's current owner. Its lease expiry was written
/// by its own clock, so the owner itself must be bounded: an unobserved
/// learner that coverage excuses is never contested, and every revalidation of
/// the ticket re-checks that owner.
fn acquire_takeover_clock(
    clock: &Arc<ClusterClockGuard>,
    owner_node_id: &str,
) -> Result<TakeoverClockAdmission, ClockRefusal> {
    // Capture before the serialized wall reading so this conservative local
    // lifetime cannot outlive the original fixed caller-bound claim.
    let origin = tokio::time::Instant::now();
    let ticket = clock.acquire_owned_for_owner(ClockDecision::Takeover, owner_node_id)?;
    Ok(TakeoverClockAdmission {
        ticket,
        monotonic_expiry: origin
            + Duration::from_millis(u64::try_from(TAKEOVER_CLAIM_LEASE_TTL_MS).unwrap_or_default()),
    })
}

trait TakeoverWorkerLifecycle: Send + Sized + 'static {
    fn retain_until(&mut self, expires_at_ms: i64, monotonic_expiry: tokio::time::Instant);
    fn stop(self, reason: &'static str) -> BoxFuture<'static, ()>;
    fn stop_and_retain_until(
        self,
        reason: &'static str,
        expires_at_ms: i64,
        monotonic_expiry: tokio::time::Instant,
    ) -> BoxFuture<'static, ()>;
    fn publish(self);
}

trait TakeoverSettlementIo<A: Send + 'static, W: Send + 'static>: Sync {
    fn route_generation(&self, session_id: &str) -> u64;
    fn claim<'a>(
        &'a self,
        claim: &'a MediaSessionTakeover,
    ) -> BoxFuture<'a, Result<Option<MediaSessionRoute>, StoreError>>;
    fn replay<'a>(
        &'a self,
        claim: &'a MediaSessionTakeover,
    ) -> BoxFuture<'a, Result<Option<MediaSessionRoute>, StoreError>>;
    fn read<'a>(
        &'a self,
        incarnation_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<MediaSessionRoute>, StoreError>>;
    fn pin<'a>(
        &'a self,
        provisional_id: &'a str,
        route: &'a MediaSessionRoute,
    ) -> BoxFuture<'a, Result<bool, StoreError>>;
    fn adopt<'a>(
        &'a self,
        provisional_id: &'a str,
        durable_session_id: &'a str,
        worker: W,
        adoption: A,
    ) -> BoxFuture<'a, Result<W, W>>;
    fn renew_first<'a>(
        &'a self,
        route: &'a MediaSessionRoute,
        local_session_id: &'a str,
        lease_expires_at_ms: i64,
    ) -> BoxFuture<'a, Result<Option<MediaSessionRoute>, StoreError>>;
    fn abort_inherited_preparation<'a>(
        &'a self,
        route: &'a MediaSessionRoute,
    ) -> BoxFuture<'a, Result<(), StoreError>>;
    fn seed<'a>(&'a self, route: &'a MediaSessionRoute) -> BoxFuture<'a, ()>;
    fn cache<'a>(
        &'a self,
        route: MediaSessionRoute,
        observed_generation: u64,
    ) -> BoxFuture<'a, bool>;
}

/// Shared node-local services used by the lease and takeover paths.
#[derive(Clone)]
pub struct MediaSessionDeps {
    pub store: Arc<dyn Store>,
    pub media_sessions: Arc<MediaSessionCoordinator>,
    pub transcode: Arc<TranscodeManager>,
    pub node_id: String,
}

impl TakeoverSettlementIo<SessionAdoptionToken, TakeoverWorkerGuard> for MediaSessionDeps {
    fn route_generation(&self, session_id: &str) -> u64 {
        self.media_sessions.route_generation(session_id)
    }

    fn claim<'a>(
        &'a self,
        claim: &'a MediaSessionTakeover,
    ) -> BoxFuture<'a, Result<Option<MediaSessionRoute>, StoreError>> {
        Box::pin(self.store.claim_media_session_takeover(claim))
    }

    fn replay<'a>(
        &'a self,
        claim: &'a MediaSessionTakeover,
    ) -> BoxFuture<'a, Result<Option<MediaSessionRoute>, StoreError>> {
        Box::pin(self.store.claim_media_session_takeover(claim))
    }

    fn read<'a>(
        &'a self,
        incarnation_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<MediaSessionRoute>, StoreError>> {
        Box::pin(
            self.store
                .media_session_route_by_incarnation(incarnation_id),
        )
    }

    fn pin<'a>(
        &'a self,
        provisional_id: &'a str,
        route: &'a MediaSessionRoute,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(self.transcode.pin_shared_session(
            provisional_id,
            &route.incarnation_id,
            route.owner_epoch,
            route.lease_expires_at_ms,
        ))
    }

    fn adopt<'a>(
        &'a self,
        provisional_id: &'a str,
        durable_session_id: &'a str,
        worker: TakeoverWorkerGuard,
        adoption: SessionAdoptionToken,
    ) -> BoxFuture<'a, Result<TakeoverWorkerGuard, TakeoverWorkerGuard>> {
        Box::pin(self.transcode.adopt_session_id_with_owner(
            provisional_id,
            durable_session_id,
            adoption,
            worker,
        ))
    }

    fn renew_first<'a>(
        &'a self,
        route: &'a MediaSessionRoute,
        local_session_id: &'a str,
        lease_expires_at_ms: i64,
    ) -> BoxFuture<'a, Result<Option<MediaSessionRoute>, StoreError>> {
        Box::pin(async move {
            let local_session_id = local_session_id.to_owned();
            let frontiers = self
                .transcode
                .session_frontiers(std::slice::from_ref(&local_session_id))
                .await;
            let Some(frontier) = frontiers.get(&local_session_id) else {
                return Ok(None);
            };
            let now_ms = unix_ms();
            let renewal = MediaSessionRenewal {
                incarnation_id: route.incarnation_id.clone(),
                owner_epoch: route.owner_epoch,
                produced_playable_through_ms: frontier.produced_playable_through_ms,
                fetched_through_ms: frontier.fetched_through_ms,
                media_sequence: frontier.media_sequence,
            };
            let renewed = self
                .store
                .renew_media_sessions(
                    &self.node_id,
                    std::slice::from_ref(&renewal),
                    now_ms,
                    lease_expires_at_ms,
                )
                .await?;
            if renewed.len() != 1 || renewed[0] != route.incarnation_id {
                return Ok(None);
            }
            let mut route = route.clone();
            route.lease_expires_at_ms = lease_expires_at_ms;
            route.produced_playable_through_ms = renewal.produced_playable_through_ms;
            route.fetched_through_ms = renewal.fetched_through_ms;
            route.media_sequence = renewal.media_sequence;
            route.updated_at_ms = now_ms;
            Ok(Some(route))
        })
    }

    fn abort_inherited_preparation<'a>(
        &'a self,
        route: &'a MediaSessionRoute,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            let Some(staged) = self
                .store
                .staged_media_session_for_playback(&route.principal, &route.playback_id)
                .await?
            else {
                return Ok(());
            };
            if staged.expected_predecessor_incarnation_id != route.incarnation_id {
                return Err(StoreError::Task(
                    "takeover found a preparation for the wrong predecessor".to_owned(),
                ));
            }
            let aborted = self
                .store
                .abort_media_session_preparation(
                    &route.principal,
                    &route.playback_id,
                    &plurx_core::domain::MediaSessionPreparationAbortRequest {
                        staged_incarnation_id: staged.staged_incarnation_id.clone(),
                        expected_predecessor_owner_node_id: route.owner_node_id.clone(),
                        expected_predecessor_owner_epoch: route.owner_epoch,
                        now_ms: unix_ms(),
                    },
                )
                .await?;
            if aborted.is_some() {
                return Ok(());
            }
            let retained = self
                .store
                .staged_media_session_for_playback(&route.principal, &route.playback_id)
                .await?;
            if retained.as_ref().is_some_and(|retained| {
                retained.staged_incarnation_id == staged.staged_incarnation_id
            }) {
                return Err(StoreError::Task(
                    "takeover could not settle the inherited preparation".to_owned(),
                ));
            }
            Ok(())
        })
    }

    fn seed<'a>(&'a self, route: &'a MediaSessionRoute) -> BoxFuture<'a, ()> {
        Box::pin(self.media_sessions.seed_owned_lease(route))
    }

    fn cache<'a>(
        &'a self,
        route: MediaSessionRoute,
        observed_generation: u64,
    ) -> BoxFuture<'a, bool> {
        Box::pin(
            self.media_sessions
                .cache_route_if_generation(route, observed_generation),
        )
    }
}

/// Fail-closed cleanup owner for the provisional or adopted local worker.
/// Every normal verdict consumes this guard; cancellation or panic transfers
/// the exact worker and replacement serialization into detached teardown.
struct TakeoverWorkerGuard {
    manager: Arc<TranscodeManager>,
    local_session_id: String,
    replacement: Option<ClusterReplacementGuard>,
    settlement: Option<SessionSettlementGuard>,
    slot: Option<tokio::sync::OwnedSemaphorePermit>,
    retain_until: Option<(i64, tokio::time::Instant)>,
}

impl TakeoverWorkerGuard {
    fn new(
        manager: Arc<TranscodeManager>,
        local_session_id: String,
        replacement: ClusterReplacementGuard,
        settlement: SessionSettlementGuard,
        slot: tokio::sync::OwnedSemaphorePermit,
    ) -> Self {
        Self {
            manager,
            local_session_id,
            replacement: Some(replacement),
            settlement: Some(settlement),
            slot: Some(slot),
            retain_until: None,
        }
    }

    fn adopted(&mut self, durable_session_id: &str) {
        self.local_session_id = durable_session_id.to_owned();
    }

    fn retain_settlement_until(
        &mut self,
        expires_at_ms: i64,
        monotonic_expiry: tokio::time::Instant,
    ) {
        self.retain_until = Some((expires_at_ms, monotonic_expiry));
    }

    fn spawn_teardown(&mut self, reason: &'static str) -> Option<tokio::task::JoinHandle<()>> {
        let replacement = self.replacement.take()?;
        // From here this hold is a teardown, not a start. Nothing is waiting on
        // it, and what it is about to await — `stop_session_until` moves the
        // guard into an inner task whose `stop_session` is unbounded — is
        // exactly the shape that wedged a player before. A later open may
        // reclaim the key instead of queueing behind it.
        replacement.mark_abandoned();
        let manager = Arc::clone(&self.manager);
        let session_id = self.local_session_id.clone();
        let settlement = self.settlement.take();
        let slot = self.slot.take();
        let retain_until = self.retain_until.take();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::error!(
                session = %crate::transcode::session_log_id(&session_id),
                "runtime ended before takeover worker teardown could be scheduled"
            );
            return None;
        };
        Some(runtime.spawn(async move {
            manager
                .stop_session_until(
                    &session_id,
                    reason,
                    tokio::time::Instant::now() + TAKEOVER_CLEANUP_DEADLINE,
                    replacement,
                )
                .await;
            if let Some((expires_at_ms, monotonic_expiry)) = retain_until {
                retain_takeover_settlement_until_expiry(expires_at_ms, monotonic_expiry).await;
            }
            drop(settlement);
            drop(slot);
        }))
    }

    async fn stop(mut self, reason: &'static str) {
        // A normal caller reaches this only with a definitive loss or before
        // claim submission. Unexpected Drop retains the armed fixed lease;
        // an explicit verdict can release it immediately.
        self.retain_until = None;
        if let Some(teardown) = self.spawn_teardown(reason) {
            let _ = teardown.await;
        }
    }

    async fn stop_and_retain_until(
        mut self,
        reason: &'static str,
        expires_at_ms: i64,
        monotonic_expiry: tokio::time::Instant,
    ) {
        self.retain_settlement_until(expires_at_ms, monotonic_expiry);
        if let Some(teardown) = self.spawn_teardown(reason) {
            // The spawned owner survives cancellation of this waiter and
            // retains both guards through the winner's fixed lease.
            let _ = teardown.await;
        }
    }

    fn publish(mut self) {
        drop(self.replacement.take());
        drop(self.settlement.take());
        drop(self.slot.take());
    }
}

impl TakeoverWorkerLifecycle for TakeoverWorkerGuard {
    fn retain_until(&mut self, expires_at_ms: i64, monotonic_expiry: tokio::time::Instant) {
        self.retain_settlement_until(expires_at_ms, monotonic_expiry);
    }

    fn stop(self, reason: &'static str) -> BoxFuture<'static, ()> {
        Box::pin(TakeoverWorkerGuard::stop(self, reason))
    }

    fn stop_and_retain_until(
        self,
        reason: &'static str,
        expires_at_ms: i64,
        monotonic_expiry: tokio::time::Instant,
    ) -> BoxFuture<'static, ()> {
        Box::pin(TakeoverWorkerGuard::stop_and_retain_until(
            self,
            reason,
            expires_at_ms,
            monotonic_expiry,
        ))
    }

    fn publish(self) {
        TakeoverWorkerGuard::publish(self);
    }
}

impl crate::transcode::SessionAdoptionOwner for TakeoverWorkerGuard {
    fn adopted_session_id(&mut self, durable_session_id: &str) {
        self.adopted(durable_session_id);
    }
}

impl Drop for TakeoverWorkerGuard {
    fn drop(&mut self) {
        drop(self.spawn_teardown("media-session takeover settlement owner dropped"));
    }
}

/// Owns the creation child and its exact cleanup capability as one value.
/// Dropping a JoinHandle detaches its task, so supervisor cancellation must
/// instead abort and await that child before exact worker teardown can begin.
struct TakeoverCreationOwner<W: TakeoverWorkerLifecycle = TakeoverWorkerGuard> {
    handle: Option<tokio::task::JoinHandle<Result<StartInfo, String>>>,
    worker: Option<W>,
}

impl<W: TakeoverWorkerLifecycle> TakeoverCreationOwner<W> {
    fn new(handle: tokio::task::JoinHandle<Result<StartInfo, String>>, worker: W) -> Self {
        Self {
            handle: Some(handle),
            worker: Some(worker),
        }
    }

    async fn finish(mut self, deadline: tokio::time::Instant) -> Result<(StartInfo, W), String> {
        let outcome = tokio::time::timeout_at(
            deadline,
            self.handle
                .as_mut()
                .expect("takeover creation owner always starts armed"),
        )
        .await;
        match outcome {
            Ok(Ok(Ok(info))) => {
                drop(self.handle.take());
                let worker = self
                    .worker
                    .take()
                    .expect("successful creation retains its worker owner");
                Ok((info, worker))
            }
            Ok(Ok(Err(error))) => {
                drop(self.handle.take());
                if let Some(worker) = self.worker.take() {
                    worker.stop("media-session takeover creation failed").await;
                }
                Err(error)
            }
            Ok(Err(error)) => {
                drop(self.handle.take());
                if let Some(worker) = self.worker.take() {
                    worker
                        .stop("media-session takeover creation task failed")
                        .await;
                }
                Err(format!(
                    "media-session takeover creation task failed: {error}"
                ))
            }
            Err(_) => {
                let handle = self
                    .handle
                    .as_mut()
                    .expect("timed-out takeover creation remains owned");
                handle.abort();
                let _ = handle.await;
                drop(self.handle.take());
                if let Some(worker) = self.worker.take() {
                    worker
                        .stop("media-session takeover creation timed out")
                        .await;
                }
                Err("media-session takeover creation timed out".to_owned())
            }
        }
    }
}

impl<W: TakeoverWorkerLifecycle> Drop for TakeoverCreationOwner<W> {
    fn drop(&mut self) {
        let Some(handle) = self.handle.take() else {
            return;
        };
        let Some(worker) = self.worker.take() else {
            handle.abort();
            return;
        };
        handle.abort();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::error!("runtime ended before takeover creation could be cancelled");
            return;
        };
        runtime.spawn(async move {
            let _ = handle.await;
            worker
                .stop("media-session takeover creation owner dropped")
                .await;
        });
    }
}

#[derive(Debug, PartialEq, Eq)]
enum TakeoverClaimVerdict {
    Won(Box<MediaSessionRoute>),
    Pending,
    Lost,
}

impl TakeoverMetricGuard {
    fn new() -> Self {
        Self {
            method: TAKEOVER_METHOD_UNKNOWN,
            outcome: TAKEOVER_FAILED,
            started: Instant::now(),
        }
    }
}

impl Drop for SessionSettlementGuard {
    fn drop(&mut self) {
        let mut settling = SESSION_SETTLEMENT_PROTECTED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(holders) = settling.get_mut(&self.session_id) {
            *holders = holders.saturating_sub(1);
            if *holders == 0 {
                settling.remove(&self.session_id);
            }
        }
    }
}

pub(crate) fn settlement_protected_ids() -> HashSet<String> {
    // Snapshot both kinds under one lock order. A continuous handoff from
    // adaptive to ordinary protection must never disappear between reads.
    let ordinary = SESSION_SETTLEMENT_PROTECTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    #[cfg(target_os = "linux")]
    let adaptive = ADAPTIVE_SETTLEMENT_PROTECTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let ids: HashSet<String> = ordinary.keys().cloned().collect();
    #[cfg(target_os = "linux")]
    let ids = {
        let mut ids = ids;
        ids.extend(adaptive.iter().flatten().map(|(id, _)| id.to_string()));
        ids
    };
    #[cfg(target_os = "linux")]
    drop(adaptive);
    drop(ordinary);
    ids
}

impl Drop for TakeoverMetricGuard {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed();
        TAKEOVER_METRICS.outcomes[self.method][self.outcome].fetch_add(1, Ordering::Relaxed);
        // A lost race is another node's takeover; that node records it.
        let feature = match self.outcome {
            TAKEOVER_WON => Some((crate::cluster_features::Reason::TakenOver, "")),
            TAKEOVER_SKIPPED => Some((
                crate::cluster_features::Reason::Refused,
                "takeover skipped: clock or settlement refused it",
            )),
            TAKEOVER_FAILED => Some((crate::cluster_features::Reason::Failed, "takeover failed")),
            _ => None,
        };
        if let Some((reason, detail)) = feature {
            crate::cluster_features::record(
                crate::cluster_features::Feature::SessionTakeover,
                reason,
                detail,
            );
        }
        let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        let bucket = TAKEOVER_BUCKETS_MS
            .iter()
            .position(|bound| elapsed_ms <= *bound)
            .unwrap_or(TAKEOVER_BUCKETS_MS.len());
        TAKEOVER_METRICS.buckets[self.method][bucket].fetch_add(1, Ordering::Relaxed);
        TAKEOVER_METRICS.duration_micros[self.method].fetch_add(
            u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }
}

/// Where a session-keyed route read (`MediaSessionStore::media_session_route`)
/// was made: the playback-start E1a baseline (`PLAYBACK-START-E1-BUILD.md` §7),
/// so the "before" says which sites make the authority reads that E1c sizes
/// its route view against.
///
/// One label per decision the contract leaves open (§6.1, §12-4, §12-5), so
/// E1c can size each move on its own numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteReadSite {
    /// The cached route lookup behind media routing (`raw_route_before`):
    /// a view read since E1c, or a quorum read where the view cannot answer.
    Routing,
    /// The first status resolution (`http/hls/status.rs`, before local actor
    /// state): view-first since E1c (§12-5), with a quorum read confirming a
    /// verdict that is not active.
    StatusFirst,
    /// The post-publication half of the status pre/post bracket (stays).
    StatusBracket,
    /// Status reclassification after a relayed peer answer (stays).
    StatusReclassify,
    /// Control exchanges and other pre-mutation reads through `control_route`.
    Control,
    /// Final verdicts, ownership and terminal proofs, pre-mutation reads.
    Verdict,
    /// The fence before a claim or durable observation: the link-receipt
    /// claim, the prepared-link registration and candidate recovery (stay).
    ReceiptFence,
    /// The other link-receipt and prepared-link reads, which §6.1 lets E1c
    /// move only if this baseline shows them hot.
    ReceiptCandidate,
    /// Read-only observers (the Activity detail).
    Observer,
}

impl RouteReadSite {
    pub(crate) const ALL: [Self; 9] = [
        Self::Routing,
        Self::StatusFirst,
        Self::StatusBracket,
        Self::StatusReclassify,
        Self::Control,
        Self::Verdict,
        Self::ReceiptFence,
        Self::ReceiptCandidate,
        Self::Observer,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Routing => "routing",
            Self::StatusFirst => "status_first",
            Self::StatusBracket => "status_bracket",
            Self::StatusReclassify => "status_reclassify",
            Self::Control => "control",
            Self::Verdict => "verdict",
            Self::ReceiptFence => "receipt_fence",
            Self::ReceiptCandidate => "receipt_candidate",
            Self::Observer => "observer",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// Provenance of a refused control route read. Keep release fencing distinct
/// from backend failure without changing the caller's fail-closed policy.
#[derive(Debug)]
pub enum ControlRouteError {
    ReleasePendingBeforeRead,
    ReleasePendingAfterRead,
    AdmissionTimeout,
    LookupTimeout,
    Store(StoreError),
}

impl ControlRouteError {
    pub fn stage(&self) -> &'static str {
        match self {
            Self::ReleasePendingBeforeRead => "release_pending_before_read",
            Self::ReleasePendingAfterRead => "release_pending_after_read",
            Self::AdmissionTimeout => "admission_timeout",
            Self::LookupTimeout => "lookup_timeout",
            Self::Store(_) => "store_error",
        }
    }

    /// Only the bounded variant name is suitable for request diagnostics.
    pub fn store_error_class(&self) -> Option<&'static str> {
        let Self::Store(error) = self else {
            return None;
        };
        Some(match error {
            StoreError::Database(_) => "database",
            StoreError::Migration(_) => "migration",
            StoreError::JoinRefused(_) => "join_refused",
            StoreError::Task(_) => "task",
            StoreError::AnalysisAdmission(_) => "analysis_admission",
            StoreError::Identity(_) => "identity",
            StoreError::Credential(_) => "credential",
            StoreError::FenceRejected { .. } => "fence_rejected",
        })
    }
}

impl std::fmt::Display for ControlRouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ReleasePendingBeforeRead | Self::ReleasePendingAfterRead => {
                f.write_str("database error: media-session release reconciliation in progress")
            }
            Self::AdmissionTimeout => {
                f.write_str("database error: media-session control route admission timed out")
            }
            Self::LookupTimeout => {
                f.write_str("database error: media-session control route lookup timed out")
            }
            Self::Store(error) => std::fmt::Display::fmt(error, f),
        }
    }
}

impl std::error::Error for ControlRouteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(error) => Some(error),
            _ => None,
        }
    }
}

/// What answered a route read: a Store (quorum) read, or the applied view.
/// Only `read_media_session_route_view`'s callers (routing, status first,
/// the Activity observer) can count `view`.
const ROUTE_READ_SOURCES: [&str; 2] = ["authority", "view"];

static ROUTE_READS: [[AtomicU64; ROUTE_READ_SOURCES.len()]; RouteReadSite::ALL.len()] =
    [const { [const { AtomicU64::new(0) }; ROUTE_READ_SOURCES.len()] }; RouteReadSite::ALL.len()];

/// The one way production code reads a session-keyed route: through the
/// Store, counted by the site that asked.
pub async fn read_media_session_route<S>(
    store: &S,
    site: RouteReadSite,
    session_id: &str,
) -> Result<Option<MediaSessionRoute>, StoreError>
where
    S: plurx_core::store::MediaSessionStore + Sync + ?Sized,
{
    ROUTE_READS[site.index()][0].fetch_add(1, Ordering::Relaxed);
    store.media_session_route(session_id).await
}

mod control_authority;
pub(crate) use control_authority::verify_control_authority;
pub use control_authority::{authorize_control_exchange, classify_control_owner};

/// The one way production code reads a session-keyed route through the
/// node's applied view (E1c, §4.4), counted by the site that asked and by
/// what answered. Only ordinary routing and read-only observers may call it;
/// a fence, a final verdict or a read before a write never does
/// (`http/applied_route_inventory.rs` pins the callers).
pub async fn read_media_session_route_view(
    applied: &dyn RouteView,
    site: RouteReadSite,
    session_id: &str,
) -> Result<RouteViewAnswer, StoreError> {
    let answer = applied.route(session_id).await?;
    let source = match answer.source {
        ViewSource::Authority => 0,
        ViewSource::View => 1,
    };
    ROUTE_READS[site.index()][source].fetch_add(1, Ordering::Relaxed);
    Ok(answer)
}

/// The route cache's Authority read for an `Observed` fact past its lease,
/// counted by site as an authority read. Only `raw_route_before` calls it.
pub(crate) async fn read_media_session_route_quorum(
    applied: &dyn RouteView,
    site: RouteReadSite,
    session_id: &str,
) -> Result<Option<MediaSessionRoute>, StoreError> {
    ROUTE_READS[site.index()][0].fetch_add(1, Ordering::Relaxed);
    applied.quorum_route(session_id).await
}

/// What the route cache asks of this node's applied view (E1 §4.4). The
/// production implementation is [`AppliedView`]; unit tests drive the cache
/// through a replica double.
pub trait RouteView: Send + Sync + 'static {
    /// One route read under the view's rule: the replica when it may answer,
    /// else Authority (a quorum read on a replicated node).
    fn route<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<RouteViewAnswer, StoreError>>;
    /// Whether an entry made from an earlier view answer may still answer.
    fn check(&self, stamp: RouteStamp) -> StampCheck;
    /// [`Self::check`] without the proof and floor: whether the table moved.
    fn same_image(&self, stamp: RouteStamp) -> bool;
    /// The instant of a per-row fact, taken after the write was acknowledged
    /// or the quorum read returned.
    fn observe(&self) -> RouteFact;
    /// Whether this replica is proven to contain `fact`.
    fn floor_met(&self, fact: RouteFact) -> bool;
    /// Close the route view until `fact` is applied here, for an `Observed`
    /// entry dropped before its floor was met.
    fn hold_floor(&self, fact: RouteFact);
    /// Count one cache re-read a stale stamp caused.
    fn note_reload(&self);
    /// Whether [`Self::route`] can answer from this node's replica at all
    /// (a replica, a registered route slot, the installed principal session
    /// layout). An `Observed` fact is retired only into a view that can
    /// answer; otherwise it lives out its lease, as the cache before E1c did.
    fn answers_routes(&self) -> bool;
    /// The Authority read (a quorum read on a replicated node) that replaces
    /// an `Observed` fact whose lease ended unretired.
    fn quorum_route<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<MediaSessionRoute>, StoreError>>;
}

/// [`RouteView::route`]'s answer.
#[derive(Clone, Debug)]
pub struct RouteViewAnswer {
    pub route: Option<MediaSessionRoute>,
    /// `None` for an Authority answer and on SQLite, which hands out none.
    pub(crate) stamp: Option<RouteStamp>,
    pub(crate) source: ViewSource,
}

// RouteView crosses the daemon boundary. Keep the names and constructors
// of its cache tokens private to this module and its replica fixture.
mod route_tokens {
    use plurx_core::store::{FactInstant, ViewStamp};

    /// A view answer's stamp, as the route cache keeps it.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum RouteStamp {
        Applied(ViewStamp),
        #[cfg(any(test, feature = "test-support"))]
        Test(u64),
    }

    /// A per-row fact's instant, as the route cache keeps it.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum RouteFact {
        Applied(FactInstant),
        #[cfg(any(test, feature = "test-support"))]
        Test(u64),
    }
}
use route_tokens::{RouteFact, RouteStamp};

impl RouteView for AppliedView {
    fn route<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<RouteViewAnswer, StoreError>> {
        Box::pin(async move {
            AppliedView::route(self, session_id)
                .await
                .map(|answer| RouteViewAnswer {
                    route: answer.route,
                    stamp: answer.stamp.map(RouteStamp::Applied),
                    source: answer.source,
                })
        })
    }

    fn check(&self, stamp: RouteStamp) -> StampCheck {
        match stamp {
            RouteStamp::Applied(stamp) => AppliedView::check(self, &stamp),
            #[cfg(any(test, feature = "test-support"))]
            RouteStamp::Test(_) => StampCheck::Stale,
        }
    }

    fn same_image(&self, stamp: RouteStamp) -> bool {
        match stamp {
            RouteStamp::Applied(stamp) => AppliedView::same_image(self, &stamp),
            #[cfg(any(test, feature = "test-support"))]
            RouteStamp::Test(_) => false,
        }
    }

    fn observe(&self) -> RouteFact {
        RouteFact::Applied(AppliedView::observe(self))
    }

    fn floor_met(&self, fact: RouteFact) -> bool {
        match fact {
            RouteFact::Applied(fact) => AppliedView::floor_met(self, fact),
            #[cfg(any(test, feature = "test-support"))]
            RouteFact::Test(_) => false,
        }
    }

    fn hold_floor(&self, fact: RouteFact) {
        match fact {
            RouteFact::Applied(fact) => {
                AppliedView::hold_floor(self, plurx_core::store::AppliedTable::MediaSessions, fact);
            }
            #[cfg(any(test, feature = "test-support"))]
            RouteFact::Test(_) => {}
        }
    }

    fn note_reload(&self) {
        AppliedView::note_reload(self, plurx_core::store::AppliedTable::MediaSessions);
    }

    fn answers_routes(&self) -> bool {
        AppliedView::answers_routes(self)
    }

    fn quorum_route<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<MediaSessionRoute>, StoreError>> {
        Box::pin(AppliedView::authority_route(self, session_id))
    }
}

fn route_reads_prometheus() -> String {
    let mut out = String::from(
        "# HELP plurx_media_session_route_reads_total Session-keyed media-session route reads by the site that made them and what answered: authority is a Store read (a quorum read on a replicated node), view a node-local applied-view read (on SQLite, where the store is the only copy, a store read).\n\
         # TYPE plurx_media_session_route_reads_total counter\n",
    );
    for site in RouteReadSite::ALL {
        for (source_index, source) in ROUTE_READ_SOURCES.iter().enumerate() {
            out.push_str(&format!(
                "plurx_media_session_route_reads_total{{site=\"{}\",source=\"{source}\"}} {}\n",
                site.label(),
                ROUTE_READS[site.index()][source_index].load(Ordering::Relaxed)
            ));
        }
    }
    out
}

pub fn prometheus() -> String {
    let mut out = route_reads_prometheus();
    out.push_str(
        "# HELP plurx_media_session_takeovers_total Expired media-session takeover decisions.\n\
         # TYPE plurx_media_session_takeovers_total counter\n",
    );
    for (method_index, method) in ["copy", "transcode", "unknown"].iter().enumerate() {
        for (outcome_index, outcome) in ["won", "lost", "skipped", "failed"].iter().enumerate() {
            let count =
                TAKEOVER_METRICS.outcomes[method_index][outcome_index].load(Ordering::Relaxed);
            out.push_str(&format!(
                "plurx_media_session_takeovers_total{{method=\"{method}\",outcome=\"{outcome}\"}} {count}\n"
            ));
        }
    }
    out.push_str(
        "# HELP plurx_media_session_takeover_seconds Time spent deciding and settling a takeover.\n\
         # TYPE plurx_media_session_takeover_seconds histogram\n",
    );
    for (method_index, method) in ["copy", "transcode", "unknown"].iter().enumerate() {
        let mut cumulative = 0_u64;
        for (bucket_index, bound_ms) in TAKEOVER_BUCKETS_MS.iter().enumerate() {
            cumulative = cumulative.saturating_add(
                TAKEOVER_METRICS.buckets[method_index][bucket_index].load(Ordering::Relaxed),
            );
            out.push_str(&format!(
                "plurx_media_session_takeover_seconds_bucket{{method=\"{method}\",le=\"{}\"}} {cumulative}\n",
                *bound_ms as f64 / 1_000.0
            ));
        }
        cumulative = cumulative.saturating_add(
            TAKEOVER_METRICS.buckets[method_index][TAKEOVER_BUCKETS_MS.len()]
                .load(Ordering::Relaxed),
        );
        let sum = TAKEOVER_METRICS.duration_micros[method_index].load(Ordering::Relaxed) as f64
            / 1_000_000.0;
        out.push_str(&format!(
            "plurx_media_session_takeover_seconds_bucket{{method=\"{method}\",le=\"+Inf\"}} {cumulative}\n\
             plurx_media_session_takeover_seconds_sum{{method=\"{method}\"}} {sum}\n\
             plurx_media_session_takeover_seconds_count{{method=\"{method}\"}} {cumulative}\n"
        ));
    }
    out
}

/// Upper bounds of `plurx_media_session_route_lock_seconds`, as nanoseconds
/// and as the `le` label they render as (C-07 M5, PLEX-FACADE-PAGING §3.5
/// item 2). One array so a bound and its label cannot drift apart.
const ROUTE_LOCK_BUCKETS: [(u64, &str); 5] = [
    (10_000, "0.00001"),
    (100_000, "0.0001"),
    (1_000_000, "0.001"),
    (10_000_000, "0.01"),
    (100_000_000, "0.1"),
];
/// Upper bounds of `plurx_media_session_route_prune_entries`: how many
/// entries one eviction scan walks, up to the cache's own ceiling.
const ROUTE_PRUNE_BUCKETS: [u64; 7] =
    [0, 16, 64, 256, 1_024, 2_048, MAX_ROUTE_CACHE_ENTRIES as u64];
const ROUTE_LOOKUP_RESULTS: [&str; 5] = [
    "cache_hit",
    "single_flight_hit",
    "observed",
    "view",
    "store",
];
const ROUTE_LOCK_SITES: [&str; 4] = ["lookup", "insert", "queried_insert", "generation_insert"];

/// How `raw_route_before` answered one cached route lookup (an HLS media or
/// status GET, or a session DELETE, routed through `relay_if_remote`).
#[derive(Clone, Copy, Debug)]
enum RouteLookup {
    /// The first `cached_route` found a current `View` entry, before any
    /// single-flight shard is taken.
    CacheHit = 0,
    /// The second `cached_route`, after waiting on the lookup's
    /// `route_queries` shard, found a current `View` entry: another lookup of
    /// the same capability did the read this one would otherwise have
    /// repeated.
    SingleFlightHit = 1,
    /// An unretired `Observed` entry answered: a fact this process holds
    /// that the replica is not yet proven to contain.
    Observed = 2,
    /// A read the applied view answered locally.
    View = 3,
    /// A Store (quorum) read: the view could not answer, or an `Observed`
    /// entry outlived its lease unretired.
    Store = 4,
}

/// The four places the route-cache map mutex is taken in shipping code.
#[derive(Clone, Copy, Debug)]
enum RouteLockSite {
    /// `cached_route`.
    Lookup = 0,
    /// `cache_route_result` (activation and terminal publication).
    Insert = 1,
    /// `cache_queried_route_result` (a Store lookup's answer).
    QueriedInsert = 2,
    /// `cache_route_if_generation` (generation-checked activation).
    GenerationInsert = 3,
}

/// Route-cache instrumentation (C-07 M5, PLEX-FACADE-PAGING §3.5). It is
/// measure-only: it records around the existing lock and sweep sites and
/// changes no constant, no lock ordering and no answer.
///
/// Held per coordinator rather than in a static, so a test's exact counts
/// are moved only by the coordinator it drives (PR #462's census lesson), and
/// rendered from atomics, so a `/metrics` scrape takes no lock a segment GET
/// can hold and reads no Store.
#[derive(Debug, Default)]
pub struct RouteCacheMetrics {
    lookups: [AtomicU64; ROUTE_LOOKUP_RESULTS.len()],
    lock_buckets: [[AtomicU64; ROUTE_LOCK_BUCKETS.len() + 1]; ROUTE_LOCK_SITES.len()],
    lock_sum_nanos: [AtomicU64; ROUTE_LOCK_SITES.len()],
    prune_buckets: [AtomicU64; ROUTE_PRUNE_BUCKETS.len() + 1],
    prune_sum: AtomicU64,
    entries: AtomicU64,
}

impl RouteCacheMetrics {
    fn lookup(&self, result: RouteLookup) {
        self.lookups[result as usize].fetch_add(1, Ordering::Relaxed);
    }

    fn lock_waited(&self, site: RouteLockSite, waited: Duration) {
        let nanos = u64::try_from(waited.as_nanos()).unwrap_or(u64::MAX);
        let bucket = ROUTE_LOCK_BUCKETS
            .iter()
            .position(|(bound, _)| nanos <= *bound)
            .unwrap_or(ROUTE_LOCK_BUCKETS.len());
        self.lock_buckets[site as usize][bucket].fetch_add(1, Ordering::Relaxed);
        self.lock_sum_nanos[site as usize].fetch_add(nanos, Ordering::Relaxed);
    }

    fn pruned(&self, walked: usize) {
        let walked = u64::try_from(walked).unwrap_or(u64::MAX);
        let bucket = ROUTE_PRUNE_BUCKETS
            .iter()
            .position(|bound| walked <= *bound)
            .unwrap_or(ROUTE_PRUNE_BUCKETS.len());
        self.prune_buckets[bucket].fetch_add(1, Ordering::Relaxed);
        self.prune_sum.fetch_add(walked, Ordering::Relaxed);
    }

    fn cache_entries(&self, entries: usize) {
        self.entries.store(
            u64::try_from(entries).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    #[cfg(test)]
    fn lookups(&self, result: RouteLookup) -> u64 {
        self.lookups[result as usize].load(Ordering::Relaxed)
    }

    pub fn prometheus(&self) -> String {
        let mut out = String::from(
            "# HELP plurx_media_session_route_lookups_total Media-session route lookups through the route cache (HLS media GETs, the first status resolution, session DELETEs) by how they were answered: cache_hit and single_flight_hit a cached view answer whose stamp is still current (before and after waiting on the lookup's single-flight shard), observed a fact this process holds directly (a row it committed or a quorum read) that the replica is not yet proven to contain, view a node-local applied-view read (on SQLite the view is the store itself), store a Store (quorum) read. Cached view answers are invalidated by what the replica applies, not by a clock. Control and final-status reads bypass the cache and are not counted here.\n\
             # TYPE plurx_media_session_route_lookups_total counter\n",
        );
        for (index, result) in ROUTE_LOOKUP_RESULTS.iter().enumerate() {
            out.push_str(&format!(
                "plurx_media_session_route_lookups_total{{result=\"{result}\"}} {}\n",
                self.lookups[index].load(Ordering::Relaxed)
            ));
        }
        out.push_str(
            "# HELP plurx_media_session_route_lock_seconds Wait to acquire the route-cache map lock, by call site.\n\
             # TYPE plurx_media_session_route_lock_seconds histogram\n",
        );
        for (site_index, site) in ROUTE_LOCK_SITES.iter().enumerate() {
            let mut cumulative = 0_u64;
            for (bucket_index, (_, label)) in ROUTE_LOCK_BUCKETS.iter().enumerate() {
                cumulative = cumulative.saturating_add(
                    self.lock_buckets[site_index][bucket_index].load(Ordering::Relaxed),
                );
                out.push_str(&format!(
                    "plurx_media_session_route_lock_seconds_bucket{{site=\"{site}\",le=\"{label}\"}} {cumulative}\n"
                ));
            }
            cumulative = cumulative.saturating_add(
                self.lock_buckets[site_index][ROUTE_LOCK_BUCKETS.len()].load(Ordering::Relaxed),
            );
            let sum_nanos = self.lock_sum_nanos[site_index].load(Ordering::Relaxed);
            out.push_str(&format!(
                "plurx_media_session_route_lock_seconds_bucket{{site=\"{site}\",le=\"+Inf\"}} {cumulative}\n\
                 plurx_media_session_route_lock_seconds_sum{{site=\"{site}\"}} {}.{:09}\n\
                 plurx_media_session_route_lock_seconds_count{{site=\"{site}\"}} {cumulative}\n",
                sum_nanos / 1_000_000_000,
                sum_nanos % 1_000_000_000,
            ));
        }
        out.push_str(
            "# HELP plurx_media_session_route_prune_entries Entries walked by one eviction scan of the route cache; the scan runs under the map lock, only when an insert finds the cache full.\n\
             # TYPE plurx_media_session_route_prune_entries histogram\n",
        );
        let mut cumulative = 0_u64;
        for (bucket_index, bound) in ROUTE_PRUNE_BUCKETS.iter().enumerate() {
            cumulative =
                cumulative.saturating_add(self.prune_buckets[bucket_index].load(Ordering::Relaxed));
            out.push_str(&format!(
                "plurx_media_session_route_prune_entries_bucket{{le=\"{bound}\"}} {cumulative}\n"
            ));
        }
        cumulative = cumulative
            .saturating_add(self.prune_buckets[ROUTE_PRUNE_BUCKETS.len()].load(Ordering::Relaxed));
        out.push_str(&format!(
            "plurx_media_session_route_prune_entries_bucket{{le=\"+Inf\"}} {cumulative}\n\
             plurx_media_session_route_prune_entries_sum {}\n\
             plurx_media_session_route_prune_entries_count {cumulative}\n\
             # HELP plurx_media_session_route_cache_entries Entries in the route cache after its last change; the cache holds at most {MAX_ROUTE_CACHE_ENTRIES}. Entries carry no clock, so in steady state it sits near that ceiling, ended and absent sessions included, until evicted.\n\
             # TYPE plurx_media_session_route_cache_entries gauge\n\
             plurx_media_session_route_cache_entries {}\n",
            self.prune_sum.load(Ordering::Relaxed),
            self.entries.load(Ordering::Relaxed),
        ));
        out
    }
}

/// Times one wait for the route-cache map lock. Recorded on drop, so a wait
/// cut short by a caller's `timeout_at` is counted too, up to the moment it
/// was abandoned.
struct RouteLockWait<'a> {
    metrics: &'a RouteCacheMetrics,
    site: RouteLockSite,
    started: Instant,
}

impl Drop for RouteLockWait<'_> {
    fn drop(&mut self) {
        self.metrics.lock_waited(self.site, self.started.elapsed());
    }
}

#[derive(Clone, Copy, Debug)]
struct StaleSettlementBackoff {
    failures: u32,
    next_attempt: tokio::time::Instant,
}

#[derive(Debug)]
struct StaleSettlementResult {
    session_id: String,
    retry: Option<StaleSettlementBackoff>,
}

struct PendingReleaseReconciliation {
    failures: u32,
    next_attempt: tokio::time::Instant,
    in_flight: bool,
    route_pending: bool,
    owner_projection: Option<MediaSessionRoute>,
    /// Starts only when a definitive durable terminal route is known. Starting
    /// this at HTTP election would let a long commit-unknown interval consume
    /// the proof window while the old owner was still legitimately active.
    projection_deadline: Option<tokio::time::Instant>,
    intent: ReleaseIntent,
    settlement: Arc<ReleaseSettlement>,
}

#[derive(Clone, Copy)]
pub struct ReleaseIntent {
    pub terminal: crate::vodserve::Terminal,
    pub reason: &'static str,
}

impl ReleaseIntent {
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) const CLIENT: Self = Self {
        terminal: crate::vodserve::Terminal::Deleted,
        reason: "released by client",
    };
}

struct PendingReleaseResult {
    session_id: String,
    settlement: Arc<ReleaseSettlement>,
    intent: ReleaseIntent,
    outcome: Result<Option<MediaSessionRoute>, StoreError>,
}

pub enum ReleaseAdmission {
    Won(Arc<ReleaseSettlement>),
    Joined(Arc<ReleaseSettlement>),
    Full,
}

pub struct ReleaseSettlement {
    result: StdMutex<Option<StatusCode>>,
    settled: tokio::sync::Notify,
}

/// Move-only evidence that authoritative Store terminal state or absence was
/// published into the route cache before a process-local release gate is
/// forgotten. Only coordinator completion methods can construct it.
pub struct DurableReleaseProof {
    session_id: String,
    terminal_projection_complete: bool,
}

impl DurableReleaseProof {
    pub(crate) fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn terminal_projection_complete(&self) -> bool {
        self.terminal_projection_complete
    }
}

impl ReleaseSettlement {
    fn new() -> Self {
        Self {
            result: StdMutex::new(None),
            settled: tokio::sync::Notify::new(),
        }
    }

    fn complete(&self, status: StatusCode) {
        let mut result = self
            .result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if result.is_none() {
            *result = Some(status);
            drop(result);
            self.settled.notify_waiters();
        }
    }

    pub async fn wait(&self) -> StatusCode {
        loop {
            if let Some(status) = *self
                .result
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
            {
                return status;
            }
            let notified = self.settled.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self
                .result
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some()
            {
                continue;
            }
            notified.await;
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateCatalogContext {
    /// Descriptive inputs accepted before Copy/Encode normalization. They
    /// retain discovery provenance, never an executable or admission grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_query: Option<crate::media_pool::QualityCatalogRequest>,
    pub caps: plurx_core::playback::DeviceCaps,
    pub candidate: plurx_core::playback::candidate::QualityCandidate,
    pub binding: crate::media_pool::PlanningBinding,
}

impl CandidateCatalogContext {
    /// Recover the exact discovery scope without treating a transformed
    /// transport or decoder-only snapshot as the original client claim. The
    /// query keeps a muxed source copy its request offered: an issued split
    /// or an encode then drops that authority from the request alone.
    pub fn validated_catalog_query(
        &self,
        request: &SessionRequest,
        source_size: i64,
        source_mtime: i64,
    ) -> Option<crate::media_pool::QualityCatalogRequest> {
        let query = self.catalog_query.clone().or_else(|| {
            // Older ordinary rows can reconstruct their own delivery. A
            // processed row lost its original Copy scope when normalized;
            // missing provenance cannot be guessed from that Encode carrier.
            (!self.candidate.processed_dv).then(|| crate::media_pool::QualityCatalogRequest {
                file_id: request.file_id,
                source_size,
                source_mtime,
                caps: self.caps.clone(),
                audio_index: request.audio_index,
                audio_offset_ms: request.audio_offset_ms,
                audio_claim: request.audio_claim.clone(),
                audio_delivery: request.audio_delivery.clone(),
                subtitle_burn: request.subtitle_burn,
                presentation: request.presentation,
                copy_contract: request.kind.copy_contract(),
            })
        })?;
        query.validate().ok()?;
        (query.file_id == request.file_id
            && query.source_size == source_size
            && query.source_mtime == source_mtime
            && query.audio_index == request.audio_index
            && query.audio_offset_ms == request.audio_offset_ms
            && query.subtitle_burn == request.subtitle_burn
            && query.presentation == request.presentation
            && (query.audio_claim == request.audio_claim
                || query.offered_muxed_copy_beyond(request))
            && serde_json::to_value(&query.caps).ok()? == serde_json::to_value(&self.caps).ok()?)
        .then_some(query)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(try_from = "RemoteStartRequestWire", into = "RemoteStartRequestWire")]
pub struct RemoteStartRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_output_receiver: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_output: Option<crate::transcode::RetainedOutputFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_catalog: Option<CandidateCatalogContext>,
    /// Retained route context. Tolerated by the parser floor, never minted by
    /// it and never sufficient to authorize a worker route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_id: Option<plurx_core::playback::candidate::CandidateId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation_target: Option<plurx_core::playback::candidate::PresentationTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoder_caps: Option<crate::playback_control::DecoderCapsSnapshot>,
    pub protocol_version: i64,
    pub incarnation_id: String,
    pub principal: plurx_core::playback_principal::PlaybackPrincipal,
    pub source_size: i64,
    pub source_mtime: i64,
    /// Whether this session serves the typeless sliding playlist shape.
    ///
    /// A successor renumbers from its epoch floor and advertises none of the
    /// predecessor's segments, which RFC 8216 §6.2.1 forbids an EVENT
    /// playlist from doing. A session that was serving EVENT therefore cannot
    /// be taken over at all — and a recipe written before this field existed
    /// defaults to `false`, so it is refused rather than guessed at.
    #[serde(default)]
    pub typeless_playlist: bool,
    /// Structured following purpose delivered to and retained by every owner.
    /// This is in the worker envelope, not bolted onto the public response
    /// after placement, so takeover cannot silently turn a channel play into
    /// ordinary VOD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_channel: Option<serde_json::Value>,
    pub request: SessionRequest,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoteStartRequestWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_output_receiver: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_output: Option<crate::transcode::RetainedOutputFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_catalog: Option<CandidateCatalogContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_id: Option<plurx_core::playback::candidate::CandidateId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation_target: Option<plurx_core::playback::candidate::PresentationTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoder_caps: Option<crate::playback_control::DecoderCapsSnapshot>,
    pub protocol_version: i64,
    pub incarnation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<plurx_core::playback_principal::PlaybackPrincipal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<i64>,
    pub source_size: i64,
    pub source_mtime: i64,
    #[serde(default)]
    pub typeless_playlist: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_channel: Option<serde_json::Value>,
    pub request: SessionRequest,
}
impl TryFrom<RemoteStartRequestWire> for RemoteStartRequest {
    type Error = &'static str;
    fn try_from(wire: RemoteStartRequestWire) -> Result<Self, Self::Error> {
        let principal = remote_wire_principal(wire.principal, wire.user_id)?;
        Ok(Self {
            principal,
            retained_output_receiver: wire.retained_output_receiver,
            retained_output: wire.retained_output,
            candidate_catalog: wire.candidate_catalog,
            candidate_id: wire.candidate_id,
            presentation_target: wire.presentation_target,
            decoder_caps: wire.decoder_caps,
            protocol_version: wire.protocol_version,
            incarnation_id: wire.incarnation_id,
            source_size: wire.source_size,
            source_mtime: wire.source_mtime,
            typeless_playlist: wire.typeless_playlist,
            library_channel: wire.library_channel,
            request: wire.request,
        })
    }
}
impl From<RemoteStartRequest> for RemoteStartRequestWire {
    fn from(request: RemoteStartRequest) -> Self {
        let (principal, user_id) = match request.principal {
            plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id } => {
                (None, Some(user_id))
            }
            principal => (Some(principal), None),
        };
        Self {
            principal,
            user_id,
            retained_output_receiver: request.retained_output_receiver,
            retained_output: request.retained_output,
            candidate_catalog: request.candidate_catalog,
            candidate_id: request.candidate_id,
            presentation_target: request.presentation_target,
            decoder_caps: request.decoder_caps,
            protocol_version: request.protocol_version,
            incarnation_id: request.incarnation_id,
            source_size: request.source_size,
            source_mtime: request.source_mtime,
            typeless_playlist: request.typeless_playlist,
            library_channel: request.library_channel,
            request: request.request,
        }
    }
}

/// Current ownership is typed; retained local recipes keep their old wire shape.
/// A wire envelope must choose exactly one namespace, never supply both.
fn remote_wire_principal(
    principal: Option<plurx_core::playback_principal::PlaybackPrincipal>,
    user_id: Option<i64>,
) -> Result<plurx_core::playback_principal::PlaybackPrincipal, &'static str> {
    match (principal, user_id) {
        (Some(principal), None) if principal.valid_admission_shape() => Ok(principal),
        (None, Some(user_id)) if user_id > 0 => {
            Ok(plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id })
        }
        _ => Err("invalid remote playback ownership"),
    }
}

/// A negotiated transport envelope only. Old strict start parsers refuse
/// it, and the ordinary durable recipe retains its existing shape.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitialHardwareRemoteStart<T> {
    pub cutoff_unix_ms: i64,
    pub start: T,
}

pub fn effective_selection_from_recipe(
    recipe: &RemoteStartRequest,
    delivered_height: i64,
    dynamic_range: Option<String>,
) -> crate::playback_control::EffectiveSelection {
    let mut effective = crate::transcode::effective_selection_from_request(
        &recipe.request,
        delivered_height,
        dynamic_range,
    );
    effective.candidate_id = recipe.candidate_id;
    effective
}

pub fn target_duration_ms(recipe: &RemoteStartRequest) -> i64 {
    let seconds = match &recipe.request.kind {
        SessionKind::Copy { .. } => plurx_core::transcode::COPY_SEGMENT_MAX_SECS,
        SessionKind::Transcode { .. } => plurx_core::transcode::SEGMENT_SECONDS,
    };
    i64::from(seconds) * 1_000
}

impl RemoteStartRequest {
    pub fn is_valid(&self) -> bool {
        remote_start_envelope_is_valid(self) && worker_session_request_is_valid(&self.request)
    }

    pub fn initial_hardware_start_shape(&self) -> bool {
        self.principal.local_user_id().is_some()
            && self.library_channel.is_none()
            && self.request.presentation == crate::transcode::Presentation::Vod
            && matches!(self.request.kind, SessionKind::Transcode { .. })
            && self.request.previous_session_id.is_none()
            && self.request.reopen_reason.is_none()
            && !self.request.passive_vod
            && self.request.continuous_media.is_none()
            && self.request.subtitle_burn.is_none()
            && self.candidate_catalog.as_ref().is_some_and(|catalog| {
                !catalog.candidate.processed_dv
                    && catalog.candidate.decoder_compatible
                    && catalog.candidate.route
                        == plurx_core::playback::candidate::CandidateRoute::Encode
            })
    }

    /// Requested capacities of the selected finite software worker envelope
    /// that the original planning coordinator retains after its HTTP waiter
    /// returns. Unsupported nested production families return `None`; the
    /// caller must refuse them before admitting P. This is an application
    /// payload count, separate from Tokio/allocator-private task headers.
    #[cfg(target_os = "linux")]
    pub fn requested_heap_bytes(&self) -> Option<usize> {
        if self.retained_output.is_some()
            || self.library_channel.is_some()
            || self.request.continuous_media.is_some()
            || self.request.quality_catalog.is_some()
            || self.request.candidate_context.is_some()
            || self.principal.local_user_id().is_none()
        {
            return None;
        }
        let mut bytes = self.incarnation_id.capacity();
        bytes = bytes.checked_add(self.request.selected_finite_requested_heap_bytes()?)?;
        if let Some(catalog) = &self.candidate_catalog {
            bytes = bytes.checked_add(selected_finite_device_caps_heap_bytes(&catalog.caps)?)?;
            bytes = bytes.checked_add(
                catalog
                    .candidate
                    .planned_codec
                    .as_ref()
                    .map_or(0, String::capacity),
            )?;
            bytes = bytes.checked_add(catalog.binding.source_digest.capacity())?;
            if let Some(query) = catalog.catalog_query.as_ref() {
                bytes = bytes.checked_add(query.requested_heap_bytes()?)?;
            }
            if let Some(query) = &catalog.catalog_query {
                bytes = bytes.checked_add(query.requested_heap_bytes()?)?;
            }
        }
        if let Some(caps) = &self.decoder_caps {
            bytes = bytes.checked_add(caps.requested_heap_bytes()?)?;
        }
        Some(bytes)
    }
}

fn requested_vec_bytes<T>(values: &Vec<T>) -> Option<usize> {
    values.capacity().checked_mul(std::mem::size_of::<T>())
}

fn requested_string_vec_bytes(values: &Vec<String>) -> Option<usize> {
    let mut bytes = requested_vec_bytes(values)?;
    for value in values {
        bytes = bytes.checked_add(value.capacity())?;
    }
    Some(bytes)
}

pub(crate) fn selected_finite_device_caps_heap_bytes(
    caps: &plurx_core::playback::DeviceCaps,
) -> Option<usize> {
    // No `..`: adding any owned field forces this inventory to be reviewed.
    let plurx_core::playback::DeviceCaps {
        decoder_compaction,
        v: _,
        client,
        video,
        audio,
        audio_sinks,
        audio_sink_version: _,
        hls_audio_sample_entries,
        hls_audio_sinks,
        containers,
        transports,
        progressive_hevc_sample_entries,
        hls_hevc_sample_entries,
        hls_truehd_sample_entry,
        subtitle_overlays,
        dv_transport,
        display,
        learned_limits,
        legacy_blanket_dolby_vision: _,
        max_height: _,
    } = caps;
    let mut bytes = decoder_compaction
        .as_ref()
        .map_or(0, String::capacity)
        .checked_add(hls_truehd_sample_entry.as_ref().map_or(0, String::capacity))?;
    if let Some(client) = client {
        let plurx_core::playback::caps::ClientInfo {
            kind,
            build,
            ua,
            soc,
        } = client;
        bytes = bytes
            .checked_add(kind.capacity())?
            .checked_add(build.capacity())?
            .checked_add(ua.capacity())?
            .checked_add(soc.capacity())?;
    }
    if let Some(display) = display {
        let plurx_core::playback::caps::DisplayCaps {
            hdr: _,
            hdr10plus: _,
            dolby_vision: _,
            max_nits: _,
            peak_source: _,
            presentation_target: _,
        } = display;
    }
    bytes = bytes.checked_add(requested_vec_bytes(video)?)?;
    for entry in video {
        let plurx_core::playback::VideoCaps {
            codec,
            profiles,
            max_height: _,
            max_width: _,
            max_frame_rate: _,
            max_bitrate_bps: _,
            present,
            dv_profiles,
            packaging,
        } = entry;
        bytes = bytes
            .checked_add(codec.capacity())?
            .checked_add(requested_string_vec_bytes(profiles)?)?
            .checked_add(requested_vec_bytes(present)?)?
            .checked_add(requested_vec_bytes(dv_profiles)?)?
            .checked_add(requested_vec_bytes(packaging)?)?;
        for readable in packaging {
            bytes = bytes.checked_add(readable.container.capacity())?;
        }
    }
    bytes = bytes
        .checked_add(requested_string_vec_bytes(audio)?)?
        .checked_add(requested_string_vec_bytes(hls_audio_sample_entries)?)?;
    for sinks in [audio_sinks, hls_audio_sinks] {
        bytes = bytes.checked_add(requested_vec_bytes(sinks)?)?;
        for sink in sinks {
            let plurx_core::playback::AudioSink {
                limits: _,
                codec,
                max_channels: _,
                passthrough: _,
                sample_rates_hz,
                evidence: _,
            } = sink;
            bytes = bytes
                .checked_add(codec.capacity())?
                .checked_add(requested_vec_bytes(sample_rates_hz)?)?
                .checked_add(sink.limits_heap_bytes()?)?;
        }
    }
    for values in [containers, transports, subtitle_overlays] {
        bytes = bytes.checked_add(requested_string_vec_bytes(values)?)?;
    }
    for values in [progressive_hevc_sample_entries, hls_hevc_sample_entries]
        .into_iter()
        .flatten()
    {
        bytes = bytes.checked_add(requested_string_vec_bytes(values)?)?;
    }
    bytes = bytes
        .checked_add(dv_transport.as_ref().map_or(0, String::capacity))?
        .checked_add(requested_vec_bytes(learned_limits)?)?;
    for limit in learned_limits {
        let plurx_core::playback::LearnedLimit {
            identity,
            label,
            lost: _,
            secs: _,
            rate: _,
            at_ms: _,
        } = limit;
        bytes = bytes
            .checked_add(identity.capacity())?
            .checked_add(label.capacity())?;
    }
    Some(bytes)
}

/// Deep requested capacities of retained JSON values. Objects use the same
/// pinned Rust BTreeMap B=6 node bound as the planning snapshot projection;
/// wire length is never substituted for resident strings, vectors or nodes.
#[cfg(target_os = "linux")]
pub(crate) fn selected_finite_json_heap_bytes(value: &serde_json::Value) -> Option<usize> {
    match value {
        serde_json::Value::String(text) => Some(text.capacity()),
        serde_json::Value::Array(values) => values
            .iter()
            .try_fold(requested_vec_bytes(values)?, |bytes, value| {
                bytes.checked_add(selected_finite_json_heap_bytes(value)?)
            }),
        serde_json::Value::Object(values) => {
            let node = std::mem::size_of::<(String, serde_json::Value)>()
                .checked_mul(11)?
                .checked_add(16 * std::mem::size_of::<usize>())?;
            let bytes = if values.is_empty() {
                0
            } else {
                values.len().checked_add(1)?.checked_mul(node)?
            };
            values.iter().try_fold(bytes, |bytes, (key, value)| {
                bytes
                    .checked_add(key.capacity())?
                    .checked_add(selected_finite_json_heap_bytes(value)?)
            })
        }
        _ => Some(0),
    }
}

/// Only the pure selected static context is supported here. This never counts
/// a prepared admission or arbitrary nested request as a bounded empty value.
#[cfg(target_os = "linux")]
fn selected_finite_candidate_context_heap_bytes(
    context: &crate::transcode::CandidateExecutionContext,
) -> Option<usize> {
    let crate::transcode::CandidateExecutionContext {
        catalog_query,
        required_fel_qualification,
        ordinary_request,
        retained_output,
        display_target,
        display_target_note,
        dv_row_facts,
        canonical_caps,
        selected_candidate,
        planning_binding,
        planning_snapshot,
        owner_node_id,
        candidate_id: _,
        recipe_digest: _,
        normalized_geometry: _,
        grade: _,
        profile: _,
    } = context;
    if required_fel_qualification.is_some()
        || ordinary_request.is_some()
        || retained_output.is_some()
        || display_target.is_some()
        || display_target_note.is_some()
        // Frozen beside the display-target policy from the same probe
        // snapshot (main #4bc6527ad era): not part of a pure selected context.
        || dv_row_facts.is_some()
    {
        return None;
    }
    let caps = canonical_caps.as_ref()?;
    let crate::media_pool::PlanningBinding {
        generation: _,
        source_digest,
    } = planning_binding.as_ref()?;
    let snapshot = planning_snapshot.as_ref()?;
    let plurx_core::playback::candidate::QualityCandidate {
        planned_codec,
        id: _,
        recipe_digest: _,
        route: _,
        processed_dv: _,
        normalized_geometry: _,
        width: _,
        height: _,
        target_height: _,
        average_bps: _,
        peak_bps: _,
        grade: _,
        decoder_compatible: _,
        complete_cache: _,
        sustainable: _,
    } = selected_candidate;
    let query_bytes = match catalog_query {
        Some(query) => query.requested_heap_bytes()?,
        None => 0,
    };
    std::mem::size_of::<crate::transcode::CandidateExecutionContext>()
        .checked_add(query_bytes)?
        .checked_add(selected_finite_device_caps_heap_bytes(caps)?)?
        .checked_add(planned_codec.as_ref().map_or(0, String::capacity))?
        .checked_add(source_digest.capacity())?
        .checked_add(owner_node_id.as_ref()?.capacity())?
        .checked_add(
            std::mem::size_of::<plurx_core::store::PlaybackPlanningSnapshot>()
                + 2 * std::mem::size_of::<usize>(),
        )?
        .checked_add(
            crate::transcode::TranscodeManager::selected_planning_snapshot_heap_bytes(snapshot)?,
        )
}

#[cfg(target_os = "linux")]
impl SessionRequest {
    pub fn is_exact_adaptive_fel(&self) -> bool {
        self.is_adaptive_fel() && self.start_seconds == 0.0
    }

    pub fn is_adaptive_fel(&self) -> bool {
        self.dv_processing_destination
            == Some(plurx_core::transcode::dv_processing::DvDestination::Profile81)
            && self.presentation == crate::transcode::Presentation::Vod
            && matches!(self.kind, crate::transcode::SessionKind::Transcode { .. })
            && self.subtitle_burn.is_none()
            && self.continuous_media.is_none()
            && matches!(
                self.vod_copy_layout.as_ref(),
                None | Some(crate::transcode::VodCopyLayout::EncodedMuxed)
            )
            && self.rolling_hls_layout.is_none()
            && !self.passive_vod
    }

    pub(crate) fn selected_finite_requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self.adaptive_request_base_heap_bytes()?;
        if let Some(context) = &self.candidate_context {
            bytes = bytes.checked_add(selected_finite_candidate_context_heap_bytes(context)?)?;
        }
        Some(bytes)
    }

    /// Actual inline request fields, excluding independently retained planning.
    pub(crate) fn adaptive_request_base_heap_bytes(&self) -> Option<usize> {
        if self.continuous_media.is_some()
            || self.quality_catalog.is_some()
            || !matches!(
                self.vod_copy_layout.as_ref(),
                None | Some(crate::transcode::VodCopyLayout::EncodedMuxed)
            )
            || self.rolling_hls_layout.is_some()
        {
            return None;
        }
        let mut bytes = self
            .playback_id
            .capacity()
            .checked_add(self.request_id.as_ref().map_or(0, String::capacity))?
            .checked_add(
                self.previous_session_id
                    .as_ref()
                    .map_or(0, String::capacity),
            )?
            .checked_add(self.transport.as_ref().map_or(0, String::capacity))?
            .checked_add(self.dv_refit_digest.as_ref().map_or(0, String::capacity))?
            .checked_add(
                self.speaker_atmos_source
                    .as_ref()
                    .map_or(0, String::capacity),
            )?;
        if let Some(delivery) = &self.audio_delivery {
            bytes = bytes.checked_add(delivery.requested_heap_bytes()?)?;
        }
        if let Some(claim) = &self.audio_claim {
            bytes = bytes.checked_add(claim.requested_heap_bytes()?)?;
        }
        Some(bytes)
    }
}

fn remote_start_envelope_is_valid(request: &RemoteStartRequest) -> bool {
    request.request.continuous_media.as_ref().is_none_or(|media| {
        media.autonomous_companion.is_none_or(|companion| request.candidate_id.is_some_and(|primary| primary != companion))
            && media.family_descriptor.as_ref().is_none_or(|description| {
                request.candidate_id.is_some_and(|primary| description.video.iter().any(|row| row.candidate_id == primary))
            })
    })
        && (request.request.continuous_media.is_none() || request.library_channel.is_none())
        && request.retained_output_receiver.is_none_or(|version| version == 1)
        && (request.retained_output.is_none() || request.retained_output_receiver == Some(1))
        && request.retained_output.as_ref().is_none_or(crate::transcode::RetainedOutputFacts::valid)
        && (request.candidate_id.is_none() || request.decoder_caps.is_some() && request.candidate_catalog.is_some())
        && request.candidate_catalog.as_ref().is_none_or(|context| {
            request.candidate_id == Some(context.candidate.id) && context.candidate.identity_matches()
                && context.caps.v == 2 && context.caps.video.len() <= plurx_core::playback::MAX_CLIENT_DECODER_ENTRIES
                && context.caps.validate_audio_sinks().is_ok() && context.caps.validate_progressive_hevc_sample_entries().is_ok()
                && context.catalog_query.as_ref().is_none_or(|_| context.validated_catalog_query(
                    &request.request, request.source_size, request.source_mtime,
                ).is_some())
                && context.binding.generation >= 0 && context.binding.source_digest.len() == 64
                && context.binding.source_digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        // An explicit snapshot is a current capability constraint, including
        // on ordinary negotiated routes. Empty/all-unavailable is decoder
        // loss, not permission to fall back to legacy unconstrained dispatch.
        && request.decoder_caps.as_ref().is_none_or(|snapshot| {
            snapshot
                .video
                .iter()
                .any(|entry| entry.available && !entry.dynamic_ranges.is_empty())
        })
        && request.protocol_version == crate::media_pool::PROTOCOL_VERSION
        && uuid::Uuid::parse_str(&request.incarnation_id).is_ok()
        && request.principal.valid_admission_shape()
        && request.source_size >= 0
        && request.source_mtime >= 0
        && request.request.request_id.as_deref() == Some(request.incarnation_id.as_str())
}

/// A durable rolling-session recipe uses the same bounded field vocabulary as
/// private worker ingress, but has the legacy live presentation by design.
/// Keeping this validator separate means failover cannot accidentally widen
/// the network-facing remote-start contract beyond immutable VOD.
fn takeover_recipe_is_valid(request: &RemoteStartRequest) -> bool {
    remote_start_envelope_is_valid(request)
        && worker_session_request_fields_are_valid(&request.request)
        && (request.request.presentation == crate::transcode::Presentation::Live
            || request.request.rolling_hls_layout.is_some())
}

/// A staged prepared successor's durable recipe, as the incumbent's control
/// exchange reads it before offering the successor.
///
/// A VOD successor carries the worker-ingress contract. A rolling successor
/// (a recovery incumbent's, which stays on the rolling engine) is primed on
/// this node and never crosses worker ingress; it carries the durable rolling
/// contract takeover already reads. The caller confines the rolling arm to a
/// local owner, as staging does.
pub fn staged_successor_recipe_is_valid(request: &RemoteStartRequest, local: bool) -> bool {
    request.is_valid() || (local && takeover_recipe_is_valid(request))
}

/// The request contract shared by public ingress and private worker ingress.
///
/// The cluster envelope separately binds the internal request id to its
/// incarnation. Public idempotency keys deliberately have a wider syntax, but
/// every field that reaches a local worker must obey the same media bounds as
/// a request sent to a peer.
pub fn worker_session_request_is_valid(request: &SessionRequest) -> bool {
    worker_session_request_fields_are_valid(request)
        && request.rolling_hls_layout.is_none()
        && request.presentation == crate::transcode::Presentation::Vod
}

/// Source catalogue IDs are canonical nonnegative IDs. This validates only
/// request shape; a complete current Source witness must authorize admission.
pub fn source_session_request_is_valid(
    request: &SessionRequest,
    principal: &plurx_core::playback_principal::PlaybackPrincipal,
) -> bool {
    matches!(
        principal,
        plurx_core::playback_principal::PlaybackPrincipal::Sharing { .. }
    ) && principal.valid_admission_shape()
        && request.vod_copy_layout.is_none()
        && request.rolling_hls_layout.is_none()
        && session_request_fields_are_valid(request, true)
        && request.presentation == crate::transcode::Presentation::Vod
}

fn worker_session_request_fields_are_valid(request: &SessionRequest) -> bool {
    session_request_fields_are_valid(request, false)
}

fn session_request_fields_are_valid(request: &SessionRequest, source_ids: bool) -> bool {
    request.dv_processing_route().is_ok()
        && request.vod_copy_layout_valid()
        && request.rolling_hls_layout.as_ref().is_none_or(|layout| {
            request.vod_copy_layout.is_none()
                && request.continuous_media.is_none()
                && layout.valid()
        })
        && request
        .dv_refit_digest.as_deref().is_none_or(|digest|
            matches!(request.kind, SessionKind::Copy { convert_dolby_vision: true, .. })
                && crate::dv_refit_serving::digest_bytes(digest).is_some())
        && request
        .continuous_media
        .as_ref()
        .is_none_or(|media| media.valid_for(request))
        && (!request.passive_vod
            || (request.vod_only && request.request_id.as_deref().is_some_and(|id| !id.trim().is_empty())))
        && (!request.vod_only || request.presentation == crate::transcode::Presentation::Vod)
        && request.finite_bitrate_limit_bps.is_none_or(|limit|
            request.passive_vod && request.vod_only && (64_000..=1_000_000_000).contains(&limit))
        && request.speaker_atmos_source.as_deref().is_none_or(|version| {
            !version.is_empty()
                && version.len() <= crate::transcode::SPEAKER_ATMOS_SOURCE_MAX_BYTES
                && !version.chars().any(char::is_control)
        })
        && (request.file_id > 0 || (source_ids && request.file_id == 0))
        && !request.playback_id.trim().is_empty()
        && request.playback_id.len() <= 128
        && !request
            .playback_id
            .bytes()
            .any(|byte| matches!(byte, b'\r' | b'\n' | b'\0'))
        && request.start_seconds.is_finite()
        && request.start_seconds >= 0.0
        && request.start_seconds * 1_000.0 <= MAX_MEDIA_MILLIS as f64
        && request
            .audio_index
            .is_none_or(|index| (0..=1_024).contains(&index))
        && request.audio_delivery.as_ref().is_none_or(|audio| audio.valid_snapshot())
        && request.audio_claim.as_ref().is_none_or(|claim| claim.valid_snapshot())
        && request
            .subtitle_burn
            .is_none_or(|index| (0..=1_024).contains(&index))
        && (-15_000..=15_000).contains(&request.audio_offset_ms)
        && match &request.kind {
            SessionKind::Transcode { height } => {
                let minimum = if request.dv_processing_destination.is_some() { 32 } else { crate::transcode::MIN_HEIGHT };
                (minimum..=crate::transcode::MAX_HEIGHT).contains(height)
            }
            SessionKind::Copy { .. } => true,
        }
        && matches!(
            (&request.previous_session_id, request.reopen_reason),
            (None, None) | (Some(_), Some(_))
        )
        && request
            .previous_session_id
            .as_deref()
            .is_none_or(|value| uuid::Uuid::parse_str(value).is_ok())
        // Bounded on the peer wire too, not only at public ingress: a relayed
        // envelope reaches the durable recipe by a different door, and an
        // unbounded string there would still end up in a log line.
        && request
            .transport
            .as_deref()
            .is_none_or(crate::transcode::session_transport_is_valid)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteStartResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vod_copy_layout: Option<crate::transcode::VodCopyLayout>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolling_hls_layout: Option<crate::transcode::RollingHlsLayout>,

    /// Owner answer carried separately from the strict legacy JSON body.
    #[serde(skip)]
    pub processed_dv_profile: Option<u8>,
    /// Whether the selected processing plan reconstructs the FEL. Local to
    /// the node that holds the plan: an ingress for a remote owner falls back
    /// to the owner's effective-processing report for the indicator.
    #[serde(skip)]
    pub processed_fel: Option<bool>,
    /// Whether the owner observed HDR10+ in the served encoding. Kept outside
    /// the strict legacy Start body and relayed in its optional header.
    #[serde(skip)]
    pub hdr10plus_carried: Option<bool>,
    /// Whether that HDR10+ is generated.
    #[serde(skip)]
    pub hdr10plus_generated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_output: Option<crate::transcode::RetainedOutputFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_delivery: Option<plurx_core::playback::audio::AudioDelivery>,
    pub session_id: String,
    pub playlist_url: String,
    pub duration_ms: Option<i64>,
    pub start_seconds: f64,
    pub media_origin_seconds: f64,
    pub target_height: i64,
    pub kind: SessionKind,
    pub encoder: String,
    pub grade: OutputGrade,
    pub vod: bool,
    pub control_lease_timeout_ms: u32,
    /// Serving generation admitted by a negotiated target START. It is
    /// omitted for legacy callers so their strict response decoder keeps the
    /// original wire shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation_generation: Option<u64>,
}

pub const QUALITY_SCHEDULE_PATH: &str = "/internal/cluster/media/sessions/quality-schedule";
pub const QUALITY_SCHEDULE_MAX_BYTES: usize = 160 * 1024;
pub const QUALITY_SCHEDULE_MAX_RESPONSE_BYTES: usize =
    2 * plurx_core::playback::continuous_quality::MAX_QUALITY_LEDGER_BYTES + 8192;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualityScheduleRelayRequest {
    pub session_id: String,
    pub expected_owner_node_id: String,
    pub deadline_unix_ms: i64,
    pub request: crate::vodserve::QualityScheduleRequest,
}

pub mod processed_upgrade_wire;
pub mod retain_output;
pub mod source_link_identity;

#[cfg(any(target_os = "linux", test))]
mod adaptive_intent;
#[cfg(target_os = "linux")]
pub use plurxd_media::planning::bounded_digest as bounded_adaptive_digest;

/// Versioned adaptive preparation retains the authoritative attempt identity
/// alongside intent that the worker rederives locally before native entry.
#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptiveAttemptPrepareV1 {
    pub version: u16,
    pub claim: plurx_core::store::adaptive_resource_attempts::AttemptClaim,
    #[serde(
        default,
        skip_serializing_if = "AdaptivePreparePurpose::is_legacy_create"
    )]
    pub purpose: AdaptivePreparePurpose,
    pub recipe: RemoteStartRequest,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdaptivePreparePurpose {
    #[default]
    Create,
    WholePlannerCreate,
    DeferredFel,
}

#[cfg(target_os = "linux")]
impl AdaptivePreparePurpose {
    fn is_legacy_create(&self) -> bool {
        *self == Self::Create
    }

    pub fn is_create(self) -> bool {
        matches!(self, Self::Create | Self::WholePlannerCreate)
    }

    pub fn accepts_recipe(self, recipe: &RemoteStartRequest) -> bool {
        if self != Self::WholePlannerCreate {
            return true;
        }
        let request = &recipe.request;
        cfg!(all(target_arch = "x86_64", target_env = "gnu"))
            && request.presentation == crate::transcode::Presentation::Vod
            && matches!(request.kind, SessionKind::Transcode { .. })
            && request.start_seconds == 0.0
            && !request.hdr10
            && request.subtitle_burn.is_none()
            && request.dv_processing_destination.is_none()
            && request.continuous_media.is_none()
            && request.vod_copy_layout.is_none()
            && request.rolling_hls_layout.is_none()
            && recipe.library_channel.is_none()
    }

    pub fn bind_intent(self, recipe_digest: String) -> Result<String, String> {
        match self {
            Self::Create => Ok(recipe_digest),
            Self::WholePlannerCreate => {
                bounded_adaptive_digest(&("plurx:whole-planner-create-intent:v1", recipe_digest))
            }
            Self::DeferredFel => {
                bounded_adaptive_digest(&("plurx:deferred-fel-intent:v1", recipe_digest))
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl AdaptiveAttemptPrepareV1 {
    pub fn is_valid(&self) -> bool {
        self.version == ADAPTIVE_ATTEMPT_VERSION
            && self.recipe.is_valid()
            && self.purpose.accepts_recipe(&self.recipe)
            && (self.purpose.is_create()
                || (self.recipe.request.is_adaptive_fel()
                    && self.claim.key.validate(&self.claim.binding).is_ok()
                    && self
                        .claim
                        .binding
                        .expected_predecessor_incarnation_id
                        .is_some()
                    && self
                        .claim
                        .binding
                        .expected_predecessor_owner_epoch
                        .is_some()))
            && self.claim.binding.key == self.claim.key.request
            && self.recipe.incarnation_id == self.claim.key.route_incarnation_id.to_string()
            && self.recipe.principal == self.claim.binding.principal
            && self.recipe.request.request_id.as_deref()
                == Some(self.recipe.incarnation_id.as_str())
    }

    pub(crate) fn verify_original_intent(&mut self) -> Result<(), String> {
        let recipe_digest = self
            .recipe
            .adaptive_root_intent_digest(self.claim.binding.key.request_incarnation_id)?;
        if self.purpose.bind_intent(recipe_digest)? != self.claim.binding.intent_digest {
            return Err("adaptive worker intent digest differs from the original request".into());
        }
        Ok(())
    }
}

/// Private adaptive preparation extension only. It does not change the
/// global media protocol, legacy recipes, or ordinary serving lease TTL.
#[cfg(target_os = "linux")]
pub const ADAPTIVE_CAUSAL_PREPARE_VERSION: u16 = 2;

/// Typed code of a worker's 503 when the cluster clock refuses an original
/// grant. Retryable: the coordinator fences the registration through this
/// worker and offers the create to its next candidate.
#[cfg(target_os = "linux")]
pub const ADAPTIVE_GRANT_CLOCK_REFUSED: &str = "cluster_clock_grant_refused";

/// Only an authenticated worker's known policy refusal carries this evidence.
/// A refusal never grants capacity or proves that its original owner is closed.
#[cfg(target_os = "linux")]
pub const ADAPTIVE_TRIAL_REFUSED: &str = "adaptive_trial_refused";
#[cfg(target_os = "linux")]
const MAX_ADAPTIVE_TRIAL_REFUSAL_BYTES: usize = 1024;

#[cfg(target_os = "linux")]
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptiveTrialRefusalV1 {
    version: u16,
    code: AdaptiveTrialRefusalCode,
    message: String,
    pub(crate) reason: plurx_core::resource_policy::TrialRefusal,
}
#[cfg(target_os = "linux")]
#[derive(Debug, Serialize, Deserialize)]
enum AdaptiveTrialRefusalCode {
    #[serde(rename = "adaptive_trial_refused")]
    TrialRefused,
}
#[cfg(target_os = "linux")]
impl AdaptiveTrialRefusalV1 {
    pub fn new(reason: plurx_core::resource_policy::TrialRefusal) -> Self {
        Self {
            version: 1,
            code: AdaptiveTrialRefusalCode::TrialRefused,
            message: format!("adaptive trial refused: {reason:?}"),
            reason,
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn reason_for_test(&self) -> plurx_core::resource_policy::TrialRefusal {
        self.reason
    }

    /// Strict and bounded before allocating a diagnostic; unknown protocol
    /// versions, fields and reasons carry no policy/capacity evidence.
    pub fn decode(body: &[u8]) -> Option<Self> {
        if body.len() > MAX_ADAPTIVE_TRIAL_REFUSAL_BYTES {
            return None;
        }
        let value: Self = serde_json::from_slice(body).ok()?;
        (value.version == 1).then_some(value)
    }
    /// An invalid policy-shaped response must hold rather than bypass the
    /// policy-specific original-cleanup gate through generic 503 retry. Limit
    /// all parsing/scanning first. Oversized replies and malformed JSON objects
    /// conservatively hold, including truncated escaped codes. Valid generic
    /// objects and legacy non-JSON bodies retain their prior classification.
    pub fn invalid_response_requires_hold(body: &[u8]) -> bool {
        if body.len() > MAX_ADAPTIVE_TRIAL_REFUSAL_BYTES {
            return true;
        }
        if body
            .windows(ADAPTIVE_TRIAL_REFUSED.len())
            .any(|bytes| bytes == ADAPTIVE_TRIAL_REFUSED.as_bytes())
        {
            return true;
        }
        if body
            .iter()
            .copied()
            .find(|byte| !byte.is_ascii_whitespace())
            != Some(b'{')
        {
            return false;
        }
        // Serde decodes escaped code strings and rejects duplicate `code`
        // fields; a Value object alone would silently discard a duplicate.
        #[derive(Deserialize)]
        struct RefusalCodeHint {
            #[serde(default)]
            code: Option<serde_json::Value>,
        }
        match serde_json::from_slice::<RefusalCodeHint>(body) {
            Ok(hint) => {
                hint.code.as_ref().and_then(serde_json::Value::as_str)
                    == Some(ADAPTIVE_TRIAL_REFUSED)
            }
            Err(_) => true,
        }
    }
    pub fn into_api_error(self) -> crate::api_error::ApiError {
        crate::api_error::ApiError::typed_detail(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            ADAPTIVE_TRIAL_REFUSED,
            self.message,
            serde_json::json!({"version": self.version, "reason": self.reason}),
        )
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case", deny_unknown_fields)]
#[allow(
    clippy::large_enum_variant,
    reason = "Keep the bounded authenticated envelope inline; a Box would add another allocation beside the original request/coordinator payload."
)]
pub enum AdaptiveAttemptPrepareControlV2 {
    Register {
        version: u16,
        prepare: AdaptiveAttemptPrepareV1,
    },
    Grant {
        version: u16,
        claim: plurx_core::store::adaptive_resource_attempts::AttemptClaim,
        nonce: uuid::Uuid,
        allowance_ms: u32,
    },
}

/// An authenticated receipt for the SAME charged inert registration. W0 is
/// private worker state: neither public timestamps nor this nonce authorize
/// capacity, native work, native absence, or a ledger release.
#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptiveAttemptRegisteredV2 {
    pub version: u16,
    pub nonce: uuid::Uuid,
    pub attempt_id: uuid::Uuid,
    pub worker_instance_id: uuid::Uuid,
    pub serving_generation: u64,
}

/// Processed candidate IDs bind local source-object and executable identity.
/// The exact FEL request fixes output semantics and rate independently; each
/// worker must prove its own local recipe before reporting this contract.
#[cfg(target_os = "linux")]
pub fn same_fel_output_contract(
    requested: &plurx_core::playback::candidate::QualityCandidate,
    actual: &plurx_core::playback::candidate::QualityCandidate,
) -> bool {
    use plurx_core::playback::candidate::CandidateRoute;

    requested.identity_matches()
        && actual.identity_matches()
        && requested.route == CandidateRoute::Encode
        && actual.route == requested.route
        && requested.processed_dv
        && actual.processed_dv
        && requested.decoder_compatible
        && actual.decoder_compatible
        && requested.planned_codec.as_deref() == Some("hevc")
        && actual.planned_codec == requested.planned_codec
        && actual.grade == OutputGrade::Hdr10
        && actual.grade == requested.grade
        && actual.normalized_geometry == requested.normalized_geometry
        && actual.target_height == requested.target_height
        && actual.width == requested.width
        && actual.height == requested.height
        && requested.average_bps.is_some_and(|rate| rate > 0)
        && actual.average_bps == requested.average_bps
        && requested.peak_bps.is_some_and(|rate| rate > 0)
        && actual.peak_bps == requested.peak_bps
        // Previous production/cache observations do not travel with the
        // request. This response describes a fresh verified window only.
        && !actual.complete_cache
        && actual.sustainable
}

/// A cold Auto request binds the incumbent description and requested
/// processing, not a hypothetical processed candidate. The ordinary recipe
/// supplies the raster ceiling; the independently verified worker returns its
/// actual bounded HEVC rate for normal post-preparation link admission.
#[cfg(target_os = "linux")]
pub fn deferred_fel_output_matches(
    request: &SessionRequest,
    incumbent: &plurx_core::playback::candidate::QualityCandidate,
    actual: &plurx_core::playback::candidate::QualityCandidate,
) -> bool {
    use crate::transcode::SessionKind;
    use plurx_core::playback::candidate::CandidateRoute;

    if incumbent.processed_dv {
        return same_fel_output_contract(incumbent, actual);
    }
    let SessionKind::Transcode { height } = request.kind else {
        return false;
    };
    request.is_adaptive_fel()
        && request.automatic
        && incumbent.identity_matches()
        && incumbent.decoder_compatible
        && incumbent.width > 0
        && incumbent.height > 0
        && incumbent.route == CandidateRoute::Remux
        && i64::from(incumbent.target_height) >= height
        && actual.playable()
        && actual.route == CandidateRoute::Encode
        && actual.processed_dv
        && actual.grade == OutputGrade::Hdr10
        && i64::from(actual.target_height) == height
        && actual.height <= actual.target_height
        && actual.width <= incumbent.width
        && actual
            .average_bps
            .zip(actual.peak_bps)
            .is_some_and(|(average, peak)| {
                average > 0
                    && average <= peak
                    && request
                        .finite_bitrate_limit_bps
                        .is_none_or(|limit| peak <= u64::from(limit))
            })
        && !actual.complete_cache
        && actual.sustainable
}

#[cfg(all(target_os = "linux", test))]
#[test]
fn equivalent_fel_candidates_can_have_distinct_worker_identities() {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};

    let requested = QualityCandidate {
        id: CandidateId::for_recipe_digest([1; 32]),
        recipe_digest: [1; 32],
        route: CandidateRoute::Encode,
        processed_dv: true,
        planned_codec: Some("hevc".into()),
        normalized_geometry: false,
        width: 3840,
        height: 2160,
        target_height: 2160,
        average_bps: Some(20_000_000),
        peak_bps: Some(24_000_000),
        grade: OutputGrade::Hdr10,
        decoder_compatible: true,
        complete_cache: false,
        sustainable: false,
    };
    let mut actual = QualityCandidate {
        id: CandidateId::for_recipe_digest([2; 32]),
        recipe_digest: [2; 32],
        sustainable: true,
        ..requested.clone()
    };
    assert!(same_fel_output_contract(&requested, &actual));
    actual.peak_bps = Some(24_000_001);
    assert!(!same_fel_output_contract(&requested, &actual));
    actual.peak_bps = requested.peak_bps;
    actual.height -= 2;
    assert!(!same_fel_output_contract(&requested, &actual));
    actual.height = requested.height;
    actual.complete_cache = true;
    assert!(!same_fel_output_contract(&requested, &actual));
}

pub const ADAPTIVE_PROCESSED_CAPACITY_REFUSED: &str = "processed_worker_capacity";
pub const ADAPTIVE_PROCESSED_RECIPE_UNVERIFIED: &str = "processed_recipe_unverified";

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug)]
pub enum AdaptiveProcessedRefusal {
    AdmissionLimit,
    RecipeUnverified,
    CleanupPending,
}

#[cfg(target_os = "linux")]
impl AdaptiveProcessedRefusal {
    pub fn into_api_error(self) -> crate::api_error::ApiError {
        let (code, message) = match self {
            Self::AdmissionLimit => (
                ADAPTIVE_PROCESSED_CAPACITY_REFUSED,
                "the worker's configured processed FEL admission limit is occupied or too small",
            ),
            Self::RecipeUnverified => (
                ADAPTIVE_PROCESSED_RECIPE_UNVERIFIED,
                "the worker could not verify the exact FEL recipe within the original preparation",
            ),
            Self::CleanupPending => (
                "processed_cleanup_pending",
                "the worker could not confirm closure of the original FEL preparation",
            ),
        };
        crate::api_error::ApiError::typed(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            code,
            message,
        )
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            ADAPTIVE_PROCESSED_CAPACITY_REFUSED => Some(Self::AdmissionLimit),
            ADAPTIVE_PROCESSED_RECIPE_UNVERIFIED => Some(Self::RecipeUnverified),
            "processed_cleanup_pending" => Some(Self::CleanupPending),
            _ => None,
        }
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptiveAttemptPreparedV1 {
    pub version: u16,
    pub worker: plurx_core::store::adaptive_resource_attempts::WorkerBinding,
    /// Exact bounded canonical worker recipe used by Store Adopt.
    pub selected_recipe_json: String,
    /// Constructed from the same dormant Rendition plan before Store Winner.
    /// Adopt compares these exact bytes, then checks the attached plan again.
    pub preview_json: String,
    /// Only sent for a negotiated exact FEL attempt. Old ordinary peers
    /// retain the strict original response shape.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub processed_fel: bool,
    /// The exact verified film interval for deferred preparation only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_window_ms: Option<(i64, i64)>,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptiveAttemptAdoptV1 {
    pub version: u16,
    pub adoption: plurx_core::store::adaptive_resource_attempts::AdaptiveAdoption,
    /// Exact Prepared preview bytes, separate from the canonical public
    /// StartResponse persisted by Store for ordinary resolved replay.
    pub preview_json: String,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptiveAttemptStagedAdoptV1 {
    pub version: u16,
    pub adoption: plurx_core::store::adaptive_resource_attempts::AdaptiveStagedAdoption,
    pub preview_json: String,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptiveAttemptCancelV1 {
    pub version: u16,
    pub fence: plurx_core::store::adaptive_resource_attempts::AttemptFence,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptiveAttemptStatusV1 {
    pub version: u16,
    pub binding: plurx_core::store::adaptive_resource_attempts::RequestBinding,
    pub key: plurx_core::store::adaptive_resource_attempts::AttemptKey,
}

/// Attach a worker to a successor that Store already reserved for this target.
/// Preserve the strict legacy wire conversion, including its negotiated
/// output-capture compatibility, independently of the adaptive v1 envelope.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    try_from = "RemotePrepareRequestWire",
    into = "RemotePrepareRequestWire"
)]
pub struct RemotePrepareRequest {
    pub protocol_version: i64,
    pub incarnation_id: String,
    pub session_id: String,
    pub principal: plurx_core::playback_principal::PlaybackPrincipal,
    pub expected_owner_epoch: i64,
    /// The predecessor owner epoch the preparation was admitted under. The
    /// peer seals capture against exactly this epoch, so a predecessor
    /// takeover after staging fails the peer's seal instead of the origin's
    /// later one. Sent only to a peer advertising `prepared_output_capture`
    /// (the wire refuses unknown fields); absent, the peer fences on the
    /// predecessor's current epoch as before.
    pub expected_predecessor_owner_epoch: Option<i64>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RemotePrepareRequestWire {
    pub protocol_version: i64,
    pub incarnation_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<plurx_core::playback_principal::PlaybackPrincipal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<i64>,
    pub expected_owner_epoch: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_predecessor_owner_epoch: Option<i64>,
}
impl TryFrom<RemotePrepareRequestWire> for RemotePrepareRequest {
    type Error = &'static str;
    fn try_from(wire: RemotePrepareRequestWire) -> Result<Self, Self::Error> {
        let principal = remote_wire_principal(wire.principal, wire.user_id)?;
        Ok(Self {
            principal,
            protocol_version: wire.protocol_version,
            incarnation_id: wire.incarnation_id,
            session_id: wire.session_id,
            expected_owner_epoch: wire.expected_owner_epoch,
            expected_predecessor_owner_epoch: wire.expected_predecessor_owner_epoch,
        })
    }
}
impl From<RemotePrepareRequest> for RemotePrepareRequestWire {
    fn from(request: RemotePrepareRequest) -> Self {
        let (principal, user_id) = match request.principal {
            plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id } => {
                (None, Some(user_id))
            }
            principal => (Some(principal), None),
        };
        Self {
            principal,
            user_id,
            protocol_version: request.protocol_version,
            incarnation_id: request.incarnation_id,
            session_id: request.session_id,
            expected_owner_epoch: request.expected_owner_epoch,
            expected_predecessor_owner_epoch: request.expected_predecessor_owner_epoch,
        }
    }
}

impl RemotePrepareRequest {
    pub fn is_valid(&self) -> bool {
        self.protocol_version == crate::media_pool::PROTOCOL_VERSION
            && uuid::Uuid::parse_str(&self.incarnation_id).is_ok()
            && uuid::Uuid::parse_str(&self.session_id).is_ok()
            && self.principal.valid_admission_shape()
            && self.expected_owner_epoch == 1
            && self
                .expected_predecessor_owner_epoch
                .is_none_or(|epoch| epoch > 0)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteActivateRequest {
    pub target_generation: u64,
    pub activation: MediaSessionActivation,
}

impl RemoteActivateRequest {
    pub fn is_valid_for(&self, target_node_id: &str) -> bool {
        self.activation.owner_node_id == target_node_id
            && self.activation.request_id.is_some()
            && self.activation.publication_ready_at_ms == MEDIA_SESSION_PUBLICATION_BLOCKED
            && self.activation.lease_expires_at_ms > self.activation.now_ms
    }
}

pub struct RemoteSessionStart {
    pub info: RemoteStartResponse,
    pub ownership: RemoteSessionStartOwnership,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemoteSessionStartOwnership {
    Created,
    Recovered,
    /// A pre-negotiation peer returned the legacy 200 response, which does
    /// not reveal whether this request created the worker or replayed one.
    LegacyAmbiguous,
}

/// Why a remote start produced no session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteStartFailure {
    /// The exact ingress generation changed before the Start dispatch.
    IngressFenced,
    /// The original hardware deadline expired before the Start dispatch.
    OriginalDeadlineExpired,
    /// The worker answered 503: it cannot take this start now.
    Unavailable,
    /// The worker answered 503 naming a terminal capacity code: no retry of
    /// this start can succeed there.
    Terminal(&'static str),
    /// No usable answer arrived; the worker may or may not hold a session.
    Transport(PeerTransportError),
    /// The worker answered 409 naming `catalog_input_unavailable`: its own
    /// plan at the request's binding differs from the ingress's, even from
    /// Authority (D3b, `start_plan::owner_plan`). A bare 409 (an older
    /// worker, or another conflict) stays a transport failure, as before.
    PlanChanged,
}

/// Ask one worker to start, and when no usable answer arrived ask that same
/// worker once more inside `deadline`.
///
/// A reply lost in transit leaves the worker holding a session keyed by the
/// request's incarnation; the second ask finds it and answers `Recovered`, so
/// the start keeps one producer. A definitive answer (a start, a refusal) is
/// never asked twice. A loss that persists through the re-ask is returned as
/// it is, and the caller moves on to its next candidate: whatever the first
/// worker may hold then retires on its own confirmation watcher as soon as
/// another owner's activation of the incarnation is visible, or at its
/// confirmation window when none comes (PLAYBACK-START-PLAN §8).
pub async fn start_remote_recovering_lost_reply<F, Fut>(
    deadline: tokio::time::Instant,
    mut ask: F,
) -> Result<RemoteSessionStart, RemoteStartFailure>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<RemoteSessionStart, RemoteStartFailure>>,
{
    let first = ask().await;
    if matches!(
        first,
        Err(RemoteStartFailure::Transport(
            PeerTransportError::Unreachable | PeerTransportError::TimedOut
        ))
    ) && tokio::time::Instant::now() < deadline
    {
        return ask().await;
    }
    first
}

impl From<PeerTransportError> for RemoteStartFailure {
    fn from(error: PeerTransportError) -> Self {
        Self::Transport(error)
    }
}

/// Whether a worker's 409 start answer names the planning refusal (D3b).
fn remote_start_plan_changed(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("code")
                .and_then(serde_json::Value::as_str)
                .map(|code| code == REMOTE_START_PLAN_CHANGED)
        })
        .unwrap_or(false)
}

/// The code a worker's 409 start answer carries when its plan at the
/// request's binding differs (D3b). The body is advisory: an older ingress
/// reads the bare status, as it always has.
pub const REMOTE_START_PLAN_CHANGED: &str = "catalog_input_unavailable";

/// A worker's 503 start answer: terminal when its body names a terminal
/// capacity code, waitable otherwise — including the bodiless 503 an older
/// worker answers for every refusal.
fn remote_start_refusal(body: &[u8]) -> RemoteStartFailure {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("code")
                .and_then(serde_json::Value::as_str)
                .and_then(crate::transcode::terminal_capacity_code)
        })
        .map_or(
            RemoteStartFailure::Unavailable,
            RemoteStartFailure::Terminal,
        )
}

fn decode_remote_start_response(
    response: PeerResponse,
) -> Result<RemoteSessionStart, PeerTransportError> {
    if !matches!(
        response.status,
        reqwest::StatusCode::OK
            | reqwest::StatusCode::CREATED
            | reqwest::StatusCode::ALREADY_REPORTED
    ) {
        return Err(if response.status == reqwest::StatusCode::REQUEST_TIMEOUT {
            PeerTransportError::TimedOut
        } else {
            PeerTransportError::InvalidResponse
        });
    }
    let ownership = match response.status {
        reqwest::StatusCode::CREATED => RemoteSessionStartOwnership::Created,
        reqwest::StatusCode::ALREADY_REPORTED => RemoteSessionStartOwnership::Recovered,
        // A legacy 200 is deliberately not guessed. It may be a replay whose
        // worker belongs to an earlier request, so arming abort ownership here
        // could kill that live session. The ingress rejects this placement;
        // the target's activation-confirmation window cleans up a truly new
        // worker when no durable activation follows.
        reqwest::StatusCode::OK => RemoteSessionStartOwnership::LegacyAmbiguous,
        _ => unreachable!("successful status was checked above"),
    };
    serde_json::from_slice::<RemoteStartResponse>(&response.body)
        .ok()
        .map(|mut info| {
            info.processed_dv_profile = response
                .dv_processing_header
                .as_deref()
                .and_then(|header| info.processed_dv_profile_from_header(header));
            if let Some(header) = response.hdr10plus_header.as_deref() {
                info.read_hdr10plus_header(header);
            }
            info
        })
        .filter(RemoteStartResponse::is_valid)
        .filter(|info| {
            ownership == RemoteSessionStartOwnership::LegacyAmbiguous
                || info.activation_generation.is_some()
        })
        .map(|info| RemoteSessionStart { info, ownership })
        .ok_or(PeerTransportError::InvalidResponse)
}

impl From<StartInfo> for RemoteStartResponse {
    fn from(info: StartInfo) -> Self {
        Self {
            vod_copy_layout: info.vod_copy_layout,
            rolling_hls_layout: info.rolling_hls_layout,
            processed_dv_profile: info.processed_dv_profile,
            processed_fel: info.processed_fel,
            hdr10plus_carried: Some(info.hdr10plus_carried),
            hdr10plus_generated: Some(info.hdr10plus_generated),
            retained_output: info.retained_output,
            audio_delivery: info.audio_delivery,
            session_id: info.session_id,
            playlist_url: info.playlist_url,
            duration_ms: info.duration_ms,
            start_seconds: info.start_seconds,
            media_origin_seconds: info.media_origin_seconds,
            target_height: info.target_height,
            kind: info.kind,
            encoder: info.encoder.to_owned(),
            grade: info.grade,
            vod: info.vod,
            control_lease_timeout_ms: info.control_lease_timeout_ms,
            activation_generation: None,
        }
    }
}

impl RemoteStartResponse {
    /// Report the owner's observed carriage without changing the strict Start body.
    pub fn hdr10plus_header(&self) -> Option<String> {
        let state = match (self.hdr10plus_carried?, self.hdr10plus_generated?) {
            (false, false) => "absent",
            (true, false) => "carried",
            (true, true) => "generated",
            (false, true) => return None,
        };
        Some(format!("{}:{state}", self.session_id))
    }

    fn read_hdr10plus_header(&mut self, header: &str) {
        let Some((session, state)) = header.split_once(':') else {
            return;
        };
        if session != self.session_id {
            return;
        }
        // Copy starts use Sdr as an encoder-grade sentinel. Their actual
        // dynamic range comes from the delivered source and copy options.
        let can_carry =
            self.grade == OutputGrade::Hdr10 || matches!(self.kind, SessionKind::Copy { .. });
        let (carried, generated) = match state {
            "absent" => (false, false),
            "carried" if can_carry => (true, false),
            "generated" if can_carry => (true, true),
            _ => return,
        };
        self.hdr10plus_carried = Some(carried);
        self.hdr10plus_generated = Some(generated);
    }

    #[cfg(target_os = "linux")]
    pub fn adaptive_preview_requested_heap_bytes(&self) -> Option<usize> {
        // This preview binds the single muxed index. Negotiated layouts have
        // their own publication proof and do not enter its charged partition.
        if self.retained_output.is_some()
            || !matches!(
                self.vod_copy_layout.as_ref(),
                None | Some(crate::transcode::VodCopyLayout::EncodedMuxed)
            )
            || self.rolling_hls_layout.is_some()
        {
            return None;
        }
        self.session_id
            .capacity()
            .checked_add(self.playlist_url.capacity())?
            .checked_add(self.encoder.capacity())?
            .checked_add(
                self.audio_delivery
                    .as_ref()
                    .map_or(Some(0), |audio| audio.requested_heap_bytes())?,
            )
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn bounded_adaptive_preview_json(&self) -> Result<String, String> {
        if !self.is_valid()
            || self
                .adaptive_preview_requested_heap_bytes()
                .is_none_or(|bytes| bytes > ADAPTIVE_PREVIEW_BYTES)
        {
            return Err("adaptive preview exceeds its measured object partition".into());
        }
        struct Bounded(Vec<u8>);
        impl std::io::Write for Bounded {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if bytes.len() > ADAPTIVE_PREVIEW_BYTES.saturating_sub(self.0.len()) {
                    return Err(std::io::Error::other(
                        "adaptive preview exceeds its wire partition",
                    ));
                }
                self.0.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(ADAPTIVE_PREVIEW_BYTES)
            .map_err(|_| "adaptive preview allocation refused")?;
        if bytes.capacity() > ADAPTIVE_PREVIEW_BYTES {
            return Err("adaptive preview allocator exceeded its partition".into());
        }
        let mut bounded = Bounded(bytes);
        serde_json::to_writer(&mut bounded, self)
            .map_err(|error| format!("encoding bounded adaptive preview: {error}"))?;
        String::from_utf8(bounded.0).map_err(|_| "adaptive preview is not UTF-8".to_owned())
    }

    /// Optional bounded sidecar keeps older strict START body readers valid.
    pub fn processed_dv_header(&self) -> Option<String> {
        self.processed_dv_profile
            .filter(|_| self.is_valid())
            .map(|profile| {
                serde_json::json!({
                    "session_id": self.session_id,
                    "processed_dv_profile": profile,
                })
                .to_string()
            })
    }

    fn processed_dv_profile_from_header(&self, header: &str) -> Option<u8> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            session_id: String,
            processed_dv_profile: u8,
        }
        if header.len() > 4096 {
            return None;
        }
        let wire: Wire = serde_json::from_str(header).ok()?;
        (wire.session_id == self.session_id
            && wire.processed_dv_profile == 8
            && self.vod
            && self.grade == OutputGrade::Hdr10
            && matches!(self.kind, SessionKind::Transcode { .. }))
        .then_some(wire.processed_dv_profile)
    }

    pub fn is_valid(&self) -> bool {
        let encoded = matches!(self.kind, SessionKind::Transcode { .. });
        let muxed_path = self.playlist_url == format!("/api/v1/hls/{}/index.m3u8", self.session_id);
        let split_path =
            self.vod && self.playlist_url == format!("/api/v1/hls/{}/master.m3u8", self.session_id);
        uuid::Uuid::parse_str(&self.session_id).is_ok()
            && match (&self.vod_copy_layout, &self.rolling_hls_layout) {
                (None, Some(layout)) => {
                    !self.vod
                        && layout.valid()
                        && self.playlist_url
                            == format!(
                                "/api/v1/hls/{}/{}",
                                self.session_id,
                                layout.playlist_filename()
                            )
                }
                (None, None) => muxed_path || (!encoded && split_path),
                (Some(layout), None) => {
                    self.vod
                        && layout.encoded() == encoded
                        && !layout.pending()
                        && layout.valid()
                        && if layout.split() {
                            split_path
                        } else {
                            muxed_path
                        }
                }
                (Some(_), Some(_)) => false,
            }
            && self.processed_dv_profile.is_none_or(|profile| {
                profile == 8
                    && self.vod
                    && self.grade == OutputGrade::Hdr10
                    && matches!(self.kind, SessionKind::Transcode { .. })
            })
            && self
                .retained_output
                .as_ref()
                .is_none_or(|facts| self.vod && facts.valid())
            && self
                .audio_delivery
                .as_ref()
                .is_none_or(|audio| audio.valid_snapshot())
            && self
                .duration_ms
                .is_none_or(|duration| (0..=MAX_MEDIA_MILLIS).contains(&duration))
            && self.start_seconds.is_finite()
            && (0.0..=MAX_MEDIA_MILLIS as f64 / 1_000.0).contains(&self.start_seconds)
            && self.media_origin_seconds.is_finite()
            && (0.0..=MAX_MEDIA_MILLIS as f64 / 1_000.0).contains(&self.media_origin_seconds)
            && match &self.kind {
                SessionKind::Transcode { height } => {
                    *height == self.target_height
                        && (crate::transcode::MIN_HEIGHT..=crate::transcode::MAX_HEIGHT)
                            .contains(height)
                }
                // Copy reports source metadata, not a selected ladder rung.
                // Unknown/audio sources use zero and existing sources may be
                // below or above the transcode ladder's supported range.
                SessionKind::Copy { .. } => self.target_height >= 0,
            }
            && !self.encoder.is_empty()
            && self.encoder.len() <= 256
            && !self
                .encoder
                .bytes()
                .any(|byte| matches!(byte, b'\r' | b'\n' | b'\0'))
            && matches!(
                self.control_lease_timeout_ms,
                crate::playback_control::ROLLING_LEASE_TIMEOUT_MS
                    | crate::playback_control::VOD_LEASE_TIMEOUT_MS
            )
        // `vod` is presentation telemetry, not structural validity. A
        // recovery-enabled worker may honestly answer `false` after accepting
        // a VOD request whose immutable prerequisites are still pending.
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteAbortRequest {
    pub incarnation_id: String,
    pub session_id: String,
    /// Exact durable owner generation. Zero is accepted only for the legacy
    /// pre-activation start-abort envelope.
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub expected_owner_epoch: i64,
    /// Absent is the rolling-upgrade-compatible legacy start-abort reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl RemoteAbortRequest {
    pub fn is_valid(&self) -> bool {
        uuid::Uuid::parse_str(&self.incarnation_id).is_ok()
            && uuid::Uuid::parse_str(&self.session_id).is_ok()
            && self.expected_owner_epoch >= 0
            && (self.reason.is_none() || self.expected_owner_epoch > 0)
            && self.reason.as_deref().is_none_or(|reason| {
                reason == "cluster start aborted"
                    || crate::vodserve::Terminal::from_control_reason(reason).is_some()
            })
    }

    fn without_reason(&self) -> Self {
        Self {
            incarnation_id: self.incarnation_id.clone(),
            session_id: self.session_id.clone(),
            // The pre-epoch wire shape knows only these two ids. Such a peer
            // predates takeover and can therefore own only epoch 1; omitting
            // the field is both compatible and generation-safe.
            expected_owner_epoch: 0,
            reason: None,
        }
    }
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

/// Select the prepared scalar VOD envelope on the existing playlist path.
pub const PREPARED_VOD_NATIVE_MODE: u8 = 2;

/// The playlist a prepared VOD successor is offered under. The client's
/// platform and the incumbent's playlist choose it, so the origin decides and
/// a remote owner can only check that it is one of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreparedVodPlaylist {
    /// The bare media playlist.
    Media,
    /// A one-variant master, for a player that reads the frame rate there.
    SingleVariant,
    /// A native master with subtitles, anchored where the successor begins.
    Subtitles { acquisition_start_ms: i64 },
}

impl PreparedVodPlaylist {
    pub fn url(self, session_id: &str) -> String {
        let playlist = format!("/api/v1/hls/{session_id}/index.m3u8");
        let mode = PREPARED_VOD_NATIVE_MODE;
        match self {
            Self::Media => playlist,
            Self::SingleVariant => format!("{playlist}?native={mode}"),
            Self::Subtitles {
                acquisition_start_ms,
            } => format!(
                "{playlist}?native={mode}&acquisition_start_ms={}",
                acquisition_start_ms.max(0)
            ),
        }
    }

    /// Whether `url` offers exactly this session, and starts nowhere but at
    /// `start_seconds` when it names a start.
    pub fn offers(url: &str, session_id: &str, start_seconds: f64) -> bool {
        [
            Self::Media,
            Self::SingleVariant,
            Self::Subtitles {
                acquisition_start_ms: (start_seconds * 1_000.0).round() as i64,
            },
        ]
        .into_iter()
        .any(|playlist| playlist.url(session_id) == url)
    }
}

pub const PREPARED_VIDEO_RELAY_PREFIX: &str = "prepared-video-";

/// Canonical, nonnegative milliseconds carried by the existing segment
/// envelope. An older owner refuses this name as an unknown media object.
pub fn prepared_video_relay_anchor(name: &str) -> Option<i64> {
    let digits = name
        .strip_prefix(PREPARED_VIDEO_RELAY_PREFIX)?
        .strip_suffix(".m3u8")?;
    if digits.is_empty()
        || (digits.len() > 1 && digits.starts_with('0'))
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    digits.parse().ok()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "resource", rename_all = "snake_case", deny_unknown_fields)]
pub enum RelayResource {
    Status,
    Playlist {
        native: Option<u8>,
        subtitle: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        acquisition_start_ms: Option<i64>,
    },
    Master {
        subtitle: Option<i64>,
        diagnostic: Option<String>,
    },
    VideoPlaylist,
    ContinuousFamily,
    SubtitlePlaylist {
        index: i64,
    },
    SubtitleSegment {
        index: i64,
        segment: String,
    },
    Segment {
        segment: String,
    },
    ChildPlaylist {
        role: String,
        rendition: String,
    },
    ChildSegment {
        child: crate::vodserve::ChildMediaRequest,
    },
    Delete,
    /// Authenticated compatibility presence for one exact passive play.
    PassivePresence {
        user: String,
        player: String,
        request: String,
    },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayHeaders {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_range: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_none_match: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_modified_since: Option<String>,
}

impl RelayHeaders {
    pub fn from_http(headers: &axum::http::HeaderMap) -> Self {
        let value = |name: axum::http::HeaderName| {
            headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .filter(|value| value.len() <= 1_024)
                .map(str::to_owned)
        };
        Self {
            range: value(axum::http::header::RANGE),
            // Preserve the presence of an invalid/oversized If-Range as an
            // explicit non-match. Treating it as absent would incorrectly
            // authorize a partial response that public ingress did not prove.
            if_range: headers.get(axum::http::header::IF_RANGE).map(|header| {
                header
                    .to_str()
                    .ok()
                    .filter(|value| value.len() <= 1_024)
                    .unwrap_or_default()
                    .to_owned()
            }),
            if_none_match: value(axum::http::header::IF_NONE_MATCH),
            if_modified_since: value(axum::http::header::IF_MODIFIED_SINCE),
        }
    }

    fn is_valid(&self) -> bool {
        [
            &self.range,
            &self.if_range,
            &self.if_none_match,
            &self.if_modified_since,
        ]
        .into_iter()
        .flatten()
        .all(|value| {
            value.len() <= 1_024
                && !value.bytes().any(|byte| matches!(byte, b'\r' | b'\n' | 0))
                && value.parse::<axum::http::HeaderValue>().is_ok()
        })
    }

    /// The original relay envelope is strict (`deny_unknown_fields`) and has
    /// no peer-version negotiation. Until a peer explicitly advertises
    /// If-Range support, never send the new field to it. Suppress Range too:
    /// an old owner must return the complete representation rather than a 206
    /// it could not prove against the validator.
    pub fn for_unversioned_peer(&self) -> Self {
        Self {
            range: None,
            if_range: None,
            if_none_match: self.if_none_match.clone(),
            if_modified_since: self.if_modified_since.clone(),
        }
    }
}

impl RelayResource {
    pub fn is_read(&self) -> bool {
        !matches!(self, Self::Delete | Self::PassivePresence { .. })
    }

    pub(crate) fn peer_purpose(&self) -> crate::cluster::Purpose {
        if self.is_read() {
            // A read already has an exact owner from the durable route.
            // Placement readiness can drop while that member still owns a
            // live session. The owner checks authority and the route again.
            crate::cluster::Purpose::Operations
        } else {
            crate::cluster::Purpose::MediaWorkers
        }
    }

    /// Unknown peers receive the original strict envelope. This changes only
    /// acquisition metadata, never media authority, resources, or deadlines.
    pub fn for_acquisition_peer(&self, supported: bool) -> Self {
        let mut resource = self.clone();
        if let Self::Playlist {
            acquisition_start_ms,
            ..
        } = &mut resource
        {
            if !supported {
                *acquisition_start_ms = None;
            }
        }
        resource
    }

    pub(crate) fn is_valid(&self) -> bool {
        match self {
            Self::Status | Self::VideoPlaylist | Self::ContinuousFamily | Self::Delete => true,
            Self::Playlist {
                native, subtitle, ..
            } => {
                native.is_none_or(|value| value <= PREPARED_VOD_NATIVE_MODE)
                    && subtitle.is_none_or(|value| (0..=1_024).contains(&value))
            }
            Self::Master {
                subtitle,
                diagnostic,
            } => {
                subtitle.is_none_or(|value| (0..=1_024).contains(&value))
                    && diagnostic.as_ref().is_none_or(|value| {
                        value.len() <= 64 && !value.contains('\r') && !value.contains('\n')
                    })
            }
            Self::SubtitlePlaylist { index } => (0..=1_024).contains(index),
            Self::SubtitleSegment { index, segment } => {
                (0..=1_024).contains(index) && valid_resource_name(segment)
            }
            Self::Segment { segment } => valid_resource_name(segment),
            Self::ChildSegment { child } => child.is_valid(),
            Self::ChildPlaylist { role, rendition } => {
                crate::vodserve::ChildMediaRequest::valid_identity(role, rendition)
            }
            Self::PassivePresence {
                user,
                player,
                request,
            } => [user, player, request].iter().all(|value| {
                !value.trim().is_empty()
                    && value.len() <= 256
                    && !value.chars().any(char::is_control)
            }),
        }
    }

    fn max_lifetime(&self) -> Duration {
        match self {
            Self::Playlist { .. }
            | Self::Master { .. }
            | Self::VideoPlaylist
            | Self::ContinuousFamily
            | Self::SubtitlePlaylist { .. }
            | Self::ChildPlaylist { .. } => RELAY_PLAYLIST_MAX_LIFETIME,
            Self::SubtitleSegment { segment, .. } if segment == "prepared.m3u8" => {
                RELAY_PLAYLIST_MAX_LIFETIME
            }
            Self::Segment { segment } if prepared_video_relay_anchor(segment).is_some() => {
                RELAY_PLAYLIST_MAX_LIFETIME
            }
            Self::Segment { .. } | Self::ChildSegment { .. } => RELAY_SEGMENT_MAX_LIFETIME,
            Self::Status
            | Self::SubtitleSegment { .. }
            | Self::Delete
            | Self::PassivePresence { .. } => RELAY_SHORT_MAX_LIFETIME,
        }
    }

    fn max_inherited_lifetime(&self) -> Duration {
        self.max_lifetime()
            .saturating_add(RELAY_DEADLINE_CLOCK_SKEW_ALLOWANCE)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayRequest {
    pub session_id: String,
    pub resource: RelayResource,
    /// Absolute end-to-end resource deadline inherited from public ingress.
    /// A relay must consume this budget, never mint a fresh one at each hop.
    pub deadline_unix_ms: i64,
    #[serde(default)]
    pub headers: RelayHeaders,
}

impl RelayRequest {
    pub fn is_valid(&self) -> bool {
        uuid::Uuid::parse_str(&self.session_id).is_ok()
            && self.resource.is_valid()
            && self.deadline_unix_ms > 0
            && self.deadline_is_plausible_at(unix_ms())
            && self.headers.is_valid()
    }

    fn remaining_at(&self, now_unix_ms: i64) -> Option<Duration> {
        let remaining_ms = u64::try_from(self.deadline_unix_ms.saturating_sub(now_unix_ms))
            .ok()
            .filter(|remaining| *remaining > 0)?;
        Some(Duration::from_millis(remaining_ms))
    }

    /// Convert the origin's own wall-clock envelope into its transport
    /// budget. No skew is spendable here because the sender has the same
    /// clock that produced the wire deadline.
    pub(crate) fn transport_budget_at(&self, now_unix_ms: i64) -> Option<Duration> {
        Some(
            self.remaining_at(now_unix_ms)?
                .min(self.resource.max_lifetime()),
        )
    }

    /// Convert a peer's wall-clock envelope into an owner-side monotonic
    /// budget. Validation tolerates bounded clock disagreement, but execution
    /// subtracts the entire allowance: an owner whose clock is behind cannot
    /// publish after the ingress transport has already abandoned the request.
    /// The origin's earlier absolute deadline otherwise remains authoritative;
    /// reconstructing this later consumes time rather than refreshing it.
    pub fn owner_budget_at(&self, now_unix_ms: i64) -> Option<Duration> {
        let budget = self
            .remaining_at(now_unix_ms)?
            .checked_sub(RELAY_DEADLINE_CLOCK_SKEW_ALLOWANCE)?
            .min(self.resource.max_lifetime());
        (!budget.is_zero()).then_some(budget)
    }

    fn deadline_is_plausible_at(&self, now_unix_ms: i64) -> bool {
        let max_ms =
            i64::try_from(self.resource.max_inherited_lifetime().as_millis()).unwrap_or(i64::MAX);
        self.deadline_unix_ms <= now_unix_ms.saturating_add(max_ms)
    }
}

fn valid_resource_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && !value
            .bytes()
            .any(|byte| matches!(byte, b'/' | b'\\' | b'\r' | b'\n' | b'\0'))
        && value != "."
        && value != ".."
}

#[derive(Clone)]
pub struct MediaSessionCoordinator {
    /// The process's peer directory: `peer_base` resolves one owner per
    /// relayed segment, from the cached roster rather than a read each time.
    directory: crate::cluster::Directory,
    transport: PeerTransport,
    store: Arc<dyn Store>,
    routes: Arc<tokio::sync::Mutex<HashMap<String, CachedRoute>>>,
    /// Capability releases which have been admitted but whose durable end is
    /// still being reconciled.  A Store error is commit-unknown, so the HTTP
    /// owner must neither discard the mutation nor allow its prior positive
    /// route cache to reopen publication while it retries idempotently.
    ///
    /// Entries are bounded by the HTTP release-settlement semaphore. They are
    /// removed only after a definitive terminal route or durable absence has
    /// replaced the cached answer.
    release_fences: Arc<Vec<StdMutex<HashMap<String, PendingReleaseReconciliation>>>>,
    release_fence_count: Arc<std::sync::atomic::AtomicUsize>,
    route_queries: Arc<Vec<tokio::sync::Mutex<()>>>,
    route_generations: Arc<Vec<std::sync::atomic::AtomicU64>>,
    lease_seeds: Arc<tokio::sync::Mutex<HashMap<String, LeaseSeed>>>,
    control_admission: Arc<StdMutex<ControlAdmission>>,
    quality_admission: Arc<StdMutex<ControlAdmission>>,
    route_cache_metrics: Arc<RouteCacheMetrics>,
    /// This node's applied view of `media_sessions` (E1c, §4.4): what the
    /// route cache reads on a miss and checks its entries against.
    applied: Arc<dyn RouteView>,
    /// Insert order of route-cache entries, for eviction at capacity.
    route_sequence: Arc<AtomicU64>,
    /// Test-only: while set, a lookup that reaches the Store read waits here
    /// until the semaphore is closed, so a test can hold one read open and
    /// observe what concurrent lookups of the same capability do meanwhile.
    #[cfg(any(test, feature = "test-support"))]
    route_store_gate: Arc<StdMutex<Option<Arc<tokio::sync::Semaphore>>>>,
    #[cfg(any(test, feature = "test-support"))]
    route_store_entered: Arc<tokio::sync::Notify>,
}

/// One route-cache entry (§4.4). No entry carries a clock of its own: a
/// `View` answer is current while the replica's route slot has not moved,
/// and an `Observed` fact is held for the proof's lease at most.
#[derive(Clone)]
struct CachedRoute {
    route: Option<MediaSessionRoute>,
    origin: RouteOrigin,
    /// Insert order; the lowest is evicted when the cache is full and no
    /// entry is stale.
    sequence: u64,
}

#[derive(Clone, Copy, Debug)]
enum RouteOrigin {
    /// A view answer, a hit while its stamp is current. A renewal, release,
    /// takeover or expiry sweep applied here moves the slot, and the next
    /// lookup re-reads the replica.
    View(RouteStamp),
    /// A fact this process holds directly: a row it committed (the
    /// `cache_route*` publications) or the result of a quorum read. It is the
    /// answer until it is retired — the replica is proven to contain `fact`
    /// and the image is stable — and only while `at` is inside the proof's
    /// lease; after that one fresh quorum read replaces it. A view read never
    /// replaces it: that is what stops a replica behind a release this
    /// process made from reviving the pre-release row.
    Observed {
        fact: RouteFact,
        at: tokio::time::Instant,
    },
}

/// What a route-cache lookup found. Returned and consumed at once, never
/// stored, so the route is not boxed for the sake of the empty variants.
#[allow(clippy::large_enum_variant)]
enum CachedLookup {
    /// Answer with this route.
    Hit(Option<MediaSessionRoute>, RouteLookup),
    /// Read through the applied view.
    View,
    /// An `Observed` entry outlived its lease unretired: a quorum read.
    Quorum,
}

/// Durable resolution used when HTTP status depends on more than whether a
/// route can currently authorize bytes. `route` remains the compatibility
/// active-only facade; publication reclassification must use this raw view so
/// terminal state and a live remote handoff cannot collapse into a false 404.
#[derive(Clone, Debug)]
pub enum DurableRouteResolution {
    Absent,
    ActiveLocal(MediaSessionRoute),
    ActiveRemote(MediaSessionRoute),
    /// The durable row is still active, but its exact owner lease no longer
    /// authorizes bytes. A takeover or stale-owner settlement may still be in
    /// flight, so this is retryable state rather than a terminal tombstone.
    OwnerTransition(MediaSessionRoute),
    Terminal(MediaSessionRoute),
}

struct ControlRateEntry {
    window_started: Instant,
    admitted: u32,
}

struct ControlAdmission {
    window_started: Instant,
    admitted: u32,
    sessions: HashMap<String, ControlRateEntry>,
}

impl Default for ControlAdmission {
    fn default() -> Self {
        Self {
            window_started: Instant::now(),
            admitted: 0,
            sessions: HashMap::new(),
        }
    }
}

impl ControlAdmission {
    fn admit(&mut self, now: Instant, session_id: &str) -> Result<(), u32> {
        self.admit_with_limit(now, session_id, CONTROL_RATE_PER_SESSION)
    }

    fn admit_with_limit(
        &mut self,
        now: Instant,
        session_id: &str,
        per_session: u32,
    ) -> Result<(), u32> {
        if now.duration_since(self.window_started) >= CONTROL_RATE_WINDOW {
            self.window_started = now;
            self.admitted = 0;
        }
        let global_remaining =
            CONTROL_RATE_WINDOW.saturating_sub(now.duration_since(self.window_started));
        if self.admitted >= CONTROL_RATE_GLOBAL {
            return Err(u32::try_from(global_remaining.as_millis())
                .unwrap_or(u32::MAX)
                .max(1));
        }
        self.sessions
            .retain(|_, entry| now.duration_since(entry.window_started) < CONTROL_RATE_WINDOW);
        if self.sessions.len() >= MAX_CONTROL_RATE_ENTRIES
            && !self.sessions.contains_key(session_id)
        {
            if let Some(oldest) = self
                .sessions
                .iter()
                .min_by_key(|(_, entry)| entry.window_started)
                .map(|(session_id, _)| session_id.clone())
            {
                self.sessions.remove(&oldest);
            }
        }
        let entry = self
            .sessions
            .entry(session_id.to_owned())
            .or_insert(ControlRateEntry {
                window_started: now,
                admitted: 0,
            });
        if now.duration_since(entry.window_started) >= CONTROL_RATE_WINDOW {
            entry.window_started = now;
            entry.admitted = 0;
        }
        if entry.admitted >= per_session {
            let remaining =
                CONTROL_RATE_WINDOW.saturating_sub(now.duration_since(entry.window_started));
            return Err(u32::try_from(remaining.as_millis())
                .unwrap_or(u32::MAX)
                .max(1));
        }
        entry.admitted = entry.admitted.saturating_add(1);
        self.admitted = self.admitted.saturating_add(1);
        Ok(())
    }
}

impl MediaSessionCoordinator {
    /// A coordinator whose route view is the store itself, as on SQLite.
    #[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
    pub fn new(peers: impl Into<crate::cluster::TestPeers>, store: Arc<dyn Store>) -> Arc<Self> {
        let applied = AppliedView::authority(Arc::clone(&store));
        Self::with_applied_view(peers, store, Arc::new(applied))
    }

    /// A coordinator over its own peer directory, for a test that wires one
    /// membership by hand.
    #[cfg(all(any(test, feature = "test-support"), feature = "cluster"))]
    pub fn with_applied_view(
        peers: impl Into<crate::cluster::TestPeers>,
        store: Arc<dyn Store>,
        applied: Arc<dyn RouteView>,
    ) -> Arc<Self> {
        let peers = peers.into();
        Self::with_directory(peers.transport, peers.directory, store, applied)
    }

    /// The coordinator over this node's store and its applied view, sharing
    /// the process's peer directory.
    pub fn with_directory(
        transport: PeerTransport,
        directory: crate::cluster::Directory,
        store: Arc<dyn Store>,
        applied: Arc<dyn RouteView>,
    ) -> Arc<Self> {
        Arc::new(Self {
            transport,
            directory,
            store,
            routes: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            release_fences: Arc::new(
                (0..RELEASE_RECONCILIATION_SHARDS)
                    .map(|_| StdMutex::new(HashMap::new()))
                    .collect(),
            ),
            release_fence_count: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            route_queries: Arc::new(
                (0..ROUTE_QUERY_SHARDS)
                    .map(|_| tokio::sync::Mutex::new(()))
                    .collect(),
            ),
            route_generations: Arc::new(
                (0..ROUTE_GENERATION_SHARDS)
                    .map(|_| std::sync::atomic::AtomicU64::new(0))
                    .collect(),
            ),
            lease_seeds: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            control_admission: Arc::new(StdMutex::new(ControlAdmission::default())),
            quality_admission: Arc::new(StdMutex::new(ControlAdmission::default())),
            route_cache_metrics: Arc::new(RouteCacheMetrics::default()),
            applied,
            route_sequence: Arc::new(AtomicU64::new(0)),
            #[cfg(any(test, feature = "test-support"))]
            route_store_gate: Arc::new(StdMutex::new(None)),
            #[cfg(any(test, feature = "test-support"))]
            route_store_entered: Arc::new(tokio::sync::Notify::new()),
        })
    }

    /// The route-cache instrumentation `/metrics` renders (C-07 M5).
    pub fn route_cache_metrics(&self) -> Arc<RouteCacheMetrics> {
        Arc::clone(&self.route_cache_metrics)
    }

    /// Take the route-cache map lock, recording how long it took to get.
    /// The lock taken, and where, is exactly what the caller took before.
    async fn lock_routes(
        &self,
        site: RouteLockSite,
    ) -> tokio::sync::MutexGuard<'_, HashMap<String, CachedRoute>> {
        let wait = RouteLockWait {
            metrics: &self.route_cache_metrics,
            site,
            started: Instant::now(),
        };
        let routes = self.routes.lock().await;
        drop(wait);
        routes
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn wait_route_store_gate(&self) {
        let gate = self
            .route_store_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(gate) = gate {
            self.route_store_entered.notify_one();
            let _ = gate.acquire().await;
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_route_store_for_test(
        &self,
    ) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Semaphore>) {
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        *self
            .route_store_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&gate));
        (Arc::clone(&self.route_store_entered), gate)
    }

    /// Fixed-window admission before any durable lookup. The session budget
    /// leaves room for idempotent transport retries; the global budget bounds
    /// random UUID probes, and stale entries are capped and evicted.
    pub fn admit_control(&self, session_id: &str) -> Result<(), u32> {
        let now = Instant::now();
        let mut admission = self
            .control_admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        admission.admit(now, session_id)
    }

    /// Fragment reservations and completed facts have a separate bounded
    /// budget: prebuffering must not consume the manual intent/lease budget.
    pub fn admit_quality_schedule(&self, session_id: &str) -> Result<(), u32> {
        self.quality_admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .admit_with_limit(Instant::now(), session_id, QUALITY_RATE_PER_SESSION)
    }

    /// Schedule admissions charged in the current node-wide window.
    #[cfg(any(test, feature = "test-support"))]
    pub fn quality_schedule_admissions_in_window(&self) -> u32 {
        self.quality_admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .admitted
    }

    /// Cache active routes and negative answers. Deterministic query shards
    /// single-flight repeated capabilities and hard-bound concurrent reads
    /// even when an unauthenticated caller sprays random UUIDs. Activation
    /// overwrites a prior miss immediately, and no cache entry can extend the
    /// exact durable lease boundary.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn route(&self, session_id: &str) -> Result<Option<MediaSessionRoute>, StoreError> {
        self.raw_route_before(
            RouteReadSite::Routing,
            session_id,
            tokio::time::Instant::now() + ROUTE_QUERY_DEADLINE,
        )
        .await
        .map(|route| route.filter(authorizing_route))
    }

    pub async fn route_resolution_before(
        &self,
        session_id: &str,
        local_node_id: &str,
        request_deadline: Instant,
    ) -> Result<DurableRouteResolution, StoreError> {
        self.route_resolution_at(
            RouteReadSite::Routing,
            session_id,
            local_node_id,
            request_deadline,
        )
        .await
    }

    async fn route_resolution_at(
        &self,
        site: RouteReadSite,
        session_id: &str,
        local_node_id: &str,
        request_deadline: Instant,
    ) -> Result<DurableRouteResolution, StoreError> {
        let now = tokio::time::Instant::now();
        let remaining = request_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(StoreError::Database(
                "media-session route admission timed out".to_owned(),
            ));
        }
        let deadline = now + remaining.min(ROUTE_QUERY_DEADLINE);
        let route = self.raw_route_before(site, session_id, deadline).await?;
        validate_route_resolution(
            session_id,
            classify_durable_route(route, local_node_id, unix_ms()),
        )
    }

    /// Resolve a prepared media object while its control publication remains
    /// fenced. Before commit the live preparation ledger is the authority;
    /// after commit the prepared-response marker plus the playback pointer is.
    /// Status uses the same exact preparation authority as media so a client
    /// can inspect the successor it is already decoding. Control follows the
    /// commit too, and only the commit ([`authorize_control_exchange`]).
    /// Delete and passive presence retain `route_resolution_before` until
    /// predecessor projection finishes.
    pub async fn media_route_resolution_before(
        &self,
        session_id: &str,
        local_node_id: &str,
        request_deadline: Instant,
    ) -> Result<DurableRouteResolution, StoreError> {
        self.media_route_resolution_at(
            RouteReadSite::Routing,
            session_id,
            local_node_id,
            request_deadline,
        )
        .await
    }

    /// [`Self::media_route_resolution_before`] for the first status
    /// resolution (§6.1, §12-5): the cached view read, counted under
    /// `status_first`. Its caller confirms any verdict that is not active
    /// with [`Self::status_media_route_resolution_before`].
    pub async fn status_view_media_route_resolution_before(
        &self,
        session_id: &str,
        local_node_id: &str,
        request_deadline: Instant,
    ) -> Result<DurableRouteResolution, StoreError> {
        self.media_route_resolution_at(
            RouteReadSite::StatusFirst,
            session_id,
            local_node_id,
            request_deadline,
        )
        .await
    }

    async fn media_route_resolution_at(
        &self,
        site: RouteReadSite,
        session_id: &str,
        local_node_id: &str,
        request_deadline: Instant,
    ) -> Result<DurableRouteResolution, StoreError> {
        let resolution = self
            .route_resolution_at(site, session_id, local_node_id, request_deadline)
            .await?;
        self.authorize_prepared_media_before(resolution, local_node_id, request_deadline)
            .await
    }

    /// Cache-bypassing durable resolution for a final HTTP status verdict.
    /// A one-second negative/old-owner cache is safe for ordinary routing but
    /// cannot prove 404 after exact publication ownership was rejected.
    pub async fn authoritative_route_resolution_before(
        &self,
        session_id: &str,
        local_node_id: &str,
        request_deadline: Instant,
    ) -> Result<DurableRouteResolution, StoreError> {
        self.authoritative_route_resolution_at(
            RouteReadSite::Verdict,
            session_id,
            local_node_id,
            request_deadline,
        )
        .await
    }

    async fn authoritative_route_resolution_at(
        &self,
        site: RouteReadSite,
        session_id: &str,
        local_node_id: &str,
        request_deadline: Instant,
    ) -> Result<DurableRouteResolution, StoreError> {
        self.reject_pending_release(session_id).await?;
        let now = tokio::time::Instant::now();
        let remaining = request_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(StoreError::Database(
                "media-session route reclassification timed out".to_owned(),
            ));
        }
        let deadline = now + remaining.min(ROUTE_QUERY_DEADLINE);
        let shard = route_hash(session_id) % self.route_queries.len();
        let _query = tokio::time::timeout_at(deadline, self.route_queries[shard].lock())
            .await
            .map_err(|_| {
                StoreError::Database("media-session route reclassification timed out".to_owned())
            })?;
        let route = tokio::time::timeout_at(
            deadline,
            read_media_session_route(&*self.store, site, session_id),
        )
        .await
        .map_err(|_| {
            StoreError::Database("media-session route reclassification timed out".to_owned())
        })??;
        self.reject_pending_release(session_id).await?;
        validate_route_resolution(
            session_id,
            classify_durable_route(route, local_node_id, unix_ms()),
        )
    }

    /// Cache-bypassing form of [`Self::media_route_resolution_before`].
    pub async fn authoritative_media_route_resolution_before(
        &self,
        session_id: &str,
        local_node_id: &str,
        request_deadline: Instant,
    ) -> Result<DurableRouteResolution, StoreError> {
        self.authoritative_media_route_resolution_at(
            RouteReadSite::Verdict,
            session_id,
            local_node_id,
            request_deadline,
        )
        .await
    }

    /// [`Self::authoritative_media_route_resolution_before`] for a status
    /// resolution: the same quorum read, counted under the status site that
    /// made it (`status_first`, `status_bracket`, `status_reclassify`).
    pub async fn status_media_route_resolution_before(
        &self,
        site: RouteReadSite,
        session_id: &str,
        local_node_id: &str,
        request_deadline: Instant,
    ) -> Result<DurableRouteResolution, StoreError> {
        debug_assert!(matches!(
            site,
            RouteReadSite::StatusFirst
                | RouteReadSite::StatusBracket
                | RouteReadSite::StatusReclassify
        ));
        self.authoritative_media_route_resolution_at(
            site,
            session_id,
            local_node_id,
            request_deadline,
        )
        .await
    }

    async fn authoritative_media_route_resolution_at(
        &self,
        site: RouteReadSite,
        session_id: &str,
        local_node_id: &str,
        request_deadline: Instant,
    ) -> Result<DurableRouteResolution, StoreError> {
        let resolution = self
            .authoritative_route_resolution_at(site, session_id, local_node_id, request_deadline)
            .await?;
        self.authorize_prepared_media_before(resolution, local_node_id, request_deadline)
            .await
    }

    async fn authorize_prepared_media_before(
        &self,
        resolution: DurableRouteResolution,
        local_node_id: &str,
        request_deadline: Instant,
    ) -> Result<DurableRouteResolution, StoreError> {
        let DurableRouteResolution::OwnerTransition(route) = &resolution else {
            return Ok(resolution);
        };
        let now_ms = unix_ms();
        if route.state != "active"
            || route.publication_ready_at_ms == 0
            || route.lease_expires_at_ms <= now_ms
        {
            return Ok(resolution);
        }
        let staged = if route.publication_ready_at_ms == MEDIA_SESSION_PUBLICATION_BLOCKED {
            tokio::time::timeout_at(
                tokio::time::Instant::from_std(request_deadline),
                self.store
                    .staged_media_session_for_playback(&route.principal, &route.playback_id),
            )
            .await
            .map_err(|_| {
                StoreError::Database("staged media authorization timed out".to_owned())
            })??
        } else {
            None
        };
        let staged_authorized = staged.as_ref().is_some_and(|staged| {
            staged.staged_incarnation_id == route.incarnation_id && staged.deadline_ms > now_ms
        });
        let committed_authorized = !staged_authorized
            && tokio::time::timeout_at(
                tokio::time::Instant::from_std(request_deadline),
                control_authority::committed_prepared_successor(self.store.as_ref(), route),
            )
            .await
            .map_err(|_| {
                StoreError::Database("prepared media authorization timed out".to_owned())
            })??;
        Ok(classify_prepared_media_route(
            resolution,
            staged_authorized || committed_authorized,
            local_node_id,
            now_ms,
        ))
    }

    /// The cached route lookup (§4.4): a current cache entry, else one read
    /// under the lookup's single-flight shard — through the applied view, or
    /// a quorum read when an `Observed` entry outlived its lease unretired —
    /// between the pending-release checks.
    async fn raw_route_before(
        &self,
        site: RouteReadSite,
        session_id: &str,
        deadline: tokio::time::Instant,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        let admission_timeout =
            || StoreError::Database("media-session route admission timed out".to_owned());
        self.reject_pending_release(session_id).await?;
        if let CachedLookup::Hit(cached, lookup) =
            tokio::time::timeout_at(deadline, self.cached_route(session_id, false))
                .await
                .map_err(|_| admission_timeout())?
        {
            self.route_cache_metrics.lookup(lookup);
            self.reject_pending_release(session_id).await?;
            return Ok(cached);
        }
        let hash = route_hash(session_id);
        let shard = hash % self.route_queries.len();
        let generation_shard = hash % self.route_generations.len();
        let _query = tokio::time::timeout_at(deadline, self.route_queries[shard].lock())
            .await
            .map_err(|_| admission_timeout())?;
        // Under the shard: no other read of this session is in flight, so an
        // `Observed` entry may be retired or replaced here, never earlier.
        let refresh = match tokio::time::timeout_at(deadline, self.cached_route(session_id, true))
            .await
            .map_err(|_| admission_timeout())?
        {
            CachedLookup::Hit(cached, lookup) => {
                self.route_cache_metrics.lookup(match lookup {
                    RouteLookup::CacheHit => RouteLookup::SingleFlightHit,
                    other => other,
                });
                self.reject_pending_release(session_id).await?;
                return Ok(cached);
            }
            refresh => refresh,
        };
        let observed_generation =
            self.route_generations[generation_shard].load(std::sync::atomic::Ordering::Acquire);
        #[cfg(any(test, feature = "test-support"))]
        self.wait_route_store_gate().await;
        let lookup_timeout =
            || StoreError::Database("media-session route lookup timed out".to_owned());
        let (route, origin, lookup) = match refresh {
            CachedLookup::Quorum => {
                let route = tokio::time::timeout_at(
                    deadline,
                    read_media_session_route_quorum(&*self.applied, site, session_id),
                )
                .await
                .map_err(|_| lookup_timeout())??;
                (route, self.observed_now(), RouteLookup::Store)
            }
            CachedLookup::View | CachedLookup::Hit(..) => {
                let answer = tokio::time::timeout_at(
                    deadline,
                    read_media_session_route_view(&*self.applied, site, session_id),
                )
                .await
                .map_err(|_| lookup_timeout())??;
                match (answer.source, answer.stamp) {
                    (ViewSource::View, Some(stamp)) => {
                        (answer.route, RouteOrigin::View(stamp), RouteLookup::View)
                    }
                    // SQLite: the store is the only copy and hands out no
                    // stamp. Its answer is held for one lease, as the cache
                    // before E1c held it, so a standalone server's segment
                    // GETs stay map hits.
                    (ViewSource::View, None) => {
                        (answer.route, self.observed_now(), RouteLookup::View)
                    }
                    // A quorum read is a fact this process now holds.
                    (ViewSource::Authority, _) => {
                        (answer.route, self.observed_now(), RouteLookup::Store)
                    }
                }
            }
        };
        self.route_cache_metrics.lookup(lookup);
        let route = tokio::time::timeout_at(
            deadline,
            self.cache_queried_route_result(session_id, route, origin, observed_generation),
        )
        .await
        .map_err(|_| lookup_timeout())?;
        self.reject_pending_release(session_id).await?;
        Ok(route)
    }

    /// An `Observed` origin for a fact learned now, after its write was
    /// acknowledged or its quorum read returned.
    fn observed_now(&self) -> RouteOrigin {
        RouteOrigin::Observed {
            fact: self.applied.observe(),
            at: tokio::time::Instant::now(),
        }
    }

    /// Authoritative, admission-bounded route read for a control mutation.
    /// Unlike media GET routing this deliberately bypasses the route cache:
    /// an owner epoch may advance before this replica applies it. The same query
    /// shards still prevent random capability probes from creating unbounded
    /// concurrent consensus reads.
    pub async fn control_route(
        &self,
        session_id: &str,
    ) -> Result<Option<MediaSessionRoute>, ControlRouteError> {
        self.reject_pending_release(session_id)
            .await
            .map_err(|_| ControlRouteError::ReleasePendingBeforeRead)?;
        let deadline = tokio::time::Instant::now() + ROUTE_QUERY_DEADLINE;
        let shard = route_hash(session_id) % self.route_queries.len();
        let _query = tokio::time::timeout_at(deadline, self.route_queries[shard].lock())
            .await
            .map_err(|_| ControlRouteError::AdmissionTimeout)?;
        let route = tokio::time::timeout_at(deadline, async {
            #[cfg(any(test, feature = "test-support"))]
            self.wait_route_store_gate().await;
            read_media_session_route(&*self.store, RouteReadSite::Control, session_id).await
        })
        .await
        .map_err(|_| ControlRouteError::LookupTimeout)?
        .map_err(ControlRouteError::Store)?;
        self.reject_pending_release(session_id)
            .await
            .map_err(|_| ControlRouteError::ReleasePendingAfterRead)?;
        Ok(route)
    }

    /// Install a fail-closed publication fence before beginning the durable
    /// release mutation, or join the exact settlement already elected for
    /// this capability. A duplicate DELETE never consumes another worker
    /// permit and observes the elected transaction's eventual HTTP result.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn begin_release_reconciliation(&self, session_id: &str) -> ReleaseAdmission {
        self.begin_release_reconciliation_with_intent(session_id, ReleaseIntent::CLIENT)
            .await
    }

    /// First writer wins the terminal cause as well as the settlement. A
    /// concurrent DELETE/admin stop joins the exact transaction and cannot
    /// relabel its later reconciliation or peer acknowledgement.
    pub async fn begin_release_reconciliation_with_intent(
        &self,
        session_id: &str,
        intent: ReleaseIntent,
    ) -> ReleaseAdmission {
        let shard = route_hash(session_id) % self.release_fences.len();
        let mut releases = self.release_fences[shard]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(release) = releases.get(session_id) {
            return ReleaseAdmission::Joined(Arc::clone(&release.settlement));
        }
        if self
            .release_fence_count
            .try_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |count| {
                    (count < MAX_PENDING_RELEASE_RECONCILIATIONS).then_some(count.saturating_add(1))
                },
            )
            .is_err()
        {
            return ReleaseAdmission::Full;
        }
        let settlement = Arc::new(ReleaseSettlement::new());
        releases.insert(
            session_id.to_owned(),
            PendingReleaseReconciliation {
                failures: 0,
                next_attempt: tokio::time::Instant::now(),
                // The admitted HTTP owner performs the first exact mutation.
                in_flight: true,
                route_pending: true,
                owner_projection: None,
                projection_deadline: None,
                intent,
                settlement: Arc::clone(&settlement),
            },
        );
        drop(releases);
        let shard = route_hash(session_id) % self.route_generations.len();
        self.route_generations[shard].fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        ReleaseAdmission::Won(settlement)
    }

    /// Publish the exact durable tombstone before lifting the temporary
    /// release fence. Subsequent requests therefore see terminal state rather
    /// than falling back to a process-local actor in the cleanup gap.
    pub async fn complete_release_with_route(
        &self,
        route: MediaSessionRoute,
    ) -> Option<DurableReleaseProof> {
        // A durable proof must describe actual authoritative state, not a
        // process-local normalization. Treat a backend contract violation as
        // commit-unknown and retain the release generation fail closed.
        if route.state != "ended" {
            tracing::error!(
                session = %crate::transcode::session_log_id(&route.session_id),
                incarnation = %route.incarnation_id,
                state = %route.state,
                "Store returned a nonterminal route for media-session End"
            );
            return None;
        }
        // Ended rows reuse the publication field as durable terminal-owner
        // projection state: sentinel = not yet observed, finite = fallback
        // armed from this exact post-End observation, zero = acknowledged or
        // exact boundary proof complete. A process restart therefore resumes
        // one persisted interval instead of minting another forever.
        let route = if route.publication_ready_at_ms == MEDIA_SESSION_PUBLICATION_BLOCKED {
            let observed_at_ms = unix_ms();
            let projection_safe_at_ms = observed_at_ms.saturating_add(
                i64::try_from(TERMINAL_PROJECTION_SAFETY_WINDOW.as_millis()).unwrap_or(i64::MAX),
            );
            match self
                .store
                .arm_media_session_terminal_projection(
                    &route.incarnation_id,
                    &route.owner_node_id,
                    route.owner_epoch,
                    projection_safe_at_ms,
                    observed_at_ms,
                )
                .await
            {
                Ok(Some(armed)) => armed,
                Ok(None) | Err(_) => return None,
            }
        } else {
            route
        };
        let session_id = route.session_id.clone();
        let terminal_projection_complete = route.publication_ready_at_ms == 0;
        let owner_projection = route.clone();
        self.cache_terminal_route(route).await;
        let shard = route_hash(&session_id) % self.release_fences.len();
        if let Some(release) = self.release_fences[shard]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&session_id)
        {
            release.route_pending = false;
            release.projection_deadline =
                (owner_projection.publication_ready_at_ms != 0).then(|| {
                    let remaining_ms = owner_projection
                        .publication_ready_at_ms
                        .saturating_sub(unix_ms())
                        .max(0);
                    tokio::time::Instant::now()
                        + Duration::from_millis(u64::try_from(remaining_ms).unwrap_or(u64::MAX))
                });
            release.owner_projection = Some(owner_projection);
            if let Some(terminal) = crate::vodserve::Terminal::from_durable_reason(
                release
                    .owner_projection
                    .as_ref()
                    .and_then(|route| route.terminal_reason.as_deref()),
            ) {
                release.intent = ReleaseIntent {
                    terminal,
                    reason: terminal.control_reason(),
                };
            }
        }
        Some(DurableReleaseProof {
            session_id,
            terminal_projection_complete,
        })
    }

    pub async fn complete_terminal_projection(
        &self,
        route: &MediaSessionRoute,
        proof: MediaSessionProjectionCompletion,
    ) -> Option<DurableReleaseProof> {
        let settled = self
            .store
            .complete_media_session_terminal_projection(
                &route.incarnation_id,
                &route.owner_node_id,
                route.owner_epoch,
                proof,
                unix_ms(),
            )
            .await
            .ok()??;
        self.complete_release_with_route(settled).await
    }

    /// Publish confirmed durable absence before lifting the temporary fence.
    /// This is the idempotent DELETE case; local capability cleanup is still
    /// performed by the owner before calling this method.
    pub async fn complete_release_absent(&self, session_id: &str) -> DurableReleaseProof {
        self.cache_route_result(session_id, None).await;
        let shard = route_hash(session_id) % self.release_fences.len();
        if let Some(release) = self.release_fences[shard]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(session_id)
        {
            release.route_pending = false;
        }
        DurableReleaseProof {
            session_id: session_id.to_owned(),
            terminal_projection_complete: true,
        }
    }

    /// Resolve every request joined to one release transaction and retire its
    /// bounded registry entry. Publication must already have a definitive
    /// terminal/absence cache before success is reported.
    pub async fn complete_release_settlement(
        &self,
        session_id: &str,
        expected: &Arc<ReleaseSettlement>,
        status: StatusCode,
    ) {
        let shard = route_hash(session_id) % self.release_fences.len();
        let mut releases = self.release_fences[shard]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if releases
            .get(session_id)
            .is_some_and(|release| Arc::ptr_eq(&release.settlement, expected))
        {
            // Publish the result while the exact election is still installed.
            // A new same-id request can only elect after every follower of
            // this transaction has an observable terminal value.
            expected.complete(status);
            releases.remove(session_id);
            self.release_fence_count
                .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        }
    }

    /// Transfer a commit-unknown first attempt from its HTTP task to the
    /// process lifecycle reconciler. The entry remains the publication fence;
    /// no additional task is created by a retrying DELETE for the same
    /// capability.
    pub async fn defer_release_reconciliation(
        &self,
        session_id: &str,
        expected: &Arc<ReleaseSettlement>,
    ) {
        let shard = route_hash(session_id) % self.release_fences.len();
        let mut releases = self.release_fences[shard]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(release) = releases.get_mut(session_id) else {
            return;
        };
        if !Arc::ptr_eq(&release.settlement, expected) {
            return;
        }
        release.failures = release.failures.saturating_add(1);
        release.next_attempt =
            tokio::time::Instant::now() + release_reconciliation_retry_delay(release.failures);
        release.in_flight = false;
    }

    async fn queue_release_owner_projection(
        &self,
        session_id: &str,
        expected: &Arc<ReleaseSettlement>,
    ) {
        let shard = route_hash(session_id) % self.release_fences.len();
        let mut releases = self.release_fences[shard]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(release) = releases.get_mut(session_id) else {
            return;
        };
        if Arc::ptr_eq(&release.settlement, expected) {
            release.next_attempt = tokio::time::Instant::now();
            release.in_flight = false;
        }
    }

    async fn take_release_reconciliation_candidates(
        &self,
    ) -> Vec<(
        String,
        Arc<ReleaseSettlement>,
        Option<MediaSessionRoute>,
        Option<tokio::time::Instant>,
        ReleaseIntent,
    )> {
        let now = tokio::time::Instant::now();
        let mut candidates = Vec::with_capacity(RELEASE_RECONCILIATION_FANOUT);
        for shard in self.release_fences.iter() {
            if candidates.len() >= RELEASE_RECONCILIATION_FANOUT {
                break;
            }
            let mut releases = shard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let selected = releases
                .iter()
                .filter(|(_, release)| !release.in_flight && release.next_attempt <= now)
                .take(RELEASE_RECONCILIATION_FANOUT - candidates.len())
                .map(|(session_id, release)| {
                    (
                        session_id.clone(),
                        Arc::clone(&release.settlement),
                        release.owner_projection.clone(),
                        release.projection_deadline,
                        release.intent,
                    )
                })
                .collect::<Vec<_>>();
            for (session_id, _, _, _, _) in &selected {
                if let Some(release) = releases.get_mut(session_id) {
                    release.in_flight = true;
                }
            }
            candidates.extend(selected);
        }
        candidates
    }

    async fn reject_pending_release(&self, session_id: &str) -> Result<(), StoreError> {
        let shard = route_hash(session_id) % self.release_fences.len();
        if self.release_fences[shard]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .is_some_and(|release| release.route_pending)
        {
            return Err(StoreError::Database(
                "media-session release reconciliation in progress".to_owned(),
            ));
        }
        Ok(())
    }

    pub async fn cache_route(&self, route: MediaSessionRoute) {
        let session_id = route.session_id.clone();
        self.cache_route_result(&session_id, Some(route)).await;
    }

    fn route_generation(&self, session_id: &str) -> u64 {
        let shard = route_hash(session_id) % self.route_generations.len();
        self.route_generations[shard].load(std::sync::atomic::Ordering::Acquire)
    }

    /// Publish an active route only if no activation or terminal owner changed
    /// this cache shard after the authoritative operation began. Release
    /// admission advances the generation before its Store End, so a delayed
    /// takeover cannot overwrite the tombstone it eventually publishes.
    async fn cache_route_if_generation(
        &self,
        route: MediaSessionRoute,
        observed_generation: u64,
    ) -> bool {
        let session_id = route.session_id.clone();
        let origin = self.observed_now();
        let mut routes = self.lock_routes(RouteLockSite::GenerationInsert).await;
        let shard = route_hash(&session_id) % self.route_generations.len();
        if self.route_generations[shard].load(std::sync::atomic::Ordering::Acquire)
            != observed_generation
        {
            return false;
        }
        self.route_generations[shard].fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        crate::telemetry::diagnostics(Arc::clone(&self.store)).route(&route);
        self.insert_cached_route(&mut routes, &session_id, Some(route), origin);
        true
    }

    /// Publish a durable end as a typed terminal cache entry before process-
    /// local cleanup begins. This suppresses both a prior active owner and an
    /// in-flight stale query without turning the tombstone into an absence
    /// that could fall through to a still-live local actor.
    pub async fn cache_terminal_route(&self, mut route: MediaSessionRoute) {
        if route.state == "active" {
            // Fail closed even if a backend violates `end_media_session`'s
            // return contract. The exact owner/incarnation facts remain
            // intact; only publication authority is normalized terminal.
            route.state = "ended".to_owned();
        }
        route.lease_expires_at_ms = route.lease_expires_at_ms.min(unix_ms());
        self.cache_route(route).await;
    }

    /// The cache's answer for `session_id`, or what to read instead. A stale
    /// or closed `View` entry is removed when touched. An `Observed` entry is
    /// retired (removed) or found past its lease only while `exclusive` — the
    /// lookup holds the session's single-flight shard — so a lookup's read in
    /// flight never loses the publication it must defer to; without the
    /// shard either is simply a miss.
    async fn cached_route(&self, session_id: &str, exclusive: bool) -> CachedLookup {
        let now = tokio::time::Instant::now();
        let mut routes = self.lock_routes(RouteLockSite::Lookup).await;
        let Some(cached) = routes.get(session_id) else {
            return CachedLookup::View;
        };
        match cached.origin {
            RouteOrigin::View(stamp) => match self.applied.check(stamp) {
                StampCheck::Current => {
                    return CachedLookup::Hit(cached.route.clone(), RouteLookup::CacheHit);
                }
                StampCheck::Stale => self.applied.note_reload(),
                StampCheck::Closed(_) => {}
            },
            RouteOrigin::Observed { fact, at } => {
                // Retired only into a view that can answer: in the legacy
                // layout, or with no slot, the fact lives out its lease.
                if !(self.applied.answers_routes() && self.applied.floor_met(fact)) {
                    if now.saturating_duration_since(at) < OBSERVED_ROUTE_LEASE {
                        return CachedLookup::Hit(cached.route.clone(), RouteLookup::Observed);
                    }
                    // Past its lease: one quorum read replaces it, and only
                    // when that read lands. Until then the entry stays, so an
                    // error, a timeout or a cancelled request never leaves a
                    // lagging replica to answer this row.
                    return CachedLookup::Quorum;
                }
                if !exclusive {
                    return CachedLookup::View;
                }
                // Retired: the replica holds the fact and the image is stable.
            }
        }
        routes.remove(session_id);
        self.route_cache_metrics.cache_entries(routes.len());
        CachedLookup::View
    }

    /// A quorum verdict taken after a cached lookup replaces a cached view
    /// answer for the same session with the verdict as an `Observed` fact
    /// (§4.4: a quorum read is a fact this process holds). A replica that
    /// trails the verdict is then not relayed to again on every request, and
    /// a confirmed absence is not confirmed again within the fact's lease. It
    /// never displaces an `Observed` entry, and does nothing without an entry.
    pub async fn adopt_authoritative_route(
        &self,
        session_id: &str,
        route: Option<MediaSessionRoute>,
    ) {
        let origin = self.observed_now();
        let mut routes = self.lock_routes(RouteLockSite::Insert).await;
        if routes
            .get(session_id)
            .is_some_and(|cached| matches!(cached.origin, RouteOrigin::View(_)))
        {
            self.insert_cached_route(&mut routes, session_id, route, origin);
        }
    }

    /// Whether the cache holds `session_id` as a fact (an `Observed` entry:
    /// a publication of this process or a quorum read within its lease)
    /// rather than as a view answer, so a non-active answer from it needs no
    /// confirming quorum read.
    pub async fn cached_route_is_a_fact(&self, session_id: &str) -> bool {
        self.lock_routes(RouteLockSite::Lookup)
            .await
            .get(session_id)
            .is_some_and(|cached| matches!(cached.origin, RouteOrigin::Observed { .. }))
    }

    /// The entry the cache holds for `session_id`, as it is, without
    /// checking or retiring it.
    #[cfg(test)]
    pub(crate) async fn cached_route_entry(
        &self,
        session_id: &str,
    ) -> Option<Option<MediaSessionRoute>> {
        self.routes
            .lock()
            .await
            .get(session_id)
            .map(|cached| cached.route.clone())
    }

    async fn cache_route_result(&self, session_id: &str, route: Option<MediaSessionRoute>) {
        if let Some(route) = &route {
            crate::telemetry::diagnostics(Arc::clone(&self.store)).route(route);
        }
        let origin = self.observed_now();
        let mut routes = self.lock_routes(RouteLockSite::Insert).await;
        let generation_shard = route_hash(session_id) % self.route_generations.len();
        self.route_generations[generation_shard].fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        self.insert_cached_route(&mut routes, session_id, route, origin);
    }

    /// Publish a lookup's answer only if no activation or terminal transition
    /// produced a newer authoritative cache entry while the read was in
    /// flight. This closes the miss-before-activation race without making
    /// activation wait behind a potentially slow consensus lookup. An
    /// unretired `Observed` entry is replaced only by another fact (the
    /// quorum read that renews it), never by a view answer. On a generation
    /// mismatch the read lost a race with a publication and answers what the
    /// cache now holds — `None` when that publication's entry is gone, the
    /// fail-closed answer for a read that may predate a release.
    async fn cache_queried_route_result(
        &self,
        session_id: &str,
        route: Option<MediaSessionRoute>,
        origin: RouteOrigin,
        observed_generation: u64,
    ) -> Option<MediaSessionRoute> {
        let mut routes = self.lock_routes(RouteLockSite::QueriedInsert).await;
        let generation_shard = route_hash(session_id) % self.route_generations.len();
        if self.route_generations[generation_shard].load(std::sync::atomic::Ordering::Acquire)
            != observed_generation
        {
            return routes
                .get(session_id)
                .and_then(|cached| cached.route.clone());
        }
        if let Some(cached) = routes.get(session_id) {
            if matches!(cached.origin, RouteOrigin::Observed { .. })
                && !matches!(origin, RouteOrigin::Observed { .. })
            {
                return cached.route.clone();
            }
        }
        if let Some(route) = &route {
            crate::telemetry::diagnostics(Arc::clone(&self.store)).route(route);
        }
        self.insert_cached_route(&mut routes, session_id, route.clone(), origin);
        route
    }

    /// Insert one entry. A full cache first evicts by one scan, in this
    /// order: the first `View` entry whose table moved; else the oldest entry
    /// that can go without a floor — a `View` entry, or an `Observed` fact the
    /// replica holds (or one no view could revive: legacy layout, SQLite);
    /// and only when every entry is an unretired `Observed` fact, the oldest
    /// of those, which closes the route view until the replica contains it
    /// (`hold_floor`). So a spray of new ids evicts view answers, never the
    /// release this node just published, and dropping a fact never lets a
    /// lagging replica answer its row.
    fn insert_cached_route(
        &self,
        routes: &mut HashMap<String, CachedRoute>,
        session_id: &str,
        route: Option<MediaSessionRoute>,
        origin: RouteOrigin,
    ) {
        if routes.len() >= MAX_ROUTE_CACHE_ENTRIES && !routes.contains_key(session_id) {
            let answers = self.applied.answers_routes();
            let mut walked = 0_usize;
            let mut stale = None;
            let mut oldest_free: Option<(&String, u64)> = None;
            let mut oldest_fact: Option<(&String, u64, RouteFact)> = None;
            for (key, cached) in routes.iter() {
                walked += 1;
                let free = match cached.origin {
                    RouteOrigin::View(stamp) => {
                        if !self.applied.same_image(stamp) {
                            stale = Some(key);
                            break;
                        }
                        true
                    }
                    RouteOrigin::Observed { fact, .. } => {
                        if !answers || self.applied.floor_met(fact) {
                            true
                        } else {
                            if oldest_fact.is_none_or(|(_, sequence, _)| cached.sequence < sequence)
                            {
                                oldest_fact = Some((key, cached.sequence, fact));
                            }
                            false
                        }
                    }
                };
                if free && oldest_free.is_none_or(|(_, sequence)| cached.sequence < sequence) {
                    oldest_free = Some((key, cached.sequence));
                }
            }
            self.route_cache_metrics.pruned(walked);
            let victim = match (stale.or(oldest_free.map(|(key, _)| key)), oldest_fact) {
                (Some(key), _) => Some(key.clone()),
                (None, Some((key, _, fact))) => {
                    self.applied.hold_floor(fact);
                    Some(key.clone())
                }
                (None, None) => None,
            };
            if let Some(victim) = victim {
                routes.remove(&victim);
            }
        }
        let sequence = self
            .route_sequence
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        routes.insert(
            session_id.to_owned(),
            CachedRoute {
                route,
                origin,
                sequence,
            },
        );
        self.route_cache_metrics.cache_entries(routes.len());
    }

    /// Hand a freshly activated local worker to the renewal loop before its
    /// next store inventory. If the store disappears in that exact window,
    /// the worker still knows the committed expiry and self-fences on time.
    ///
    /// A prepared successor enters here immediately after its durable commit,
    /// while its publication fence is still set. That route is active and no
    /// longer has a preparation-ledger row, so it must renew while predecessor
    /// projection completes. Callers never seed an uncommitted preparation.
    pub async fn seed_owned_lease(&self, route: &MediaSessionRoute) {
        if route.state != "active" {
            debug_assert!(
                false,
                "only active media-session routes may enter lease accounting"
            );
            return;
        }
        self.lease_seeds.lock().await.insert(
            route.incarnation_id.clone(),
            (
                route.session_id.clone(),
                route.owner_epoch,
                route.lease_expires_at_ms,
                durable_route_is_vod(route),
            ),
        );
    }

    /// Whether an adoption has left a seed the next tick will take.
    async fn has_lease_seeds(&self) -> bool {
        !self.lease_seeds.lock().await.is_empty()
    }

    async fn take_lease_seeds(&self) -> HashMap<String, LeaseSeed> {
        std::mem::take(&mut *self.lease_seeds.lock().await)
    }

    async fn peer_base(
        &self,
        node_id: &str,
        deadline: tokio::time::Instant,
    ) -> Result<String, PeerTransportError> {
        self.peer_base_for(node_id, deadline, crate::cluster::Purpose::MediaWorkers)
            .await
    }

    async fn peer_base_for(
        &self,
        node_id: &str,
        deadline: tokio::time::Instant,
        purpose: crate::cluster::Purpose,
    ) -> Result<String, PeerTransportError> {
        owner_base(
            tokio::time::timeout_at(deadline, self.directory.peers(purpose))
                .await
                .ok(),
            node_id,
        )
    }

    /// Shared receiver bytes retain the existing authenticated streaming driver.
    /// `incarnation` is the assignment that registers the connection; Plex
    /// playback's resources use the same driver on their own path and name
    /// none, because a Plex session holds no receiver custody.
    pub async fn receiver_forward_stream(
        &self,
        owner_node_id: &str,
        incarnation: Option<uuid::Uuid>,
        path: &'static str,
        body: Vec<u8>,
        deadline: tokio::time::Instant,
    ) -> Result<reqwest::Response, PeerTransportError> {
        if !matches!(
            path,
            "/internal/cluster/sharing/receiver/forward"
                | "/internal/cluster/sharing/receiver/plex/forward"
        ) || body.len() > 128 * 1024
            || tokio::time::Instant::now() >= deadline
        {
            return Err(PeerTransportError::InvalidResponse);
        }
        let base = self.peer_base(owner_node_id, deadline).await?;
        self.transport_for(incarnation)
            .request_stream(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                path,
                body,
                deadline,
                PeerAuthMode::ExactRequest,
            )
            .await
    }

    /// Only the named receiver control/custody operations use signed replies.
    /// `custody` names the assignment when the owner registers the connection.
    pub async fn receiver_forward_bounded(
        &self,
        owner_node_id: &str,
        custody: Option<uuid::Uuid>,
        path: &'static str,
        body: Vec<u8>,
        deadline: tokio::time::Instant,
    ) -> Result<PeerResponse, PeerTransportError> {
        if !matches!(
            path,
            "/internal/cluster/sharing/receiver/control"
                | "/internal/cluster/sharing/receiver/register"
                | "/internal/cluster/sharing/receiver/ack"
                | "/internal/cluster/sharing/receiver/plex/control"
        ) || body.len() > 128 * 1024
            || tokio::time::Instant::now() >= deadline
        {
            return Err(PeerTransportError::InvalidResponse);
        }
        let base = self.peer_base(owner_node_id, deadline).await?;
        self.transport_for(custody)
            .request(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                path,
                body,
                deadline,
                64 * 1024,
                PeerAuthMode::ExactRequestAndMemberResponse,
            )
            .await
    }

    /// Source body relay: keep byte backpressure and accepted-writer custody.
    /// `incarnation` is the assignment that registers the connection.
    pub async fn source_forward_stream(
        &self,
        owner_node_id: &str,
        incarnation: uuid::Uuid,
        body: Vec<u8>,
        deadline: tokio::time::Instant,
    ) -> Result<reqwest::Response, PeerTransportError> {
        if body.len() > 1024 * 1024 {
            return Err(PeerTransportError::InvalidResponse);
        }
        let base = self.peer_base(owner_node_id, deadline).await?;
        self.transport
            .for_custody(incarnation)
            .request_stream(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                "/internal/cluster/sharing/source/forward",
                body,
                deadline,
                PeerAuthMode::ExactRequest,
            )
            .await
    }

    /// Bounded Source control and custody answers authenticate status/body too.
    /// `custody` names the assignment when the owner registers the connection.
    pub async fn source_forward_bounded(
        &self,
        owner_node_id: &str,
        custody: Option<uuid::Uuid>,
        path: &'static str,
        body: Vec<u8>,
        deadline: tokio::time::Instant,
    ) -> Result<PeerResponse, PeerTransportError> {
        if body.len() > 1024 * 1024
            || !matches!(
                path,
                SOURCE_LOCATE_PATH
                    | "/internal/cluster/sharing/source/prepare"
                    | "/internal/cluster/sharing/source/control"
                    | "/internal/cluster/sharing/source/register"
                    | "/internal/cluster/sharing/source/ack"
            )
        {
            return Err(PeerTransportError::InvalidResponse);
        }
        let base = self.peer_base(owner_node_id, deadline).await?;
        let auth = PeerAuthMode::ExactRequestAndMemberResponse;
        if path == SOURCE_LOCATE_PATH {
            return self
                .transport
                .request_with_static_header(
                    owner_node_id,
                    &base,
                    reqwest::Method::POST,
                    path,
                    body,
                    deadline,
                    64 * 1024,
                    auth,
                    (SOURCE_LOCATE_FILESYSTEM_HEADER, SOURCE_LOCATE_FILESYSTEM_V1),
                )
                .await;
        }
        self.transport_for(custody)
            .request(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                path,
                body,
                deadline,
                64 * 1024,
                auth,
            )
            .await
    }

    fn transport_for(&self, custody: Option<uuid::Uuid>) -> PeerTransport {
        custody.map_or_else(
            || self.transport.clone(),
            |incarnation| self.transport.for_custody(incarnation),
        )
    }

    pub async fn start_remote(
        &self,
        owner_node_id: &str,
        request: &RemoteStartRequest,
        upgrade: Option<&processed_upgrade_wire::RemoteUpgrade>,
        deadline: tokio::time::Instant,
        initial_hardware_cutoff: Option<i64>,
        may_dispatch: impl FnOnce() -> Result<(), RemoteStartFailure>,
    ) -> Result<RemoteSessionStart, RemoteStartFailure> {
        let upgraded_body = upgrade
            .filter(|_| initial_hardware_cutoff.is_none())
            .and_then(|upgrade| {
                serde_json::to_vec(&processed_upgrade_wire::RemoteUpgradeStart {
                    start: request,
                    upgrade: upgrade.clone(),
                })
                .ok()
            })
            .filter(|body| body.len() <= MAX_CONTROL_REQUEST_BYTES);
        let used_upgrade_envelope = upgraded_body.is_some();
        let legacy_body =
            || serde_json::to_vec(request).map_err(|_| PeerTransportError::InvalidResponse);
        let body = match (initial_hardware_cutoff, upgraded_body) {
            (Some(cutoff_unix_ms), _) => serde_json::to_vec(&InitialHardwareRemoteStart {
                cutoff_unix_ms,
                start: request,
            })
            .map_err(|_| PeerTransportError::InvalidResponse)?,
            (None, Some(body)) => body,
            // The optional part must not turn a valid ordinary START into a
            // capacity or envelope refusal.
            (None, None) => legacy_body()?,
        };
        if body.len() > MAX_CONTROL_REQUEST_BYTES {
            return Err(PeerTransportError::InvalidResponse.into());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(PeerTransportError::TimedOut.into());
        }
        let base = self.peer_base(owner_node_id, deadline).await?;
        may_dispatch()?;
        let send = |body| {
            self.transport.request_with_static_header(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                START_PATH,
                body,
                deadline,
                MAX_START_RESPONSE_BYTES,
                PeerAuthMode::ExactRequest,
                (REMOTE_START_OWNERSHIP_HEADER, REMOTE_START_OWNERSHIP_V1),
            )
        };
        let mut response = send(body).await?;
        // A recently advertised worker can restart into an older binary.
        // START's 400 is before producer allocation; a missing or ambiguous
        // reply still follows the usual exact-incarnation retry.
        if used_upgrade_envelope && response.status == reqwest::StatusCode::BAD_REQUEST {
            response = send(legacy_body()?).await?;
        }
        // The worker's own word that it cannot take this start now: the
        // status its start route answers for a capacity refusal, a serving
        // fence or start infrastructure, each of which a retry can outlive.
        if response.status == reqwest::StatusCode::SERVICE_UNAVAILABLE {
            return Err(remote_start_refusal(&response.body));
        }
        if response.status == reqwest::StatusCode::CONFLICT
            && remote_start_plan_changed(&response.body)
        {
            return Err(RemoteStartFailure::PlanChanged);
        }
        let started = decode_remote_start_response(response)?;
        if request.retained_output_receiver != Some(1) && started.info.retained_output.is_some() {
            return Err(PeerTransportError::InvalidResponse.into());
        }
        Ok(started)
    }

    /// Authenticated, bounded transport for the separate adaptive worker
    /// protocol. A 202 or an uncertain reply is never converted into a new
    /// attempt: callers reread the exact Store/worker status and replay the
    /// original operation.
    #[cfg(target_os = "linux")]
    pub async fn adaptive_attempt_peer_request<T: Serialize>(
        &self,
        owner_node_id: &str,
        path: &'static str,
        value: &T,
        deadline: tokio::time::Instant,
    ) -> Result<PeerResponse, PeerTransportError> {
        if !matches!(
            path,
            ADAPTIVE_ATTEMPT_PREPARE_PATH
                | ADAPTIVE_ATTEMPT_ADOPT_PATH
                | ADAPTIVE_ATTEMPT_CANCEL_PATH
                | ADAPTIVE_ATTEMPT_STATUS_PATH
        ) || tokio::time::Instant::now() >= deadline
        {
            return Err(PeerTransportError::InvalidResponse);
        }
        let body = Self::encode_adaptive_attempt_request(value)?;
        let base = self.peer_base(owner_node_id, deadline).await?;
        self.transport
            .request(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                path,
                body,
                deadline,
                MAX_START_RESPONSE_BYTES,
                PeerAuthMode::ExactRequest,
            )
            .await
    }

    /// Old workers can still complete the same Adopt. Only a signed response
    /// can add evidence about loss of the admitted serving generation.
    #[cfg(target_os = "linux")]
    pub async fn adaptive_original_adopt_peer_request(
        &self,
        owner_node_id: &str,
        value: &AdaptiveAttemptAdoptV1,
        deadline: tokio::time::Instant,
    ) -> Result<(PeerResponse, bool), PeerTransportError> {
        if tokio::time::Instant::now() >= deadline {
            return Err(PeerTransportError::TimedOut);
        }
        let body = Self::encode_adaptive_attempt_request(value)?;
        let base = self.peer_base(owner_node_id, deadline).await?;
        self.transport
            .request_with_optional_member_response(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                ADAPTIVE_ATTEMPT_ADOPT_PATH,
                body,
                deadline,
                MAX_START_RESPONSE_BYTES,
            )
            .await
    }

    #[cfg(target_os = "linux")]
    fn encode_adaptive_attempt_request<T: Serialize>(
        value: &T,
    ) -> Result<Vec<u8>, PeerTransportError> {
        struct BoundedBody(Vec<u8>);
        impl std::io::Write for BoundedBody {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let next = self
                    .0
                    .len()
                    .checked_add(bytes.len())
                    .filter(|next| *next <= MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES)
                    .ok_or_else(|| {
                        std::io::Error::other("adaptive request exceeds its fixed envelope")
                    })?;
                if next > self.0.capacity() {
                    return Err(std::io::Error::other(
                        "adaptive request would grow after reservation",
                    ));
                }
                self.0.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut body = BoundedBody(Vec::new());
        body.0
            .try_reserve_exact(MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES)
            .map_err(|_| PeerTransportError::InvalidResponse)?;
        if body.0.capacity() > MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES {
            return Err(PeerTransportError::InvalidResponse);
        }
        serde_json::to_writer(&mut body, value).map_err(|_| PeerTransportError::InvalidResponse)?;
        Ok(body.0)
    }

    pub async fn activate_remote(
        &self,
        owner_node_id: &str,
        request: &RemoteActivateRequest,
        deadline: tokio::time::Instant,
    ) -> Result<(), PeerTransportError> {
        let body = serde_json::to_vec(request).map_err(|_| PeerTransportError::InvalidResponse)?;
        if body.len() > MAX_ACTIVATION_REQUEST_BYTES || tokio::time::Instant::now() >= deadline {
            return Err(PeerTransportError::InvalidResponse);
        }
        let base = self.peer_base(owner_node_id, deadline).await?;
        let response = self
            .transport
            .request(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                ACTIVATE_PATH,
                body,
                deadline,
                4 * 1024,
                PeerAuthMode::ExactRequest,
            )
            .await?;
        if matches!(
            response.status,
            reqwest::StatusCode::NO_CONTENT | reqwest::StatusCode::ACCEPTED
        ) {
            Ok(())
        } else if response.status == reqwest::StatusCode::REQUEST_TIMEOUT {
            Err(PeerTransportError::TimedOut)
        } else {
            Err(PeerTransportError::InvalidResponse)
        }
    }

    pub async fn prepare_remote(
        &self,
        owner_node_id: &str,
        request: &RemotePrepareRequest,
        deadline: tokio::time::Instant,
    ) -> Result<(), PeerTransportError> {
        let body = serde_json::to_vec(request).map_err(|_| PeerTransportError::InvalidResponse)?;
        if body.len() > MAX_CONTROL_REQUEST_BYTES || tokio::time::Instant::now() >= deadline {
            return Err(PeerTransportError::InvalidResponse);
        }
        let base = self.peer_base(owner_node_id, deadline).await?;
        let response = self
            .transport
            .request(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                PREPARE_PATH,
                body,
                deadline,
                4 * 1024,
                PeerAuthMode::ExactRequest,
            )
            .await?;
        if response.status == reqwest::StatusCode::NO_CONTENT {
            Ok(())
        } else if response.status == reqwest::StatusCode::REQUEST_TIMEOUT {
            Err(PeerTransportError::TimedOut)
        } else {
            Err(PeerTransportError::InvalidResponse)
        }
    }

    pub async fn abort_remote(
        &self,
        owner_node_id: &str,
        request: &RemoteAbortRequest,
    ) -> Result<(), PeerTransportError> {
        let deadline = deadline_after(ABORT_DEADLINE);
        let base = self.peer_base(owner_node_id, deadline).await?;
        let body = serde_json::to_vec(request).map_err(|_| PeerTransportError::InvalidResponse)?;
        let mut response = self
            .transport
            .request(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                ABORT_PATH,
                body,
                deadline,
                1_024,
                PeerAuthMode::ExactRequest,
            )
            .await?;
        // The original strict envelope had no `reason`. An old
        // deny_unknown_fields endpoint rejects the new request before
        // settlement, so retry the same exact/idempotent abort once with the
        // legacy body. New peers consume the first request and preserve the
        // honest release/supersession reason.
        if let Some(body) = remote_abort_legacy_retry_body(request, response.status)? {
            response = self
                .transport
                .request(
                    owner_node_id,
                    &base,
                    reqwest::Method::POST,
                    ABORT_PATH,
                    body,
                    deadline,
                    1_024,
                    PeerAuthMode::ExactRequest,
                )
                .await?;
        }
        if response.status.is_success() {
            Ok(())
        } else {
            Err(PeerTransportError::InvalidResponse)
        }
    }

    pub async fn relay(
        &self,
        owner_node_id: &str,
        request: &RelayRequest,
        #[cfg(target_os = "linux")] protection: Option<
            Arc<crate::admission::ProtectedPlaybackLane>,
        >,
    ) -> Result<Response<Body>, PeerTransportError> {
        let body = serde_json::to_vec(request).map_err(|_| PeerTransportError::InvalidResponse)?;
        if body.len() > MAX_CONTROL_REQUEST_BYTES {
            return Err(PeerTransportError::InvalidResponse);
        }
        let now = tokio::time::Instant::now();
        let budget = request
            .transport_budget_at(unix_ms())
            .ok_or(PeerTransportError::TimedOut)?;
        let deadline = now + budget;
        let base = self
            .peer_base_for(owner_node_id, deadline, request.resource.peer_purpose())
            .await?;
        let response = self
            .transport
            .request_stream(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                RELAY_PATH,
                body,
                deadline,
                PeerAuthMode::ExactRequest,
            )
            .await?;
        relay_response_with_limits_observed(
            response,
            MAX_ADMITTED_MEDIA_BODY_LIFETIME,
            MEDIA_BODY_NO_PROGRESS_TIMEOUT,
            None,
            None,
            None,
            None,
            #[cfg(target_os = "linux")]
            protection,
        )
    }

    /// Exact authenticated closure of an outer accepted driver. No request
    /// timeout or missing registry entry is interpreted as physical closure.
    pub async fn close_sharing_ingress(
        &self,
        ingress_node: &str,
        request: &crate::sharing_connection_custody::DriverCloseRequest,
    ) -> Result<crate::sharing_connection_custody::DriverClosureReceipt, PeerTransportError> {
        use crate::sharing_connection_custody::{DriverClosureReceipt, CLOSE_PATH};
        let remaining = request.deadline_unix_ms.saturating_sub(unix_ms());
        if !request.driver.valid()
            || !(1..=9_007_199_254_740_991).contains(&request.registration_sequence)
            || request.expected_owner_epoch <= 0
            || !matches!(request.principal_kind.as_str(), "source" | "receiver")
            || request.incarnation_id.is_nil()
            || !crate::sharing_connection_custody::owner_identity_valid(&request.owner_identity)
            || !(1..=315_000).contains(&remaining)
        {
            return Err(PeerTransportError::InvalidResponse);
        }
        let deadline = deadline_after(Duration::from_millis(
            u64::try_from(remaining).map_err(|_| PeerTransportError::InvalidResponse)?,
        ));
        // An ingress can retain an accepted driver while ineligible for
        // media placement. The close endpoint independently verifies the
        // signed owner, exact registration, and live driver.
        let purpose = if request.principal_kind == "source" {
            crate::cluster::Purpose::Operations
        } else {
            crate::cluster::Purpose::MediaWorkers
        };
        let base = self.peer_base_for(ingress_node, deadline, purpose).await?;
        let body = serde_json::to_vec(request).map_err(|_| PeerTransportError::InvalidResponse)?;
        let response = self
            .transport
            .request(
                ingress_node,
                &base,
                reqwest::Method::POST,
                CLOSE_PATH,
                body,
                deadline,
                2048,
                PeerAuthMode::ExactRequestAndMemberResponse,
            )
            .await?;
        if !response.status.is_success() {
            return Err(PeerTransportError::InvalidResponse);
        }
        let receipt: DriverClosureReceipt = serde_json::from_slice(&response.body)
            .map_err(|_| PeerTransportError::InvalidResponse)?;
        if !receipt.matches(&request.driver) {
            return Err(PeerTransportError::InvalidResponse);
        }
        Ok(receipt)
    }

    pub async fn quality_schedule(
        &self,
        owner_node_id: &str,
        request: &QualityScheduleRelayRequest,
    ) -> Result<Response<Body>, PeerTransportError> {
        let body = serde_json::to_vec(request).map_err(|_| PeerTransportError::InvalidResponse)?;
        if body.len() > QUALITY_SCHEDULE_MAX_BYTES {
            return Err(PeerTransportError::InvalidResponse);
        }
        let remaining = request
            .deadline_unix_ms
            .saturating_sub(unix_ms())
            .min(12_000);
        if remaining <= 0 {
            return Err(PeerTransportError::TimedOut);
        }
        let deadline = deadline_after(Duration::from_millis(remaining as u64));
        let base = self.peer_base(owner_node_id, deadline).await?;
        let (response, retry_after) = self
            .transport
            .request_with_retry_after(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                QUALITY_SCHEDULE_PATH,
                body,
                deadline,
                QUALITY_SCHEDULE_MAX_RESPONSE_BYTES,
                PeerAuthMode::ExactRequest,
            )
            .await?;
        if response.status.is_success() {
            serde_json::from_slice::<crate::vodserve::QualityScheduleResponse>(&response.body)
                .ok()
                .filter(|reply| reply.valid_for(&request.request))
                .ok_or(PeerTransportError::InvalidResponse)?;
        }
        relayed_owner_response(response.status.as_u16(), retry_after, response.body)
    }

    pub async fn retain_output(
        &self,
        owner_node_id: &str,
        request: &retain_output::RetainOutputRelayRequest,
    ) -> Result<Response<Body>, PeerTransportError> {
        let body = serde_json::to_vec(request).map_err(|_| PeerTransportError::InvalidResponse)?;
        let deadline = deadline_after(Duration::from_secs(5));
        let base = self.peer_base(owner_node_id, deadline).await?;
        let (response, retry_after) = self
            .transport
            .request_with_retry_after(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                retain_output::RETAIN_OUTPUT_PATH,
                body,
                deadline,
                1024,
                PeerAuthMode::ExactRequest,
            )
            .await?;
        relayed_owner_response(response.status.as_u16(), retry_after, response.body)
    }

    pub async fn quality_control(
        &self,
        owner_node_id: &str,
        request: &quality_control::QualityControlRelayRequest,
    ) -> Result<QualityControlRelayOutcome, PeerTransportError> {
        let body = serde_json::to_vec(request).map_err(|_| PeerTransportError::InvalidResponse)?;
        if body.len() > quality_control::QUALITY_CONTROL_MAX_BYTES {
            return Err(PeerTransportError::InvalidResponse);
        }
        let budget =
            crate::playback_control::inherited_exchange_budget(request.deadline_unix_ms, unix_ms())
                .ok_or(PeerTransportError::TimedOut)?;
        let deadline = deadline_after(budget);
        let base = self.peer_base(owner_node_id, deadline).await?;
        let (response, retry_after) = self
            .transport
            .request_with_retry_after(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                quality_control::QUALITY_CONTROL_PATH,
                body,
                deadline,
                quality_control::QUALITY_CONTROL_MAX_BYTES,
                PeerAuthMode::ExactRequest,
            )
            .await?;
        classify_quality_control_relay(response, retry_after, &request.request)
    }

    /// Mutating playback control uses its own exact-auth endpoint. It must not
    /// inherit the generic relay's read authorization merely because the M1
    /// action happens to be `none`.
    pub async fn control(
        &self,
        owner_node_id: &str,
        request: &crate::playback_control::ControlRelayRequest,
    ) -> Result<Response<Body>, PeerTransportError> {
        let mut relay_metric = crate::playback_control::RelayMetricGuard::new();
        let body = serde_json::to_vec(request).map_err(|_| {
            relay_metric.invalid_response();
            PeerTransportError::InvalidResponse
        })?;
        if body.len() > crate::playback_control::MAX_RELAY_BYTES {
            relay_metric.invalid_response();
            return Err(PeerTransportError::InvalidResponse);
        }
        let budget =
            crate::playback_control::inherited_exchange_budget(request.deadline_unix_ms, unix_ms())
                .ok_or(PeerTransportError::TimedOut)?;
        let deadline = deadline_after(budget);
        let base = self.peer_base(owner_node_id, deadline).await?;
        let response = self
            .transport
            .request(
                owner_node_id,
                &base,
                reqwest::Method::POST,
                CONTROL_PATH,
                body,
                deadline,
                crate::playback_control::MAX_RESPONSE_BYTES,
                PeerAuthMode::ExactRequest,
            )
            .await?;
        let response = validated_control_relay_response(response, request).inspect_err(|_| {
            relay_metric.invalid_response();
        })?;
        relay_metric.valid_response();
        Ok(response)
    }
}

fn classify_prepared_media_route(
    resolution: DurableRouteResolution,
    authorized: bool,
    local_node_id: &str,
    now_ms: i64,
) -> DurableRouteResolution {
    let DurableRouteResolution::OwnerTransition(route) = resolution else {
        return resolution;
    };
    let authorized = route.state == "active"
        && route.publication_ready_at_ms != 0
        && route.lease_expires_at_ms > now_ms
        && authorized;
    if !authorized {
        return DurableRouteResolution::OwnerTransition(route);
    }
    if route.owner_node_id == local_node_id {
        DurableRouteResolution::ActiveLocal(route)
    } else {
        DurableRouteResolution::ActiveRemote(route)
    }
}

fn prepared_successor_route(route: &MediaSessionRoute) -> bool {
    #[derive(Deserialize)]
    struct ResponseMarker {
        #[serde(default)]
        plan_notes: Vec<String>,
    }

    serde_json::from_str::<ResponseMarker>(&route.response_json)
        .ok()
        .is_some_and(|response| {
            response
                .plan_notes
                .iter()
                .any(|note| note == PREPARED_SUCCESSOR_PLAN_NOTE)
        })
}

fn same_media_route(left: &MediaSessionRoute, right: &MediaSessionRoute) -> bool {
    left.incarnation_id == right.incarnation_id
        && left.session_id == right.session_id
        && left.principal == right.principal
        && left.playback_id == right.playback_id
        && left.owner_node_id == right.owner_node_id
        && left.owner_epoch == right.owner_epoch
        && left.state == right.state
}

fn remote_abort_legacy_retry_body(
    request: &RemoteAbortRequest,
    status: reqwest::StatusCode,
) -> Result<Option<Vec<u8>>, PeerTransportError> {
    if request.reason.is_none()
        || !matches!(
            status,
            reqwest::StatusCode::BAD_REQUEST | reqwest::StatusCode::UNPROCESSABLE_ENTITY
        )
    {
        return Ok(None);
    }
    serde_json::to_vec(&request.without_reason())
        .map(Some)
        .map_err(|_| PeerTransportError::InvalidResponse)
}

/// The request owns the original admission until the first relay shares it.
/// The pump and response body then retain the same owner independently.
pub enum HttpRestartAdmission {
    Original {
        _owner: crate::serving_fence::RestartAdmission,
    },
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Shared(std::sync::Arc<crate::serving_fence::RestartAdmission>),
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
tokio::task_local! {
    static HTTP_RESTART_ADMISSION: std::cell::RefCell<Option<HttpRestartAdmission>>;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn scope_relay_restart_admission<F: Future>(
    admission: crate::serving_fence::RestartAdmission,
    response: F,
) -> tokio::task::futures::TaskLocalFuture<std::cell::RefCell<Option<HttpRestartAdmission>>, F> {
    HTTP_RESTART_ADMISSION.scope(
        std::cell::RefCell::new(Some(HttpRestartAdmission::Original { _owner: admission })),
        response,
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn retain_relay_restart_admission(
) -> Option<std::sync::Arc<crate::serving_fence::RestartAdmission>> {
    HTTP_RESTART_ADMISSION
        .try_with(|admission| {
            let mut admission = admission.borrow_mut();
            let owner = match admission.take()? {
                HttpRestartAdmission::Original { _owner: owner } => std::sync::Arc::new(owner),
                HttpRestartAdmission::Shared(owner) => owner,
            };
            *admission = Some(HttpRestartAdmission::Shared(std::sync::Arc::clone(&owner)));
            Some(owner)
        })
        .ok()
        .flatten()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn retain_relay_restart_admission(
) -> Option<std::sync::Arc<crate::serving_fence::RestartAdmission>> {
    None
}

/// What an owner answered a relayed quality-control exchange.
pub enum QualityControlRelayOutcome {
    Reply(quality_control::QualityControlResponse),
    /// The owner has no quality-control endpoint (an older build).
    Unsupported,
    /// The owner refused or deferred this exchange; its status, body and
    /// retry hint reach the client unchanged.
    Refused(Response<Body>),
}

/// An owner's quality-control answer, keeping its meaning across the relay.
///
/// A 404 carrying the owner's own `session_gone` body is a route miss on a
/// node that does implement the endpoint; any other 404, or a 405, is an
/// owner without the endpoint, which is what "unsupported" means. Owner
/// refusals (409/410/425) and deferrals (429/503) pass through rather than
/// collapsing into a 503 that loses the difference between "stop" and
/// "retry".
fn classify_quality_control_relay(
    response: PeerResponse,
    retry_after: Option<u32>,
    request: &quality_control::QualityControlRequest,
) -> Result<QualityControlRelayOutcome, PeerTransportError> {
    let status = response.status.as_u16();
    if response.status.is_success() {
        return serde_json::from_slice::<quality_control::QualityControlResponse>(&response.body)
            .ok()
            .filter(|reply| reply.valid_for(request))
            .map(QualityControlRelayOutcome::Reply)
            .ok_or(PeerTransportError::InvalidResponse);
    }
    let error_body =
        serde_json::from_slice::<crate::playback_control::ControlErrorBody>(&response.body)
            .ok()
            .filter(|body| body.is_valid_for_status(status));
    match (status, error_body) {
        (404, Some(body)) => quality_control_refusal(status, retry_after, Some(body)),
        (404 | 405, None) => Ok(QualityControlRelayOutcome::Unsupported),
        (409 | 410 | 425 | 429 | 503, body) => {
            // The owner answers some refusals with a bare status; an
            // unparseable body is dropped rather than relayed.
            quality_control_refusal(status, retry_after, body)
        }
        _ => Err(PeerTransportError::InvalidResponse),
    }
}

fn quality_control_refusal(
    status: u16,
    retry_after: Option<u32>,
    body: Option<crate::playback_control::ControlErrorBody>,
) -> Result<QualityControlRelayOutcome, PeerTransportError> {
    let retry_after = retry_after.or_else(|| {
        body.as_ref()
            .and_then(|body| body.retry_after_ms)
            .map(|delay_ms| delay_ms.div_ceil(1000).max(1))
    });
    let bytes = match body {
        Some(body) => serde_json::to_vec(&body).map_err(|_| PeerTransportError::InvalidResponse)?,
        None => Vec::new(),
    };
    relayed_owner_response(status, retry_after, bytes).map(QualityControlRelayOutcome::Refused)
}

/// One owner answer relayed to the client: its status and body, plus its
/// retry hint. A deferral (429/503) always carries one, so a client that
/// waits on the header never spins on an owner that omitted it.
fn relayed_owner_response(
    status: u16,
    retry_after: Option<u32>,
    body: Vec<u8>,
) -> Result<Response<Body>, PeerTransportError> {
    let retry_after = retry_after.or(matches!(status, 429 | 503).then_some(1));
    let mut builder = Response::builder()
        .status(status)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(seconds) = retry_after {
        builder = builder.header(header::RETRY_AFTER, seconds.to_string());
    }
    builder
        .body(Body::from(body))
        .map_err(|_| PeerTransportError::InvalidResponse)
}

fn validated_control_relay_response(
    response: PeerResponse,
    request: &crate::playback_control::ControlRelayRequest,
) -> Result<Response<Body>, PeerTransportError> {
    let status = StatusCode::from_u16(response.status.as_u16())
        .map_err(|_| PeerTransportError::InvalidResponse)?;
    let mut processing_header = None;
    let mut skip_header = None;
    let mut status_header = None;
    let body = if status.is_success() {
        let parsed =
            serde_json::from_slice::<crate::playback_control::ControlResponseV1>(&response.body)
                .ok()
                .filter(|parsed| parsed.is_valid_for(request))
                .ok_or(PeerTransportError::InvalidResponse)?;
        processing_header = response
            .dv_processing_header
            .as_ref()
            .and_then(|header| {
                plurx_core::transcode::dv_processing::DvEffectiveProcessingReport::from_owner_wire(
                    header.as_bytes(),
                    &request.generation,
                    parsed.effective_selection.dynamic_range.as_deref(),
                )
            })
            .and_then(|report| serde_json::to_string(&report).ok());
        skip_header = response
            .processing_skip_header
            .as_ref()
            .and_then(|header| {
                processed_upgrade_wire::ProcessingSkip::from_owner_wire(
                    header.as_bytes(),
                    &request.generation,
                )
            })
            .and_then(|report| report.owner_header());
        status_header = response
            .enhancement_status_header
            .as_ref()
            .and_then(|header| {
                processed_upgrade_wire::EnhancementStatus::from_owner_wire(
                    header.as_bytes(),
                    &request.generation,
                )
            })
            .and_then(|status| status.owner_header());
        serde_json::to_vec(&parsed).map_err(|_| PeerTransportError::InvalidResponse)?
    } else {
        let parsed =
            serde_json::from_slice::<crate::playback_control::ControlErrorBody>(&response.body)
                .ok()
                .filter(|parsed| parsed.is_valid_for_status(status.as_u16()))
                .ok_or(PeerTransportError::InvalidResponse)?;
        serde_json::to_vec(&parsed).map_err(|_| PeerTransportError::InvalidResponse)?
    };
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store");
    if let Some(report) = processing_header {
        builder = builder.header("x-plurx-dv-processing", report);
    }
    if let Some(report) = skip_header {
        builder = builder.header("x-plurx-processing-skip", report);
    }
    if let Some(status) = status_header {
        builder = builder.header(processed_upgrade_wire::ENHANCEMENT_STATUS_HEADER, status);
    }
    builder
        .body(Body::from(body))
        .map_err(|_| PeerTransportError::InvalidResponse)
}

fn route_hash(session_id: &str) -> usize {
    let mut hasher = DefaultHasher::new();
    session_id.hash(&mut hasher);
    hasher.finish() as usize
}

#[cfg(any(test, feature = "test-support"))]
fn authorizing_route(route: &MediaSessionRoute) -> bool {
    let now_ms = unix_ms();
    route.state == "active"
        && route.lease_expires_at_ms > now_ms
        && route.publication_ready_at_ms == 0
}

fn classify_durable_route(
    route: Option<MediaSessionRoute>,
    local_node_id: &str,
    now_unix_ms: i64,
) -> DurableRouteResolution {
    match route {
        None => DurableRouteResolution::Absent,
        Some(route) if route.state != "active" => DurableRouteResolution::Terminal(route),
        // The successor owns and renews its lease, but cannot publish until
        // the old generation acknowledges supersession or the hard lifetime
        // of every previously admitted response has elapsed. Reuse the
        // retryable transition classification so every public/internal media
        // path fails closed without inventing a second routing destination.
        Some(route) if route.publication_ready_at_ms != 0 => {
            DurableRouteResolution::OwnerTransition(route)
        }
        Some(route) if route.lease_expires_at_ms <= now_unix_ms => {
            DurableRouteResolution::OwnerTransition(route)
        }
        Some(route) if route.owner_node_id == local_node_id => {
            DurableRouteResolution::ActiveLocal(route)
        }
        Some(route) => DurableRouteResolution::ActiveRemote(route),
    }
}

/// What a surviving node can honestly say about a route classified as
/// [`DurableRouteResolution::OwnerTransition`] (plan §10.3, hard owner loss).
///
/// **This is deliberately not a stopwatch.** The obvious design — answer
/// "retry" for some grace period after the lease expires, then declare the
/// owner lost — cannot be made correct here. A rebooting node may recover
/// later, and takeover scans are paged (`TAKEOVER_BATCH` per
/// `TAKEOVER_INTERVAL`). One unrelated stale peer no longer stops takeover,
/// but neither bounded scans nor source availability promise a fixed deadline.
///
/// What *is* decidable is whether this route can ever be taken over at all.
/// The recipe is durable and immutable, and the refusals in
/// [`takeover_recipe_matches_route`] and `attempt_takeover` read only it. A
/// route those refuse is not waiting for anything, and that verdict does not
/// change however long the client waits — which is the common case, not the
/// exotic one: VOD and EVENT sessions are refused *by design* (§4 forbids
/// expanding the compatibility path to them), and a session created while
/// `cluster.session_takeover_enabled` was off recorded
/// `typeless_playlist: false` and is refused too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerLoss {
    /// The route is eligible for takeover, so a successor may still arrive.
    /// Retryable — for as long as the client is willing to wait, which is the
    /// client's decision to make and not the server's to guess.
    Transitioning(OwnerLossResume),
    /// The route's own persisted recipe can never be taken over. No successor
    /// is coming, and waiting cannot change that.
    Unrecoverable(OwnerLossResume),
}

impl OwnerLoss {
    /// Test convenience. Production always matches both arms, because the
    /// answer differs by more than the resume it carries.
    #[cfg(test)]
    pub(crate) fn resume(self) -> OwnerLossResume {
        match self {
            OwnerLoss::Transitioning(resume) | OwnerLoss::Unrecoverable(resume) => resume,
        }
    }
}

/// Where a reopen of a lost session should land on the source timeline.
///
/// Deliberately *not* an offer of continuity. §10.3 requires the no-snapshot
/// fallback to hand back the position and the fetched frontier and then
/// require a normal reopen — "do not guess transparency". These numbers make
/// the reopen land in the right place; nothing here claims the seam is
/// invisible, and a recovered session carries a discontinuity either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerLossResume {
    /// Absolute source-timeline position to reopen at — the fetched frontier
    /// pulled back by a whole segment of this session's shape, exactly as
    /// [`takeover_resume`] pulls a successor back, and for the same reason:
    /// `fetched_through_ms` advances to the *end* of a segment the moment the
    /// client asks for it, so it is ahead of what the viewer actually saw.
    /// Landing early repeats seen media; landing late skips media nobody ever
    /// showed them.
    pub film_position_ms: i64,
    /// Absolute source-timeline position production had reached. Bounded
    /// below by `film_position_ms`, which is where the resume is clamped.
    pub film_frontier_ms: i64,
}

/// Decide whether an owner transition can still be answered by a successor.
///
/// `now_unix_ms` reads the lease, and only the lease — this is not a deadline
/// and nothing is timed from it. [`classify_durable_route`] raises
/// `OwnerTransition` for two different situations, and **a live lease is a
/// live owner**: a committed replacement holds one for the whole of its
/// publication window while it owns and renews but may not yet publish. Only
/// a lease that has actually stopped being renewed can be loss, and no
/// recipe makes a renewing owner dead.
pub fn classify_owner_loss(route: &MediaSessionRoute, now_unix_ms: i64) -> OwnerLoss {
    let envelope = serde_json::from_str::<RemoteStartRequest>(&route.recipe_json)
        .ok()
        .filter(|envelope| takeover_recipe_matches_route(envelope, route));
    let resume = owner_loss_resume(route, envelope.as_ref().map(|e| &e.request.kind));
    if route.lease_expires_at_ms > now_unix_ms {
        return OwnerLoss::Transitioning(resume);
    }
    let eligible = envelope.is_some_and(|envelope| {
        // The same three row-readable refusals `attempt_takeover` applies.
        // The source-revision check is left out on purpose: it needs a Store
        // read, and every fact this function is allowed to be wrong about
        // must fall toward "a successor may still arrive".
        envelope.typeless_playlist
            && route
                .owner_epoch
                .checked_add(1)
                .and_then(|next_epoch| takeover_start_number(route.media_sequence, next_epoch))
                .is_some()
    });
    if eligible {
        OwnerLoss::Transitioning(resume)
    } else {
        OwnerLoss::Unrecoverable(resume)
    }
}

/// How far behind the fetched frontier a resume lands, for a session of this
/// shape. Shared with [`takeover_resume`] so the position offered to a client
/// and the position a successor restarts from cannot drift apart.
fn resume_overlap_ms(kind: Option<&SessionKind>) -> i64 {
    let segment_ms = match kind {
        Some(SessionKind::Transcode { .. }) => i64::from(plurx_core::transcode::SEGMENT_SECONDS),
        // A copy session, or a recipe that would not parse: the wider of the
        // two shapes, because being early is the recoverable mistake.
        Some(SessionKind::Copy { .. }) | None => {
            i64::from(plurx_core::transcode::COPY_SEGMENT_MAX_SECS)
        }
    };
    segment_ms
        .saturating_mul(1_000)
        .saturating_add(TAKEOVER_OVERLAP_MARGIN_MS)
}

fn owner_loss_resume(route: &MediaSessionRoute, kind: Option<&SessionKind>) -> OwnerLossResume {
    let frontier_offset_ms = route
        .fetched_through_ms
        .saturating_sub(resume_overlap_ms(kind))
        .clamp(0, route.produced_playable_through_ms.max(0));
    OwnerLossResume {
        film_position_ms: route.media_origin_ms.saturating_add(frontier_offset_ms),
        film_frontier_ms: route
            .media_origin_ms
            .saturating_add(route.produced_playable_through_ms.max(frontier_offset_ms)),
    }
}

type LeaseSeed = (String, i64, i64, bool);

fn validate_route_resolution(
    session_id: &str,
    resolution: DurableRouteResolution,
) -> Result<DurableRouteResolution, StoreError> {
    let route = match &resolution {
        DurableRouteResolution::Absent => None,
        DurableRouteResolution::ActiveLocal(route)
        | DurableRouteResolution::ActiveRemote(route)
        | DurableRouteResolution::OwnerTransition(route)
        | DurableRouteResolution::Terminal(route) => Some(route),
    };
    if route.is_some_and(|route| route.session_id.as_str() != session_id) {
        return Err(StoreError::Database(
            "media-session route identity mismatch".to_owned(),
        ));
    }
    Ok(resolution)
}

#[cfg(test)]
pub(crate) fn relay_response_with_limits(
    response: reqwest::Response,
    max_lifetime: Duration,
    no_progress_timeout: Duration,
) -> Result<Response<Body>, PeerTransportError> {
    relay_response_with_limits_observed(
        response,
        max_lifetime,
        no_progress_timeout,
        None,
        None,
        None,
        None,
        #[cfg(target_os = "linux")]
        None,
    )
}

pub fn relay_response_with_limits_counted_bounded(
    response: reqwest::Response,
    max_lifetime: Duration,
    no_progress_timeout: Duration,
    relayed_bytes: Arc<std::sync::atomic::AtomicU64>,
    max_body_bytes: u64,
    #[cfg(target_os = "linux")] protection: Arc<crate::admission::ProtectedPlaybackLane>,
) -> Result<Response<Body>, PeerTransportError> {
    relay_response_with_limits_observed(
        response,
        max_lifetime,
        no_progress_timeout,
        None,
        None,
        Some(relayed_bytes),
        Some(max_body_bytes),
        #[cfg(target_os = "linux")]
        Some(protection),
    )
}

struct RelayPumpCompletion {
    sender: Option<tokio::sync::oneshot::Sender<crate::media_io::RelayIngressObservation>>,
    observed: crate::media_io::RelayIngressObservation,
}

impl RelayPumpCompletion {
    fn record_wait(
        &mut self,
        leg: crate::media_io::RelayIngressLeg,
        wait: &RelayPumpWait,
        no_progress: bool,
    ) {
        let waited = wait.pending_since.map(|started| started.elapsed());
        crate::media_io::observe_relay_ingress_wait(leg, waited, no_progress);
        if self.sender.is_some() {
            self.observed.record_wait(leg, waited, no_progress);
        }
    }
}

impl Drop for RelayPumpCompletion {
    fn drop(&mut self) {
        if let Some(completion) = self.sender.take() {
            let _ = completion.send(self.observed);
        }
    }
}

/// Observe an actual Pending poll of the original operation. An immediately
/// ready operation provides no queue or upstream delay sample.
#[derive(Default)]
struct RelayPumpWait {
    pending_since: Option<tokio::time::Instant>,
}

impl RelayPumpWait {
    async fn poll<F: Future>(&mut self, operation: F, waiting: impl Fn() -> bool) -> F::Output {
        let mut operation = std::pin::pin!(operation);
        std::future::poll_fn(|context| {
            let result = operation.as_mut().poll(context);
            if result.is_pending() && self.pending_since.is_none() && waiting() {
                self.pending_since = Some(tokio::time::Instant::now());
            }
            result
        })
        .await
    }
}

enum RelayPumpStep<T> {
    Ready(T),
    Lifetime,
    NoProgress,
    DownstreamClosed,
}

#[derive(Clone)]
struct RelayBodyTerminal {
    failure: Arc<StdMutex<Option<(io::ErrorKind, String)>>>,
    signal: tokio_util::sync::CancellationToken,
}

impl RelayBodyTerminal {
    fn new() -> Self {
        Self {
            failure: Arc::new(StdMutex::new(None)),
            signal: tokio_util::sync::CancellationToken::new(),
        }
    }

    fn fail(&self, kind: io::ErrorKind, message: String) {
        let mut failure = self
            .failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if failure.is_none() {
            *failure = Some((kind, message));
        }
        drop(failure);
        self.signal.cancel();
    }

    fn take_error(&self) -> Option<io::Error> {
        self.failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .map(|(kind, message)| io::Error::new(kind, message))
    }
}

#[allow(clippy::too_many_arguments)] // existing optional observations, limits and original lane
fn relay_response_with_limits_observed(
    response: reqwest::Response,
    max_lifetime: Duration,
    no_progress_timeout: Duration,
    completion: Option<tokio::sync::oneshot::Sender<crate::media_io::RelayIngressObservation>>,
    upstream_pulls: Option<Arc<std::sync::atomic::AtomicUsize>>,
    relayed_bytes: Option<Arc<std::sync::atomic::AtomicU64>>,
    max_body_bytes: Option<u64>,
    #[cfg(target_os = "linux")] protection: Option<Arc<crate::admission::ProtectedPlaybackLane>>,
) -> Result<Response<Body>, PeerTransportError> {
    if max_body_bytes.is_some_and(|limit| {
        response
            .content_length()
            .is_some_and(|declared| declared > limit)
    }) {
        return Err(PeerTransportError::InvalidResponse);
    }
    let status = StatusCode::from_u16(response.status().as_u16())
        .map_err(|_| PeerTransportError::InvalidResponse)?;
    let mut builder = Response::builder().status(status);
    for name in [
        header::CONTENT_TYPE,
        header::CACHE_CONTROL,
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
        header::ETAG,
        header::LAST_MODIFIED,
        header::CONTENT_DISPOSITION,
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderName::from_static("x-plurx-producer-paced"),
        HeaderName::from_static(PLAYING_TIME_HEADER),
        HeaderName::from_static("x-plurx-subtitle-complete"),
    ] {
        if let Some(value) = response.headers().get(name.as_str()) {
            let name = HeaderName::from_bytes(name.as_str().as_bytes())
                .map_err(|_| PeerTransportError::InvalidResponse)?;
            builder = builder.header(name, value.as_bytes());
        }
    }
    let (sender, receiver) =
        tokio::sync::mpsc::channel::<Result<Bytes, io::Error>>(RELAY_BODY_CHANNEL_CAPACITY);
    let terminal = RelayBodyTerminal::new();
    // Header admission consumed the inherited request/preparation deadline.
    // This independently driven task is the sole post-header network owner:
    // it advances both timers even when downstream never polls, reads at most
    // the bounded channel capacity ahead, and observes receiver Drop through
    // `closed()`/a failed send so abandoning the public body cancels the peer.
    let body_deadline = tokio::time::Instant::now() + max_lifetime;
    let pump_terminal = terminal.clone();
    let lifetime = crate::admission::relay_lifetime::RelayLifetime::new(
        retain_relay_restart_admission(),
        #[cfg(target_os = "linux")]
        protection,
    );
    // Field order also keeps the original admission until the response
    // drops if this task is cancelled before its first poll.
    let original = (response, lifetime.clone());
    tokio::spawn(async move {
        use crate::media_io::RelayIngressLeg::{DownstreamQueue, UpstreamBody};

        let mut completion = RelayPumpCompletion {
            sender: completion,
            observed: crate::media_io::RelayIngressObservation::default(),
        };
        let (response, _lifetime) = original;
        // The local upstream reader is destroyed before this token. The peer
        // has its own independent response and native read lifetime.
        let mut upstream = Box::pin(response.bytes_stream());
        let fail = |kind, message: String| pump_terminal.fail(kind, message);
        let fail_lifetime = || {
            fail(
                io::ErrorKind::TimedOut,
                "relayed media response exceeded its post-header total lifetime".to_owned(),
            );
        };
        let mut body_bytes = 0_u64;
        loop {
            // Reserve bounded downstream capacity before asking reqwest for
            // another chunk. This keeps the complete relay allocation at the
            // channel limit: there is never an extra Bytes value suspended in
            // a blocked send future beyond the advertised queue capacity.
            let reserve_deadline =
                (tokio::time::Instant::now() + no_progress_timeout).min(body_deadline);
            let mut wait = RelayPumpWait::default();
            let reserve = tokio::select! {
                biased;
                _ = tokio::time::sleep_until(body_deadline) => RelayPumpStep::Lifetime,
                _ = tokio::time::sleep_until(reserve_deadline) => RelayPumpStep::NoProgress,
                // A cooperative yield with free space is not queue backpressure.
                permit = wait.poll(sender.reserve(), || sender.capacity() == 0) => RelayPumpStep::Ready(permit),
            };
            completion.record_wait(
                DownstreamQueue,
                &wait,
                matches!(reserve, RelayPumpStep::NoProgress),
            );
            let permit = match reserve {
                RelayPumpStep::Ready(Ok(permit)) => permit,
                RelayPumpStep::Ready(Err(_)) | RelayPumpStep::DownstreamClosed => return,
                RelayPumpStep::Lifetime => {
                    fail_lifetime();
                    return;
                }
                RelayPumpStep::NoProgress => {
                    fail(
                        io::ErrorKind::TimedOut,
                        "relayed media response exceeded its post-header downstream no-progress deadline".to_owned(),
                    );
                    return;
                }
            };
            let progress_deadline =
                (tokio::time::Instant::now() + no_progress_timeout).min(body_deadline);
            if let Some(pulls) = upstream_pulls.as_ref() {
                pulls.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            }
            let mut wait = RelayPumpWait::default();
            let next = tokio::select! {
                biased;
                _ = tokio::time::sleep_until(body_deadline) => RelayPumpStep::Lifetime,
                _ = sender.closed() => RelayPumpStep::DownstreamClosed,
                _ = tokio::time::sleep_until(progress_deadline) => RelayPumpStep::NoProgress,
                next = wait.poll(upstream.next(), || true) => RelayPumpStep::Ready(next),
            };
            completion.record_wait(
                UpstreamBody,
                &wait,
                matches!(next, RelayPumpStep::NoProgress),
            );
            let next = match next {
                RelayPumpStep::Ready(next) => next,
                RelayPumpStep::DownstreamClosed => return,
                RelayPumpStep::Lifetime => {
                    fail_lifetime();
                    return;
                }
                RelayPumpStep::NoProgress => {
                    fail(
                        io::ErrorKind::TimedOut,
                        "relayed media response exceeded its post-header no-progress deadline"
                            .to_owned(),
                    );
                    return;
                }
            };
            let bytes = match next {
                Some(Ok(bytes)) => bytes,
                Some(Err(error)) => {
                    fail(io::ErrorKind::Other, error.to_string());
                    return;
                }
                None => return,
            };
            crate::media_io::observe_media_io(0, bytes.len() as u64, None);
            body_bytes = body_bytes.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
            if max_body_bytes.is_some_and(|limit| body_bytes > limit) {
                fail(
                    io::ErrorKind::InvalidData,
                    "relayed media response exceeded its byte ceiling".to_owned(),
                );
                return;
            }
            if let Some(total) = relayed_bytes.as_ref() {
                total.fetch_add(
                    u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            permit.send(Ok(bytes));
        }
    });

    let stream = stream::unfold(
        (receiver, terminal, body_deadline, false),
        |(mut receiver, terminal, body_deadline, finished)| async move {
            if finished {
                return None;
            }
            if let Some(error) = terminal.take_error() {
                return Some((Err(error), (receiver, terminal, body_deadline, true)));
            }
            if tokio::time::Instant::now() >= body_deadline {
                return Some((
                    Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "relayed media response exceeded its post-header total lifetime",
                    )),
                    (receiver, terminal, body_deadline, true),
                ));
            }
            let item = tokio::select! {
                biased;
                _ = tokio::time::sleep_until(body_deadline) => {
                    return Some((
                        Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "relayed media response exceeded its post-header total lifetime",
                        )),
                        (receiver, terminal, body_deadline, true),
                    ));
                }
                () = terminal.signal.cancelled() => {
                    let error = terminal
                        .take_error()
                        .unwrap_or_else(|| io::Error::other("relayed media response producer failed"));
                    return Some((Err(error), (receiver, terminal, body_deadline, true)));
                }
                item = receiver.recv() => item,
            };
            let Some(item) = item else {
                if let Some(error) = terminal.take_error() {
                    return Some((Err(error), (receiver, terminal, body_deadline, true)));
                }
                return None;
            };
            if tokio::time::Instant::now() >= body_deadline || terminal.signal.is_cancelled() {
                let error = terminal.take_error().unwrap_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "relayed media response exceeded its post-header total lifetime",
                    )
                });
                return Some((Err(error), (receiver, terminal, body_deadline, true)));
            }
            if let Ok(bytes) = &item {
                crate::media_io::observe_relay_http_handoff(
                    u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                );
            }
            Some((item, (receiver, terminal, body_deadline, false)))
        },
    );
    let response = builder
        .body(Body::from_stream(stream))
        .map_err(|_| PeerTransportError::InvalidResponse)?;
    Ok(lifetime.protect(response))
}

pub use crate::playback_control::unix_ms;

fn durable_route_is_vod(route: &MediaSessionRoute) -> bool {
    serde_json::from_str::<RemoteStartRequest>(&route.recipe_json).map_or(true, |request| {
        request.request.presentation == crate::transcode::Presentation::Vod
            && request.request.rolling_hls_layout.is_none()
    })
}

fn durable_terminal_or_replaced(route: &MediaSessionRoute) -> crate::vodserve::Terminal {
    crate::vodserve::Terminal::from_durable_reason(route.terminal_reason.as_deref())
        .unwrap_or(crate::vodserve::Terminal::Replaced)
}

async fn fence_and_reap_sessions(
    state: &MediaSessionDeps,
    sessions: Vec<(String, String, i64, bool, &'static str)>,
    deadline: tokio::time::Instant,
) {
    if sessions.is_empty() {
        return;
    }
    futures_util::future::join_all(sessions.into_iter().map(
        |(incarnation_id, session_id, owner_epoch, known_vod, reason)| async move {
            tracing::warn!(
                session = %crate::transcode::session_log_id(&session_id),
                %incarnation_id,
                owner_epoch,
                reason,
                "media-session lease lifecycle fencing worker"
            );
            if known_vod || state.transcode.vod_owns_or_preparing(&session_id).await {
                // A lease-loss observation closes publication immediately,
                // but it cannot choose a typed VOD tombstone ahead of the
                // Store's first-writer terminal decision. Exact ended state
                // supplies that cause; definitive absence has no competing
                // durable winner. Active/unknown state remains cause-neutral
                // for the bounded stale-settlement owner below to resolve.
                state
                    .transcode
                    .begin_session_publication_fence(&session_id)
                    .await;
                if tokio::time::Instant::now() >= deadline {
                    return;
                }
                match tokio::time::timeout_at(
                    deadline,
                    state
                        .store
                        .media_session_route_by_incarnation(&incarnation_id),
                )
                .await
                {
                    Ok(Ok(Some(route)))
                        if route.session_id == session_id
                            && route.owner_epoch == owner_epoch
                            && route.state == "ended" =>
                    {
                        let terminal = durable_terminal_or_replaced(&route);
                        state
                            .transcode
                            .begin_session_terminal(
                                &session_id,
                                terminal,
                                terminal.control_reason(),
                            )
                            .await;
                        if let Some(initial) = state
                            .media_sessions
                            .complete_release_with_route(route.clone())
                            .await
                        {
                            let proof = if initial.terminal_projection_complete() {
                                initial
                            } else {
                                state
                                    .media_sessions
                                    .complete_terminal_projection(
                                        &route,
                                        MediaSessionProjectionCompletion::PredecessorAcknowledged,
                                    )
                                    .await
                                    .unwrap_or(initial)
                            };
                            state.transcode.complete_session_release_durable(&proof);
                        }
                    }
                    Ok(Ok(None)) => {
                        state
                            .transcode
                            .begin_session_terminal(
                                &session_id,
                                crate::vodserve::Terminal::Replaced,
                                reason,
                            )
                            .await;
                        state.transcode.complete_session_release(&session_id);
                    }
                    Ok(Ok(Some(_))) | Ok(Err(_)) | Err(_) => {}
                }
                return;
            }
            // Rolling takeover deliberately reuses the public id. Fence only
            // the exact lost incarnation; a delayed cleanup must not poison or
            // remove a legitimate successor epoch.
            if state
                .transcode
                .fence_session_for_owner(&incarnation_id, &session_id, owner_epoch)
                .await
            {
                let cleanup_state = state.clone();
                tokio::spawn(async move {
                    cleanup_state
                        .transcode
                        .stop_session_for_owner(&incarnation_id, &session_id, owner_epoch, reason)
                        .await;
                });
            }
        },
    ))
    .await;
}

async fn persist_terminal_projection(
    state: &MediaSessionDeps,
    route: &MediaSessionRoute,
    proof: MediaSessionProjectionCompletion,
) -> bool {
    let Some(durable_release) = state
        .media_sessions
        .complete_terminal_projection(route, proof)
        .await
        .filter(DurableReleaseProof::terminal_projection_complete)
    else {
        tracing::warn!(
            session = %crate::transcode::session_log_id(&route.session_id),
            incarnation = %route.incarnation_id,
            owner = %route.owner_node_id,
            owner_epoch = route.owner_epoch,
            "terminal-owner projection proof remains commit-unknown"
        );
        return false;
    };
    state
        .transcode
        .complete_session_release_durable(&durable_release);
    true
}

async fn cleanup_reconciled_release(
    state: &MediaSessionDeps,
    route: &MediaSessionRoute,
    projection_deadline: tokio::time::Instant,
    intent: ReleaseIntent,
) -> bool {
    if route.publication_ready_at_ms == 0 {
        return true;
    }
    if route.owner_node_id == state.node_id {
        state
            .transcode
            .begin_session_terminal(&route.session_id, intent.terminal, intent.reason)
            .await;
        return persist_terminal_projection(
            state,
            route,
            MediaSessionProjectionCompletion::PredecessorAcknowledged,
        )
        .await;
    }
    if let Err(error) = state
        .media_sessions
        .abort_remote(
            &route.owner_node_id,
            &RemoteAbortRequest {
                incarnation_id: route.incarnation_id.clone(),
                session_id: route.session_id.clone(),
                expected_owner_epoch: route.owner_epoch,
                reason: Some(intent.reason.to_owned()),
            },
        )
        .await
    {
        // The durable tombstone has already been published locally, so bytes
        // remain fenced. Lease expiry/reconciliation is the crash/partition
        // backstop for a peer that cannot receive this exact abort.
        tracing::warn!(
            error = ?error,
            session = %crate::transcode::session_log_id(&route.session_id),
            owner = %route.owner_node_id,
            "reconciled media-session release could not reach its exact owner"
        );
        if tokio::time::Instant::now() >= projection_deadline {
            tracing::warn!(
                session = %crate::transcode::session_log_id(&route.session_id),
                owner = %route.owner_node_id,
                safety_window_seconds = TERMINAL_PROJECTION_SAFETY_WINDOW.as_secs(),
                "settling durable release after the response-lifetime safety window without owner acknowledgement"
            );
            return persist_terminal_projection(
                state,
                route,
                MediaSessionProjectionCompletion::SafetyBoundaryElapsed {
                    expected_not_before_ms: route.publication_ready_at_ms,
                },
            )
            .await;
        }
        return false;
    }
    persist_terminal_projection(
        state,
        route,
        MediaSessionProjectionCompletion::PredecessorAcknowledged,
    )
    .await
}

/// Reconcile only exact locally owned generations. This is part of the
/// existing owner lease lifecycle, so crash recovery and takeover naturally
/// resume a blocked handoff without a second watchdog registry.
/// Drive optional publication work against one deadline shared by every
/// candidate. A saturated first fanout cannot start another timed batch after
/// that budget. Construction and Store dispatch both remain lazy.
async fn run_publication_reconciliation_phase<F, Fut>(
    candidates: Vec<OwnedMediaSessionLease>,
    deadline: tokio::time::Instant,
    mut reconcile: F,
) where
    F: FnMut(OwnedMediaSessionLease) -> Fut,
    Fut: Future<Output = ()>,
{
    stream::iter(candidates)
        .for_each_concurrent(LEASE_RENEWAL_FANOUT, |lease| {
            let incarnation_id = lease.incarnation_id.clone();
            let operation = (tokio::time::Instant::now() < deadline
                && !adaptive_publication_in_progress(&lease.session_id))
            .then(|| reconcile(lease));
            async move {
                if let Some(operation) = operation {
                    if tokio::time::timeout_at(deadline, operation).await.is_err() {
                        tracing::debug!(
                            incarnation = %incarnation_id,
                            "owned media-session publication-fence phase exhausted its cycle budget"
                        );
                    }
                }
            }
        })
        .await;
}

fn publication_reconciliation_candidates(
    leases: &[OwnedMediaSessionLease],
    live: &HashSet<String>,
    newly_fenced: &[(String, String, i64, bool, &'static str)],
) -> Vec<OwnedMediaSessionLease> {
    let fenced = newly_fenced
        .iter()
        .map(|(incarnation, session, epoch, _, _)| (incarnation.as_str(), session.as_str(), *epoch))
        .collect::<HashSet<_>>();
    leases
        .iter()
        .filter(|lease| live.contains(&lease.session_id))
        .filter(|lease| {
            !fenced.contains(&(
                lease.incarnation_id.as_str(),
                lease.session_id.as_str(),
                lease.owner_epoch,
            ))
        })
        .cloned()
        .collect()
}

async fn reconcile_owned_publication_fences(
    state: &MediaSessionDeps,
    candidates: Vec<OwnedMediaSessionLease>,
    deadline: tokio::time::Instant,
) {
    run_publication_reconciliation_phase(candidates, deadline, |lease| {
        let state = state.clone();
        async move {
            if tokio::time::Instant::now() >= deadline {
                return;
            }
            let route = match state
                .store
                .media_session_route_by_incarnation(&lease.incarnation_id)
                .await
            {
                Ok(Some(route))
                    if route.incarnation_id == lease.incarnation_id
                        && route.session_id == lease.session_id
                        && route.owner_node_id == state.node_id
                        && route.owner_epoch == lease.owner_epoch
                        && route.state == "active"
                        && route.lease_expires_at_ms > unix_ms() =>
                {
                    route
                }
                Ok(_) => return,
                Err(error) => {
                    tracing::debug!(
                        %error,
                        incarnation = %lease.incarnation_id,
                        "owned publication-fence route read remains unavailable"
                    );
                    return;
                }
            };
            // Recheck after the Store read. Adopt acquires its protection
            // before committing an active route and holds it through its own
            // publication. This pass may have started before that commit.
            if route.publication_ready_at_ms == 0
                || tokio::time::Instant::now() >= deadline
                || adaptive_publication_in_progress(&route.session_id)
            {
                return;
            }
            let now_ms = unix_ms();
            let outcome = if route.publication_ready_at_ms == MEDIA_SESSION_PUBLICATION_BLOCKED {
                let not_before_ms = now_ms.saturating_add(
                    i64::try_from(TERMINAL_PROJECTION_SAFETY_WINDOW.as_millis())
                        .unwrap_or(i64::MAX),
                );
                state
                    .store
                    .arm_media_session_handoff(
                        &route.incarnation_id,
                        &route.owner_node_id,
                        route.owner_epoch,
                        not_before_ms,
                        now_ms,
                    )
                    .await
            } else if route.publication_ready_at_ms <= now_ms {
                state
                    .store
                    .complete_media_session_handoff(
                        &route.incarnation_id,
                        &route.owner_node_id,
                        route.owner_epoch,
                        MediaSessionProjectionCompletion::SafetyBoundaryElapsed {
                            expected_not_before_ms: route.publication_ready_at_ms,
                        },
                        now_ms,
                    )
                    .await
            } else {
                return;
            };
            match outcome {
                Ok(Some(reconciled))
                    if reconciled.incarnation_id == lease.incarnation_id
                        && reconciled.session_id == lease.session_id
                        && reconciled.owner_node_id == state.node_id
                        && reconciled.owner_epoch == lease.owner_epoch
                        && reconciled.state == "active"
                        && reconciled.lease_expires_at_ms > unix_ms()
                        && tokio::time::Instant::now() < deadline =>
                {
                    state.media_sessions.cache_route(reconciled).await;
                }
                Ok(_) => {}
                Err(error) => tracing::debug!(
                    %error,
                    incarnation = %route.incarnation_id,
                    "owned media-session publication fence remains pending"
                ),
            }
        }
    })
    .await;
}

/// The tick's owner inventory, or `None` when it could not be read.
///
/// The inventory is a linearizable read, and on a node with no playback it
/// is one every three seconds to learn there is nothing to renew. So it is
/// skipped — an empty inventory, the tick's ordinary empty case — only when
/// all of these hold: the loop remembers no lease (`idle_process`, so no
/// loss can need detecting), this process runs no renewable or
/// settlement-protected worker, no adoption has left a lease seed, and this
/// replica holds no unexpired active row owned by this node. The process's
/// own registry and seeds, not the replica, drive renewal of what it started;
/// a row a replica has not applied yet (a takeover) is inventoried on the
/// first tick after it applies, and rows left by an earlier process of this
/// node are found the same way. Anything else takes today's read.
async fn lease_tick_inventory(
    state: &MediaSessionDeps,
    idle_process: bool,
    now_ms: i64,
    idle_watch: Option<&plurx_core::store::TableWatch>,
    deadline: tokio::time::Instant,
) -> Option<Vec<OwnedMediaSessionLease>> {
    // Hint and inventory spend the cycle's existing deadline, leaving only
    // its remainder for renewal and optional publication work.
    if tokio::time::Instant::now() >= deadline {
        return None;
    }
    if idle_process
        && lease_tick_live(state.transcode.renewable_session_ids().await).is_empty()
        && !state.media_sessions.has_lease_seeds().await
    {
        if idle_watch.is_some_and(plurx_core::store::TableWatch::unchanged) {
            return Some(Vec::new());
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        if matches!(
            tokio::time::timeout_at(
                deadline,
                state
                    .store
                    .owned_media_sessions_hint(&state.node_id, now_ms),
            )
            .await,
            Ok(Ok(false))
        ) {
            return Some(Vec::new());
        }
    }
    if tokio::time::Instant::now() >= deadline {
        return None;
    }
    match tokio::time::timeout_at(
        deadline,
        state.store.owned_media_sessions(&state.node_id, now_ms),
    )
    .await
    {
        Ok(Ok(routes)) => Some(routes),
        Ok(Err(error)) => {
            tracing::debug!(%error, "media-session lease inventory unavailable");
            None
        }
        Err(_) => {
            tracing::debug!("media-session lease inventory timed out");
            None
        }
    }
}

/// Renew only locally live workers. Lost ownership self-fences immediately;
/// a transient store outage is allowed to use the already-committed lease but
/// never past its exact expiry.
pub async fn lease_loop(state: MediaSessionDeps, cluster: crate::cluster::Cluster) {
    let mut interval = tokio::time::interval(LEASE_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut known = HashMap::<String, (String, i64, i64, bool)>::new();
    let mut idle_watch = None;
    let mut settling = HashSet::<String>::new();
    let mut settlement_backoff = HashMap::<String, StaleSettlementBackoff>::new();
    let (settled_tx, mut settled_rx) =
        tokio::sync::mpsc::channel::<StaleSettlementResult>(MAX_STALE_SETTLEMENTS_PER_TICK);
    let (release_tx, mut release_rx) =
        tokio::sync::mpsc::channel::<PendingReleaseResult>(RELEASE_RECONCILIATION_FANOUT);
    loop {
        interval.tick().await;
        let cycle_deadline = tokio::time::Instant::now() + LEASE_RENEWAL_DEADLINE;
        while let Ok(result) = release_rx.try_recv() {
            match result.outcome {
                Ok(Some(route)) => {
                    // Cache exact terminal authority before lifting the
                    // temporary release fence and before peer cleanup.
                    let terminal = crate::vodserve::Terminal::from_durable_reason(
                        route.terminal_reason.as_deref(),
                    )
                    .unwrap_or(result.intent.terminal);
                    state
                        .transcode
                        .begin_session_terminal(
                            &result.session_id,
                            terminal,
                            terminal.control_reason(),
                        )
                        .await;
                    let Some(durable_release) = state
                        .media_sessions
                        .complete_release_with_route(route.clone())
                        .await
                    else {
                        state
                            .media_sessions
                            .defer_release_reconciliation(&result.session_id, &result.settlement)
                            .await;
                        continue;
                    };
                    state
                        .transcode
                        .complete_session_release_durable(&durable_release);
                    let terminal_projection_complete = durable_release
                        .terminal_projection_complete()
                        || (route.owner_node_id == state.node_id
                            && persist_terminal_projection(
                                &state,
                                &route,
                                MediaSessionProjectionCompletion::PredecessorAcknowledged,
                            )
                            .await);
                    if terminal_projection_complete {
                        state
                            .media_sessions
                            .complete_release_settlement(
                                &result.session_id,
                                &result.settlement,
                                StatusCode::NO_CONTENT,
                            )
                            .await;
                    } else {
                        state
                            .media_sessions
                            .queue_release_owner_projection(&result.session_id, &result.settlement)
                            .await;
                    }
                    tracing::info!(
                        session = %crate::transcode::session_log_id(&result.session_id),
                        owner = %route.owner_node_id,
                        terminal_projection_complete,
                        "commit-unknown media-session End reconciled"
                    );
                }
                Ok(None) => {
                    // The elected HTTP owner projected the local authority
                    // fence before its first Store attempt. Definitive durable
                    // absence may therefore replace the temporary fence now;
                    // physical cleanup can continue without blocking lease
                    // renewal or reopening actor publication.
                    state
                        .transcode
                        .begin_session_terminal(
                            &result.session_id,
                            result.intent.terminal,
                            result.intent.reason,
                        )
                        .await;
                    let durable_release = state
                        .media_sessions
                        .complete_release_absent(&result.session_id)
                        .await;
                    state
                        .transcode
                        .complete_session_release_durable(&durable_release);
                    state
                        .media_sessions
                        .complete_release_settlement(
                            &result.session_id,
                            &result.settlement,
                            StatusCode::NO_CONTENT,
                        )
                        .await;
                    tracing::info!(
                        session = %crate::transcode::session_log_id(&result.session_id),
                        "commit-unknown media-session release reconciled as absent"
                    );
                }
                Err(error) => {
                    tracing::warn!(
                        %error,
                        session = %crate::transcode::session_log_id(&result.session_id),
                        "commit-unknown media-session release remains unavailable"
                    );
                    state
                        .media_sessions
                        .defer_release_reconciliation(&result.session_id, &result.settlement)
                        .await;
                }
            }
        }
        for (session_id, settlement, owner_projection, projection_deadline, intent) in state
            .media_sessions
            .take_release_reconciliation_candidates()
            .await
        {
            let release_state = state.clone();
            if let Some(route) = owner_projection {
                let Some(projection_deadline) = projection_deadline else {
                    if route.publication_ready_at_ms == 0 {
                        release_state
                            .media_sessions
                            .complete_release_settlement(
                                &session_id,
                                &settlement,
                                StatusCode::NO_CONTENT,
                            )
                            .await;
                    } else {
                        tracing::error!(
                            session = %crate::transcode::session_log_id(&session_id),
                            publication_ready_at_ms = route.publication_ready_at_ms,
                            "terminal owner projection was queued without a safety boundary"
                        );
                        release_state
                            .media_sessions
                            .defer_release_reconciliation(&session_id, &settlement)
                            .await;
                    }
                    continue;
                };
                let Some(cleanup_permit) = try_admit_release_cleanup() else {
                    release_state
                        .media_sessions
                        .defer_release_reconciliation(&session_id, &settlement)
                        .await;
                    continue;
                };
                tokio::spawn(async move {
                    let _cleanup_permit = cleanup_permit;
                    let projection_state = release_state.clone();
                    let projection_route = route.clone();
                    let attempt = tokio::spawn(async move {
                        cleanup_reconciled_release(
                            &projection_state,
                            &projection_route,
                            projection_deadline,
                            intent,
                        )
                        .await
                    });
                    match attempt.await {
                        Ok(true) => {
                            release_state
                                .media_sessions
                                .complete_release_settlement(
                                    &session_id,
                                    &settlement,
                                    StatusCode::NO_CONTENT,
                                )
                                .await;
                        }
                        Ok(false) => {
                            release_state
                                .media_sessions
                                .defer_release_reconciliation(&session_id, &settlement)
                                .await;
                        }
                        Err(error) => {
                            tracing::error!(
                                %error,
                                session = %crate::transcode::session_log_id(&session_id),
                                "media-session owner terminal projection panicked"
                            );
                            release_state
                                .media_sessions
                                .defer_release_reconciliation(&session_id, &settlement)
                                .await;
                        }
                    }
                });
                continue;
            }
            let release_tx = release_tx.clone();
            tokio::spawn(async move {
                let attempt_state = release_state.clone();
                let attempt_session = session_id.clone();
                let attempt = tokio::spawn(async move {
                    // Panic/cancellation recovery may be the first owner that
                    // reaches this point. Re-establish the process-local
                    // publication fence idempotently before retrying durable
                    // End.
                    attempt_state
                        .transcode
                        .begin_session_release_fence(&attempt_session, intent.terminal)
                        .await;
                    // This one-shot owner has no request deadline. Awaiting
                    // the mutation to a definitive result is required because
                    // both Stores can commit after caller cancellation.
                    attempt_state
                        .store
                        .end_media_session(
                            &attempt_session,
                            intent.terminal.durable_reason(),
                            unix_ms(),
                        )
                        .await
                });
                let outcome = match attempt.await {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        tracing::error!(
                            %error,
                            session = %crate::transcode::session_log_id(&session_id),
                            "media-session release reconciliation attempt panicked"
                        );
                        release_state
                            .media_sessions
                            .defer_release_reconciliation(&session_id, &settlement)
                            .await;
                        return;
                    }
                };
                if release_tx
                    .send(PendingReleaseResult {
                        session_id: session_id.clone(),
                        settlement: Arc::clone(&settlement),
                        intent,
                        outcome,
                    })
                    .await
                    .is_err()
                {
                    release_state
                        .media_sessions
                        .defer_release_reconciliation(&session_id, &settlement)
                        .await;
                }
            });
        }
        while let Ok(result) = settled_rx.try_recv() {
            settling.remove(&result.session_id);
            if let Some(retry) = result.retry {
                settlement_backoff.insert(result.session_id, retry);
            } else {
                settlement_backoff.remove(&result.session_id);
            }
        }
        let now_ms = unix_ms();
        let vod_capabilities = Arc::new(
            state
                .transcode
                .vod_live_or_preparing_session_ids()
                .await
                .into_iter()
                .collect::<HashSet<_>>(),
        );
        // Subscribe before inventory: a row committed during its read must
        // invalidate the empty answer on the next safety tick.
        let next_idle_watch = cluster.watch(&["media_sessions"]);
        let routes = lease_tick_inventory(
            &state,
            known.is_empty() && vod_capabilities.is_empty(),
            now_ms,
            idle_watch.as_ref(),
            cycle_deadline,
        )
        .await;
        idle_watch = routes
            .as_ref()
            .filter(|rows| rows.is_empty())
            .map(|_| next_idle_watch);
        // Sample process-local liveness *after* the owner inventory. A
        // takeover that commits while the Store read is in flight is then
        // observed either through its settlement guard or through the adopted
        // worker/lease seed. Freezing this set before the read let the same
        // tick misclassify a just-claimed successor as stale and End it.
        let mut live = lease_tick_live_after_handoff(
            &state.transcode,
            state.transcode.renewable_session_ids().await,
        )
        .await;
        let fresh_seeds = state.media_sessions.take_lease_seeds().await;
        let fresh_seed_incarnations = fresh_seeds.keys().cloned().collect::<HashSet<_>>();
        // Publication inserts the seed before dropping its settlement guard.
        // Unioning both closes the boundary where the worker snapshot ran
        // before adoption but the guard snapshot ran after its drop.
        live.extend(
            fresh_seeds
                .values()
                .map(|(session_id, _, _, _)| session_id.clone()),
        );
        known.extend(fresh_seeds);
        known.retain(|_, (session_id, _, _, _)| live.contains(session_id));
        let Some(routes) = routes else {
            let failure_now_ms = unix_ms();
            let expired = known
                .iter()
                .filter(|(_, (session_id, _, expires_at_ms, _))| {
                    live.contains(session_id) && *expires_at_ms <= failure_now_ms
                })
                .map(|(incarnation_id, (session_id, owner_epoch, _, vod))| {
                    (
                        incarnation_id.clone(),
                        session_id.clone(),
                        *owner_epoch,
                        *vod,
                    )
                })
                .collect::<Vec<_>>();
            let cleanup = expired
                .iter()
                .map(|(incarnation_id, session_id, owner_epoch, vod)| {
                    (
                        incarnation_id.clone(),
                        session_id.clone(),
                        *owner_epoch,
                        *vod,
                        "cluster lease expired",
                    )
                })
                .collect::<Vec<_>>();
            for (incarnation_id, _, _, _) in expired {
                known.remove(&incarnation_id);
            }
            fence_and_reap_sessions(&state, cleanup, cycle_deadline).await;
            continue;
        };
        exclude_terminally_failed_generations(&state.transcode, &routes, &mut live).await;
        let routed_session_ids = routes
            .iter()
            .map(|route| route.session_id.as_str())
            .collect::<HashSet<_>>();
        settlement_backoff.retain(|session_id, _| {
            routed_session_ids.contains(session_id.as_str()) && !live.contains(session_id)
        });
        let current = routes
            .iter()
            .map(|route| route.incarnation_id.as_str())
            .collect::<HashSet<_>>();
        let lost = known
            .iter()
            .filter(|(incarnation_id, (session_id, _, _, _))| {
                known_generation_missing_from_inventory(
                    incarnation_id,
                    session_id,
                    &current,
                    &live,
                    &fresh_seed_incarnations,
                )
            })
            .map(|(incarnation_id, (session_id, owner_epoch, _, vod))| {
                (
                    incarnation_id.clone(),
                    session_id.clone(),
                    *owner_epoch,
                    *vod,
                )
            })
            .collect::<Vec<_>>();
        for route in &routes {
            let known_vod = vod_capabilities.contains(&route.session_id)
                || known
                    .get(&route.incarnation_id)
                    .is_some_and(|(_, _, _, vod)| *vod);
            known.insert(
                route.incarnation_id.clone(),
                (
                    route.session_id.clone(),
                    route.owner_epoch,
                    route.lease_expires_at_ms,
                    known_vod,
                ),
            );
        }
        // A drain ends on the tick the owner already runs. No timer, no
        // spawned task: the deadline is on the row, so a restart of this
        // process picks the drain up where it left it, and a node that never
        // comes back leaves it to the maintenance sweep instead.
        let drain_now_ms = unix_ms();
        let drained = lease_tick_drained(&routes, &live, drain_now_ms)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        let active = lease_tick_active(&routes, &live, drain_now_ms);
        let active_session_ids = active
            .iter()
            .map(|route| route.session_id.clone())
            .collect::<Vec<_>>();
        let frontiers = Arc::new(state.transcode.session_frontiers(&active_session_ids).await);
        let renewal_deadline = cycle_deadline;
        let renewal_batches = renewal_chunks(&active)
            .map(|chunk| {
                chunk
                    .iter()
                    .map(|route| (*route).clone())
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let renewal_outcomes = stream::iter(renewal_batches.into_iter().map(|chunk| {
            let store = Arc::clone(&state.store);
            let owner_node_id = state.node_id.clone();
            let frontiers = Arc::clone(&frontiers);
            let vod_capabilities = Arc::clone(&vod_capabilities);
            async move {
                // Inventory and fan-out time consume the existing lease. A
                // renewal must compare against wall time at the store call,
                // never the earlier tick snapshot, or a delayed batch could
                // revive a lease that expired while it waited.
                let renewal_now_ms = unix_ms();
                let renewals = chunk
                    .iter()
                    // The Store attempt is capped at three seconds and also
                    // consumes only this cycle's remaining caller budget.
                    // Retain the complete four-second old-lease runway, so a
                    // commit-unknown reply cannot revive an expired worker.
                    // Omitted routes fail closed in the outcome pass.
                    .filter(|route| {
                        renewal_has_full_runway(
                            route.lease_expires_at_ms,
                            renewal_now_ms,
                            renewal_deadline,
                        )
                    })
                    .filter_map(|route| {
                        frontiers
                            .get(&route.session_id)
                            .map(|frontier| MediaSessionRenewal {
                                incarnation_id: route.incarnation_id.clone(),
                                owner_epoch: route.owner_epoch,
                                produced_playable_through_ms: frontier.produced_playable_through_ms,
                                fetched_through_ms: frontier.fetched_through_ms,
                                media_sequence: frontier.media_sequence,
                            })
                    })
                    .collect::<Vec<_>>();
                // A chunk the spent budget never dispatches issued no Store
                // write, so nothing can commit late on its behalf. The
                // outcome pass treats it like a failed inventory rather than
                // a commit-unknown renewal.
                let dispatched = tokio::time::Instant::now() < renewal_deadline;
                let outcome = if !dispatched {
                    None
                } else {
                    tokio::time::timeout_at(
                        renewal_deadline,
                        store.renew_media_sessions(
                            &owner_node_id,
                            &renewals,
                            renewal_now_ms,
                            renewal_now_ms.saturating_add(LEASE_TTL_MS),
                        ),
                    )
                    .await
                    .ok()
                };
                (chunk, renewal_now_ms, dispatched, outcome, vod_capabilities)
            }
        }))
        .buffer_unordered(LEASE_RENEWAL_FANOUT)
        .collect::<Vec<_>>()
        .await;
        let mut cleanup = Vec::new();
        // End the lapsed drains against the tick's own shared deadline, the
        // same way renewals are issued, and for the same reason: this loop
        // runs inside a three-second tick that is guarding twelve-second
        // leases, so a store that has gone slow must not be able to spend the
        // tick one route at a time. A serial loop with a fresh four-second
        // budget per route could hold three drains for twelve seconds and
        // take every other session this node owns past its TTL with them.
        let drain_ends = stream::iter(
            drained
                .iter()
                .map(|lease| plurx_core::domain::MediaSessionEnd {
                    incarnation_id: lease.incarnation_id.clone(),
                    session_id: lease.session_id.clone(),
                    expected_owner_node_id: state.node_id.clone(),
                    expected_owner_epoch: lease.owner_epoch,
                    expected_lease_expires_at_ms: lease.lease_expires_at_ms,
                    terminal_reason: "superseded".to_owned(),
                    now_ms: unix_ms(),
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|end| {
                    let store = Arc::clone(&state.store);
                    async move {
                        if tokio::time::Instant::now() >= renewal_deadline {
                            None
                        } else {
                            tokio::time::timeout_at(
                                renewal_deadline,
                                store.end_media_session_if_owner(&end),
                            )
                            .await
                            .ok()
                        }
                    }
                }),
        )
        .buffer_unordered(LEASE_RENEWAL_FANOUT)
        .collect::<Vec<_>>()
        .await;
        for (lease, outcome) in drained.iter().zip(drain_ends) {
            // Reap the worker only when the row is actually finished. A store
            // call that failed or timed out has ended nothing, and reaping on
            // it would take the session out of `live` — which is what both
            // `lease_tick_drained` and `lease_tick_active` filter on, so this
            // node would never look at the row again and the five-minute
            // cross-node sweep would become the bound for a drain on a
            // perfectly healthy node. Leaving it alone costs one more tick.
            //
            // `Some(Ok(None))` is finished too: the CAS found no matching row,
            // which means something already ended it or ownership moved. The
            // reap below reads whatever it actually finds.
            let ended = match outcome {
                Some(Ok(_)) => true,
                Some(Err(error)) => {
                    tracing::debug!(%error, "draining media session could not be ended");
                    false
                }
                None => {
                    tracing::debug!("draining media session end timed out");
                    false
                }
            };
            if !ended {
                continue;
            }
            cleanup.push((
                lease.incarnation_id.clone(),
                lease.session_id.clone(),
                lease.owner_epoch,
                // The remembered flag, not this tick's set. A VOD session
                // whose capability has already been dropped from
                // `vod_capabilities` still needs the VOD arm of the reap, or
                // it is fenced and stopped instead of given the typed
                // terminal its client is waiting for. Every other cleanup
                // site in this loop carries the stored flag; this one is not
                // special.
                known
                    .get(&lease.incarnation_id)
                    .is_some_and(|(_, _, _, vod)| *vod)
                    || vod_capabilities.contains(&lease.session_id),
                "drain window elapsed",
            ));
            known.remove(&lease.incarnation_id);
        }
        for (chunk, renewal_now_ms, dispatched, outcome, vod_capabilities) in renewal_outcomes {
            if !dispatched {
                // No Store write was issued, so nothing can commit late. Keep
                // exactly the routes this chunk would have sent: they still
                // have the full renewal runway and a frontier, and `known`
                // already holds their durable expiry from this tick's
                // inventory. A later tick (which fires at once when late)
                // renews them. Fail the rest closed as the dispatched path
                // does for routes it leaves out.
                let undispatched_now_ms = unix_ms();
                for route in &chunk {
                    if undispatched_renewal_keeps_lease(
                        route.lease_expires_at_ms,
                        undispatched_now_ms,
                    ) && frontiers.contains_key(&route.session_id)
                    {
                        continue;
                    }
                    cleanup.push((
                        route.incarnation_id.clone(),
                        route.session_id.clone(),
                        route.owner_epoch,
                        vod_capabilities.contains(&route.session_id),
                        "cluster lease lost",
                    ));
                    known.remove(&route.incarnation_id);
                }
                continue;
            }
            match outcome {
                Some(Ok(renewed)) => {
                    let renewed = renewed.into_iter().collect::<HashSet<_>>();
                    for route in &chunk {
                        if renewed.contains(&route.incarnation_id)
                            && renewal_receipt_is_live(renewal_now_ms, unix_ms())
                        {
                            known.insert(
                                route.incarnation_id.clone(),
                                (
                                    route.session_id.clone(),
                                    route.owner_epoch,
                                    renewal_now_ms.saturating_add(LEASE_TTL_MS),
                                    vod_capabilities.contains(&route.session_id),
                                ),
                            );
                        } else {
                            cleanup.push((
                                route.incarnation_id.clone(),
                                route.session_id.clone(),
                                route.owner_epoch,
                                vod_capabilities.contains(&route.session_id),
                                "cluster lease lost",
                            ));
                            known.remove(&route.incarnation_id);
                        }
                    }
                }
                Some(Err(error)) => {
                    tracing::debug!(%error, "media-session lease renewal chunk unavailable");
                    for route in &chunk {
                        // Store timeouts and transport errors are commit-
                        // unknown: SQLite blocking work and a submitted Raft
                        // proposal may still complete after their future is
                        // dropped. Fence the worker regardless of its prior
                        // expiry so a late durable renewal cannot resurrect
                        // serving authority.
                        cleanup.push((
                            route.incarnation_id.clone(),
                            route.session_id.clone(),
                            route.owner_epoch,
                            vod_capabilities.contains(&route.session_id),
                            "cluster lease renewal ambiguous",
                        ));
                        known.remove(&route.incarnation_id);
                    }
                }
                None => {
                    tracing::debug!("media-session lease renewal fan-out exceeded its deadline");
                    for route in &chunk {
                        cleanup.push((
                            route.incarnation_id.clone(),
                            route.session_id.clone(),
                            route.owner_epoch,
                            vod_capabilities.contains(&route.session_id),
                            "cluster lease renewal ambiguous",
                        ));
                        known.remove(&route.incarnation_id);
                    }
                }
            }
        }
        for (incarnation_id, session_id, owner_epoch, vod) in lost {
            cleanup.push((
                incarnation_id.clone(),
                session_id,
                owner_epoch,
                vod,
                "cluster lease lost",
            ));
            known.remove(&incarnation_id);
        }
        cleanup.sort_unstable_by(|left, right| left.1.cmp(&right.1));
        cleanup.dedup_by(|left, right| left.1 == right.1);
        let publication_candidates =
            publication_reconciliation_candidates(&routes, &live, &cleanup);
        fence_and_reap_sessions(&state, cleanup, cycle_deadline).await;
        // Store inventory and renewal independently exclude unconfirmed work.
        // Only optional publication work moves: it cannot spend a fresh phase
        // after renewal, and an ambiguous/lost owner has already been fenced.
        reconcile_owned_publication_fences(&state, publication_candidates, cycle_deadline).await;
        let settlement_now = tokio::time::Instant::now();
        let settlement_now_ms = unix_ms();
        let unsettled = take_stale_settlement_candidates(
            &routes,
            &live,
            &mut settling,
            &mut settlement_backoff,
            settlement_now,
            settlement_now_ms,
        );
        for (route, previous_failures) in unsettled {
            let cleanup_state = state.clone();
            let session_id = route.session_id.clone();
            let known_incarnation_id = route.incarnation_id.clone();
            let settled_tx = settled_tx.clone();
            tokio::spawn(async move {
                // Re-read the full row before acting. The lean owner
                // inventory deliberately omits the presentation recipe, and
                // a takeover may have advanced the owner epoch since that
                // inventory snapshot. Every local fence and Store mutation
                // below is bound to the exact old generation.
                let current = match tokio::time::timeout(
                    STALE_SETTLEMENT_DEADLINE,
                    cleanup_state
                        .store
                        .media_session_route_by_incarnation(&route.incarnation_id),
                )
                .await
                {
                    Ok(Ok(current)) => current,
                    Ok(Err(error)) => {
                        tracing::debug!(%error, "stale media-session generation read unavailable");
                        let failures = previous_failures.saturating_add(1);
                        let _ = settled_tx
                            .send(StaleSettlementResult {
                                session_id,
                                retry: Some(StaleSettlementBackoff {
                                    failures,
                                    next_attempt: tokio::time::Instant::now()
                                        + stale_settlement_retry_delay(failures),
                                }),
                            })
                            .await;
                        return;
                    }
                    Err(_) => {
                        tracing::debug!("stale media-session generation read timed out");
                        let failures = previous_failures.saturating_add(1);
                        let _ = settled_tx
                            .send(StaleSettlementResult {
                                session_id,
                                retry: Some(StaleSettlementBackoff {
                                    failures,
                                    next_attempt: tokio::time::Instant::now()
                                        + stale_settlement_retry_delay(failures),
                                }),
                            })
                            .await;
                        return;
                    }
                };
                let exact = current.filter(|current| {
                    current.session_id == route.session_id
                        && current.owner_node_id == cleanup_state.node_id
                        && current.owner_epoch == route.owner_epoch
                        && current.state == "active"
                        && current.lease_expires_at_ms == route.lease_expires_at_ms
                        && current.lease_expires_at_ms
                            > unix_ms().saturating_add(STALE_SETTLEMENT_MIN_RUNWAY_MS)
                });
                let Some(exact) = exact else {
                    // Absence, terminal state, or a newer owner epoch is a
                    // definitive loss for this cleanup generation.
                    let _ = settled_tx
                        .send(StaleSettlementResult {
                            session_id,
                            retry: None,
                        })
                        .await;
                    return;
                };
                // A worker that is gone because its own producer failed for
                // good is not an owner loss. A successor would rerun the same
                // immutable recipe against the same source, so holding the
                // route for one only answers the viewer "retry" until the
                // lease or maintenance gives out (Hisense U7, 2026-12-08).
                let failed_terminally = cleanup_state
                    .transcode
                    .rolling_generation_failed_terminally(&exact.incarnation_id, exact.owner_epoch);
                if failed_terminally {
                    tracing::info!(
                        session = %crate::transcode::session_log_id(&exact.session_id),
                        incarnation_id = %exact.incarnation_id,
                        owner_epoch = exact.owner_epoch,
                        "rolling producer failed before first publication; ending its durable \
                         route instead of holding it for a takeover"
                    );
                }
                let takeover_eligible = !failed_terminally
                    && serde_json::from_str::<RemoteStartRequest>(&exact.recipe_json).is_ok_and(
                        |request| {
                            takeover_recipe_matches_route(&request, &exact)
                                && request.typeless_playlist
                        },
                    );
                if takeover_eligible
                    && cleanup_state
                        .transcode
                        .fence_session_for_owner(
                            &exact.incarnation_id,
                            &exact.session_id,
                            exact.owner_epoch,
                        )
                        .await
                {
                    let reap_state = cleanup_state.clone();
                    let reap = exact.clone();
                    tokio::spawn(async move {
                        reap_state
                            .transcode
                            .stop_session_for_owner(
                                &reap.incarnation_id,
                                &reap.session_id,
                                reap.owner_epoch,
                                "stale durable session",
                            )
                            .await;
                    });
                }
                if takeover_eligible {
                    // The absent local worker is exactly what the owner lease
                    // models. Leave this route active until fixed expiry so a
                    // survivor can claim it; terminalizing it here destroys
                    // the only durable failover recipe.
                    let _ = settled_tx
                        .send(StaleSettlementResult {
                            session_id,
                            retry: None,
                        })
                        .await;
                    return;
                }
                cleanup_state
                    .transcode
                    .begin_session_publication_fence(&session_id)
                    .await;
                let mut failures = previous_failures;
                let terminal_route = loop {
                    // This detached task is one of the fixed stale-settlement
                    // slots; it, rather than a request timeout, owns the
                    // commit-unknown mutation to a definitive result. In
                    // particular a VOD release gate cannot be abandoned when
                    // the End committed but its reply was lost and the row
                    // consequently disappears from the next active inventory.
                    match cleanup_state
                        .store
                        .end_media_session_if_owner(&MediaSessionEnd {
                            incarnation_id: exact.incarnation_id.clone(),
                            session_id: exact.session_id.clone(),
                            expected_owner_node_id: exact.owner_node_id.clone(),
                            expected_owner_epoch: exact.owner_epoch,
                            expected_lease_expires_at_ms: exact.lease_expires_at_ms,
                            terminal_reason: "replaced".to_owned(),
                            now_ms: unix_ms(),
                        })
                        .await
                    {
                        Ok(route) => break route,
                        Err(error) => {
                            failures = failures.saturating_add(1);
                            let delay = stale_settlement_retry_delay(failures);
                            tracing::debug!(
                                %error,
                                ?delay,
                                "exact stale media-session End remains commit-unknown"
                            );
                            tokio::time::sleep(delay).await;
                        }
                    }
                };
                {
                    let mut terminal_owner = terminal_route.clone();
                    let durable_release = match terminal_route {
                        Some(route) => {
                            cleanup_state
                                .media_sessions
                                .complete_release_with_route(route)
                                .await
                        }
                        None => loop {
                            match cleanup_state
                                .store
                                .media_session_route_by_incarnation(&exact.incarnation_id)
                                .await
                            {
                                Ok(Some(route)) if route.state == "ended" => {
                                    terminal_owner = Some(route.clone());
                                    break cleanup_state
                                        .media_sessions
                                        .complete_release_with_route(route)
                                        .await;
                                }
                                Ok(None) => {
                                    break Some(
                                        cleanup_state
                                            .media_sessions
                                            .complete_release_absent(&session_id)
                                            .await,
                                    );
                                }
                                Ok(Some(_)) => break None,
                                Err(error) => {
                                    failures = failures.saturating_add(1);
                                    tracing::debug!(
                                        %error,
                                        "stale VOD terminal proof remains unavailable"
                                    );
                                    tokio::time::sleep(stale_settlement_retry_delay(failures))
                                        .await;
                                }
                            }
                        },
                    };
                    let terminal = terminal_owner
                        .as_ref()
                        .map(durable_terminal_or_replaced)
                        .unwrap_or(crate::vodserve::Terminal::Replaced);
                    cleanup_state
                        .transcode
                        .begin_session_terminal(&session_id, terminal, terminal.control_reason())
                        .await;
                    let durable_release = match (durable_release, terminal_owner.as_ref()) {
                        (Some(proof), _) if proof.terminal_projection_complete() => Some(proof),
                        (Some(initial), Some(route)) => cleanup_state
                            .media_sessions
                            .complete_terminal_projection(
                                route,
                                MediaSessionProjectionCompletion::PredecessorAcknowledged,
                            )
                            .await
                            .filter(DurableReleaseProof::terminal_projection_complete)
                            .or(Some(initial)),
                        (proof, _) => proof,
                    };
                    if let Some(proof) = durable_release {
                        cleanup_state
                            .transcode
                            .complete_session_release_durable(&proof);
                    } else {
                        // An impossible active owner change is handled
                        // fail-closed: retain the released generation rather
                        // than treating an exact-CAS miss as absence.
                        cleanup_state
                            .transcode
                            .complete_session_release(&session_id);
                    }
                }
                if failed_terminally {
                    cleanup_state
                        .transcode
                        .settle_rolling_terminal_failure(&exact.incarnation_id, exact.owner_epoch);
                }
                let _ = settled_tx
                    .send(StaleSettlementResult {
                        session_id,
                        retry: None,
                    })
                    .await;
            });
            known.remove(&known_incarnation_id);
        }
    }
}

/// Retention and stale-row cleanup is intentionally independent from the
/// three-second owner heartbeat. Session leases self-fence at their exact
/// expiry, so cleanup can run coarsely without weakening correctness; the
/// replicated backend also preflights and avoids an idle Raft proposal.
///
/// `passed` changes after each pass that succeeded.
pub async fn maintenance_loop(store: Arc<dyn Store>, passed: tokio::sync::watch::Sender<()>) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(5 * 60));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        match store.maintain_media_sessions(unix_ms()).await {
            Ok(()) => {
                passed.send_replace(());
            }
            Err(error) => {
                tracing::debug!(%error, "media-session lifecycle maintenance unavailable");
            }
        }
    }
}

/// How long the takeover loop may hold an "off" when its change source
/// cannot report a save made on another node (`SettingsChangeSource::Polled`,
/// or a stopped Raft watch). With a live source a proof is held, on or off,
/// until a change signal says it may be stale; see [`TakeoverGate`].
const TAKEOVER_SETTINGS_REFRESH: Duration = Duration::from_secs(60);
/// How long the loop sleeps between looks while either switch is off, which
/// is the fleet default. Matches the watched drain's idle ceiling.
const TAKEOVER_IDLE_TICK: Duration = plurx_core::store::watched_drain::IDLE_TICK_MAX;

/// This node's takeover-switch writes: a generation that invalidates any
/// held answer taken before the write, and a wake for an idle sleep.
#[derive(Default)]
pub(crate) struct TakeoverSettingsSignal {
    generation: AtomicU64,
    wake: tokio::sync::Notify,
}

impl TakeoverSettingsSignal {
    pub(crate) fn changed(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.wake.notify_one();
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }
}

static TAKEOVER_SETTINGS: LazyLock<Arc<TakeoverSettingsSignal>> =
    LazyLock::new(|| Arc::new(TakeoverSettingsSignal::default()));

/// The settings route wrote a takeover switch on this node.
pub fn takeover_settings_changed() {
    TAKEOVER_SETTINGS.changed();
}

fn takeover_switches_on(media_pool: Option<&str>, takeover: Option<&str>) -> bool {
    media_pool == Some("1") && takeover == Some("1")
}

/// The Store reads the takeover gate makes: both switches in one statement,
/// an authority read on the replicated backend; and the same two switches as
/// this node's own replica holds them, which only says whether that
/// authority read is owed.
#[plurx_core::cluster::coordination::cluster_job_async_trait]
pub(crate) trait TakeoverSwitches: Send + Sync {
    async fn takeover_switches(&self) -> Result<bool, StoreError>;
    async fn takeover_switches_hint(&self) -> Result<bool, StoreError>;
}

#[plurx_core::cluster::coordination::cluster_job_async_trait]
impl<T: Store + ?Sized> TakeoverSwitches for T {
    async fn takeover_switches(&self) -> Result<bool, StoreError> {
        let (media_pool, takeover) = self
            .get_setting_pair(
                plurx_core::store::keys::CLUSTER_MEDIA_POOL_ENABLED,
                plurx_core::store::keys::CLUSTER_SESSION_TAKEOVER_ENABLED,
            )
            .await?;
        Ok(takeover_switches_on(
            media_pool.as_deref(),
            takeover.as_deref(),
        ))
    }

    async fn takeover_switches_hint(&self) -> Result<bool, StoreError> {
        let media_pool = self
            .local_setting_hint(plurx_core::store::keys::CLUSTER_MEDIA_POOL_ENABLED)
            .await?;
        let takeover = self
            .local_setting_hint(plurx_core::store::keys::CLUSTER_SESSION_TAKEOVER_ENABLED)
            .await?;
        Ok(takeover_switches_on(
            media_pool.as_deref(),
            takeover.as_deref(),
        ))
    }
}

/// The takeover switches, held from one consistent read until a change
/// signal says they may be stale (K-03).
///
/// The loop used to read each switch with its own consistent read every 2 s
/// on every node. K-03 M3 cached an "off" for 60 s but re-read an "on" on
/// every tick, so a node with takeover enabled still paid ~43,000 authority
/// reads a day with nothing happening. A proved answer, on or off, is now
/// held until one of:
/// - a takeover switch is written on this node (the generation): the next
///   tick reads, so a local disable stops the scan and the CAS on the next
///   tick;
/// - this replica applies a Raft entry and its own copy of the switches then
///   disagrees with the held answer: a save on any node is seen once this
///   node applies it, for one consistent read. The settings route is the
///   only writer of either switch, and every write it makes is a Raft entry;
/// - the authority refuses the inventory ([`Self::refused_by_authority`]). A
///   held "on" can outlive a disable saved elsewhere for as long as this
///   replica takes to apply it, but it cannot start work: the inventory read
///   an enabled tick makes before any offer or spawn reads both switches in
///   its own statement on the leader and answers `Disabled`. Only an attempt
///   already past that read when the disable commits can still reach its
///   CAS, within its `TAKEOVER_DEADLINE`, as before the switches were held;
/// - the change source cannot report a save made elsewhere: an "on" is then
///   re-read every tick and an "off" held for at most 60 s, as before.
///
/// Fail-closed as before: a failed read holds nothing, the tick is off, and
/// the next tick reads again.
pub(crate) struct TakeoverGate {
    signal: Arc<TakeoverSettingsSignal>,
    changes: SettingsChangeSource,
    held: Option<HeldTakeoverSwitches>,
}

struct HeldTakeoverSwitches {
    proof: Proved<bool>,
    /// The local write generation, taken before the read, so a write racing
    /// the read makes this answer stale rather than hiding the write.
    generation: u64,
    read_at: tokio::time::Instant,
}

impl TakeoverGate {
    pub(crate) fn new(changes: SettingsChangeSource) -> Self {
        Self::with_signal(Arc::clone(&TAKEOVER_SETTINGS), changes)
    }

    pub(crate) fn with_signal(
        signal: Arc<TakeoverSettingsSignal>,
        changes: SettingsChangeSource,
    ) -> Self {
        Self {
            signal,
            changes,
            held: None,
        }
    }

    pub(crate) async fn enabled<S: TakeoverSwitches + ?Sized>(&mut self, store: &S) -> bool {
        let now = tokio::time::Instant::now();
        let generation = self.signal.generation();
        if let Some(held) = self.held.as_mut() {
            if held.generation == generation {
                if !self.changes.live() {
                    if !held.proof.value
                        && now.saturating_duration_since(held.read_at) < TAKEOVER_SETTINGS_REFRESH
                    {
                        return false;
                    }
                } else if self
                    .changes
                    .confirms(&mut held.proof, || store.takeover_switches_hint())
                    .await
                {
                    return held.proof.value;
                }
            }
        }
        let mark = self.changes.mark();
        match store.takeover_switches().await {
            Ok(on) => {
                self.held = Some(HeldTakeoverSwitches {
                    proof: mark.proved(on),
                    generation,
                    read_at: now,
                });
                on
            }
            // As before, an unreadable switch is off for this tick and the
            // next tick reads again.
            Err(error) => {
                tracing::debug!(%error, "media-session takeover switches unavailable");
                self.held = None;
                false
            }
        }
    }

    /// The authority refused the inventory because a switch is off there:
    /// whatever was held is stale, so drop it and prove the switches again on
    /// the next tick, which then holds the "off" and sleeps the idle period.
    pub(crate) fn refused_by_authority(&mut self) {
        tracing::debug!(
            "media-session takeover refused: a takeover switch is off at the authority"
        );
        self.held = None;
    }

    /// Wait for the loop's next tick and say whether takeover may run on it.
    ///
    /// On: one `TAKEOVER_INTERVAL` tick, exactly as before. Off (the fleet
    /// default): the rest of an idle period is slept here, so the caller
    /// never reaches the inventory read. The sleep is cut short by a local
    /// switch write and, while an "off" is held, by this replica's applied
    /// index moving past the one the held answer covers, which may be an
    /// enable saved elsewhere; the next tick then looks at the replica's
    /// switches. Any other change the Raft watch reports (leader, term,
    /// membership) leaves the index where it was and does not end the sleep. With nothing held (a failed read) only the
    /// idle period and a local write end the sleep, so a failing read keeps
    /// its existing cadence. A wake only ends the sleep: whether the held
    /// answer is stale is the generation's and the replica's call.
    /// `MissedTickBehavior::Delay` makes the tick after a long sleep fire at
    /// once, so a flip is acted on within one tick.
    pub(crate) async fn wait_for_tick<S: TakeoverSwitches + ?Sized>(
        &mut self,
        interval: &mut tokio::time::Interval,
        store: &S,
    ) -> bool {
        interval.tick().await;
        if self.enabled(store).await {
            return true;
        }
        let held = self.held.as_ref().map(|held| &held.proof);
        let watching = held.is_some() && self.changes.live();
        tokio::select! {
            () = tokio::time::sleep(TAKEOVER_IDLE_TICK.saturating_sub(TAKEOVER_INTERVAL)) => {}
            () = self.signal.wake.notified() => {}
            () = self.changes.applied_past(held), if watching => {}
        }
        false
    }

    /// [`Self::wait_for_tick`], or `None` as soon as the process shuts down.
    pub(crate) async fn wait_for_tick_unless<S: TakeoverSwitches + ?Sized>(
        &mut self,
        shutdown: &tokio_util::sync::CancellationToken,
        interval: &mut tokio::time::Interval,
        store: &S,
    ) -> Option<bool> {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => None,
            enabled = self.wait_for_tick(interval, store) => Some(enabled),
        }
    }
}

/// One clock-admitted inventory page. `cursor` follows the WHOLE page, so a
/// route skipped for its owner's clock cannot pin the keyset scan; `None`
/// means the page was empty and the next tick starts a fresh pass.
#[derive(Debug)]
struct ExpiryScanPage {
    contestable: Vec<MediaSessionRoute>,
    cursor: Option<MediaSessionTakeoverCursor>,
}

/// Contest expired session routes only after the separate replicated rollout
/// switch is enabled. Every candidate independently proves source/pipeline
/// eligibility; the Store CAS still admits exactly one successor epoch.
///
/// A route is contestable only when its OWNER's clock is bounded too: the
/// lease expiry was written by the owner's clock, and coverage excuses an
/// unobserved learner, which may own delegated sessions. Enforced, such a
/// route is skipped (not expired, not taken over) until its owner is measured
/// within the bound or leaves the roster; advisory, it is contested as before
/// and the refusal is counted.
///
/// `Ok(None)` is the authority's refusal: the inventory reads both takeover
/// switches in its own statement and one of them is off there, whatever this
/// node's gate held (see [`TakeoverGate::refused_by_authority`]).
async fn clock_guarded_expiry_scan<Q, F>(
    clock: &ClusterClockGuard,
    query: Q,
) -> Result<Option<ExpiryScanPage>, String>
where
    Q: FnOnce(i64) -> F,
    F: Future<Output = Result<plurx_core::domain::TakeoverInventory, StoreError>>,
{
    let ticket = clock
        .acquire_for(ClockDecision::ExpiryScan)
        .map_err(|cause| format!("media-session expiry clock refused: {cause:?}"))?;
    // One original caller timestamp, not a fresh wall read after the Store
    // await. Discard the entire page on invalidation, leaving its keyset
    // cursor unchanged so a later healthy tick can reconsider it.
    let inventory = tokio::time::timeout(Duration::from_secs(3), query(ticket.now_ms()))
        .await
        .map_err(|_| "media-session expiry inventory timed out".to_owned())?
        .map_err(|error| error.to_string())?;
    let Some(routes) = inventory.into_expired() else {
        return Ok(None);
    };
    clock
        .revalidate_for(ClockDecision::ExpiryScan, &ticket)
        .map_err(|cause| format!("media-session expiry clock refused: {cause:?}"))?;
    let cursor = routes.last().map(MediaSessionTakeoverCursor::from);
    let contestable = routes
        .into_iter()
        .filter(|route| {
            clock
                .admit_owner_for(ClockDecision::ExpiryScan, &ticket, &route.owner_node_id)
                .inspect_err(|cause| {
                    tracing::debug!(
                        owner = %route.owner_node_id,
                        ?cause,
                        "media-session expiry skipped: the owner's clock is not bounded"
                    );
                })
                .is_ok()
        })
        .collect();
    Ok(Some(ExpiryScanPage {
        contestable,
        cursor,
    }))
}

/// Select the node eligible to resume the persisted recipe.
pub type TakeoverPlacement =
    dyn Fn(MediaOfferRequest) -> BoxFuture<'static, Option<String>> + Send + Sync;

pub async fn takeover_loop(
    state: MediaSessionDeps,
    cluster: crate::cluster::Cluster,
    settings_changes: SettingsChangeSource,
    select_node: Box<TakeoverPlacement>,
    shutdown: tokio_util::sync::CancellationToken,
) {
    let mut interval = tokio::time::interval(TAKEOVER_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Keep the keyset position across ticks. Permanently ineligible legacy or
    // malformed recipes remain authoritative until expiry/maintenance, but
    // cannot pin this bounded scanner to the oldest page in the meantime.
    let mut scan_cursor: Option<MediaSessionTakeoverCursor> = None;
    let mut gate = TakeoverGate::new(settings_changes);
    // A stopping node takes nothing over: a session adopted now would only be
    // ended again by the drain. An attempt already past its checks finishes.
    while let Some(enabled) = gate
        .wait_for_tick_unless(&shutdown, &mut interval, state.store.as_ref())
        .await
    {
        if !enabled {
            scan_cursor = None;
            continue;
        }
        let clock = cluster.clock();
        let page = match clock_guarded_expiry_scan(&clock, |now_ms| {
            state
                .store
                .expired_media_sessions(now_ms, scan_cursor.clone(), TAKEOVER_BATCH)
        })
        .await
        {
            Ok(Some(page)) => page,
            // The gate held an "on" that the authority no longer has: a
            // disable saved elsewhere that this replica has not applied yet.
            // Off for this tick, exactly as a gate reading "off" would be.
            Ok(None) => {
                gate.refused_by_authority();
                scan_cursor = None;
                continue;
            }
            Err(error) => {
                tracing::debug!(%error, "media-session takeover inventory unavailable");
                continue;
            }
        };
        let Some(cursor) = page.cursor else {
            // Reaching the end starts a fresh oldest-first pass on the next
            // tick. This also revisits transient refusals without sacrificing
            // bounded progress through the current inventory.
            scan_cursor = None;
            continue;
        };
        // Past the whole page, including routes skipped for their owner's
        // clock, so they cannot pin the scanner to one page.
        scan_cursor = Some(cursor);
        let routes = page.contestable;
        // A route stays expired-and-claimable until somebody's CAS lands, so
        // it reappears on every tick until then. Contesting it again while
        // this node's own attempt is still in flight buys nothing and costs an
        // offers round trip, an ffmpeg spawn and an admission slot each time.
        let in_flight = settlement_protected_ids();
        stream::iter(
            routes
                .into_iter()
                .filter(|route| !in_flight.contains(&route.session_id))
                .map(|route| {
                    let state = &state;
                    let select_node = select_node.as_ref();
                    let clock = &clock;
                    let shutdown = &shutdown;
                    async move {
                        if shutdown.is_cancelled() {
                            return;
                        }
                        if let Err(error) = attempt_takeover(state, clock, select_node, route).await
                        {
                            tracing::debug!(%error, "media-session takeover candidate refused");
                        }
                    }
                }),
        )
        .buffer_unordered(TAKEOVER_FANOUT)
        .collect::<Vec<_>>()
        .await;
    }
}

fn takeover_claim_verdict(
    original: &MediaSessionRoute,
    claim: &MediaSessionTakeover,
    current: Option<MediaSessionRoute>,
    now_ms: i64,
) -> TakeoverClaimVerdict {
    let Some(current) = current else {
        // A takeover only updates an existing incarnation. Once an exact
        // authoritative read observes absence, neither this proposal nor a
        // replay can recreate it.
        return TakeoverClaimVerdict::Lost;
    };
    let next_epoch = claim.expected_owner_epoch.saturating_add(1);
    let exact_winner = current.incarnation_id == original.incarnation_id
        && current.session_id == original.session_id
        && current.owner_node_id == claim.next_owner_node_id
        && current.owner_epoch == next_epoch
        && current.state == "active"
        && current.discontinuity_sequence >= original.discontinuity_sequence.saturating_add(1);
    if exact_winner {
        return if current.lease_expires_at_ms > now_ms {
            TakeoverClaimVerdict::Won(Box::new(current))
        } else {
            TakeoverClaimVerdict::Lost
        };
    }

    // A cancelled Store future may have submitted its mutation without
    // receiving the reply. Seeing the unchanged source generation does not
    // prove loss: that earlier proposal may still commit after this read.
    // Retain every local capability until a later exact state makes the CAS
    // impossible, or until its fixed proposed lease has no serving authority.
    let exact_source = current.incarnation_id == original.incarnation_id
        && current.session_id == original.session_id
        && current.owner_node_id == claim.expected_owner_node_id
        && current.owner_epoch == claim.expected_owner_epoch
        && current.state == "active"
        && current.lease_expires_at_ms == original.lease_expires_at_ms;
    if exact_source && now_ms < claim.lease_expires_at_ms {
        TakeoverClaimVerdict::Pending
    } else {
        TakeoverClaimVerdict::Lost
    }
}

fn takeover_reconciliation_remaining(
    expires_at_ms: i64,
    monotonic_expiry: tokio::time::Instant,
) -> Option<Duration> {
    let wall_ms = expires_at_ms.checked_sub(unix_ms())?;
    let wall_ms = u64::try_from(wall_ms).ok()?;
    let monotonic = monotonic_expiry.saturating_duration_since(tokio::time::Instant::now());
    let remaining = Duration::from_millis(wall_ms).min(monotonic);
    (!remaining.is_zero()).then_some(remaining)
}

fn takeover_reconciliation_deadline(
    expires_at_ms: i64,
    monotonic_expiry: tokio::time::Instant,
) -> Option<tokio::time::Instant> {
    takeover_reconciliation_remaining(expires_at_ms, monotonic_expiry).map(|remaining| {
        tokio::time::Instant::now() + remaining.min(TAKEOVER_RECONCILIATION_STORE_DEADLINE)
    })
}

async fn pause_takeover_reconciliation(
    expires_at_ms: i64,
    monotonic_expiry: tokio::time::Instant,
) -> bool {
    let Some(remaining) = takeover_reconciliation_remaining(expires_at_ms, monotonic_expiry) else {
        return false;
    };
    tokio::time::sleep(remaining.min(TAKEOVER_RECONCILIATION_RETRY_BACKOFF)).await;
    takeover_reconciliation_remaining(expires_at_ms, monotonic_expiry).is_some()
}

async fn retain_takeover_settlement_until_expiry(
    expires_at_ms: i64,
    monotonic_expiry: tokio::time::Instant,
) {
    if let Some(remaining) = takeover_reconciliation_remaining(expires_at_ms, monotonic_expiry) {
        tokio::time::sleep(remaining).await;
    }
}

async fn stop_pending_takeover<W, A>(
    mut pending: PendingTakeoverSettlement<W, A>,
    reason: &'static str,
    outcome: usize,
) where
    W: TakeoverWorkerLifecycle,
    A: Send + 'static,
{
    pending.metric.outcome = outcome;
    pending.worker.stop(reason).await;
}

/// Submit the immutable claim once, then hand every ambiguous outcome to the
/// exact replay/read reconciler. Keeping this boundary generic lets the
/// cancellation contract be exercised without a real Store or worker.
async fn settle_initial_takeover_claim<I, W, A>(
    io: &I,
    pending: PendingTakeoverSettlement<W, A>,
    before_submission: impl FnOnce() -> Result<(), ClockRefusal>,
) -> Result<(), String>
where
    I: TakeoverSettlementIo<A, W>,
    W: TakeoverWorkerLifecycle,
    A: Send + 'static,
{
    let Some(claim_deadline) = takeover_reconciliation_deadline(
        pending.claim.lease_expires_at_ms,
        pending.monotonic_expiry,
    ) else {
        stop_pending_takeover(
            pending,
            "media-session takeover claim expired",
            TAKEOVER_FAILED,
        )
        .await;
        return Err("media-session takeover claim expired before submission".to_owned());
    };
    // The fixed proposal is still unsubmitted here. A clock refusal is not a
    // Store ambiguity: stop the exact worker, never enter replay/read. After
    // io.claim is submitted its original reconciliation remains ungated.
    if let Err(cause) = before_submission() {
        stop_pending_takeover(
            pending,
            "media-session takeover clock refused before submission",
            TAKEOVER_SKIPPED,
        )
        .await;
        return Err(format!("media-session takeover clock refused: {cause:?}"));
    }
    match tokio::time::timeout_at(claim_deadline, io.claim(&pending.claim)).await {
        Ok(Ok(Some(claimed))) => reconcile_pending_takeover(io, pending, Some(claimed)).await,
        Ok(Ok(None)) => {
            stop_pending_takeover(pending, "media-session takeover lost", TAKEOVER_LOST).await;
            Ok(())
        }
        Ok(Err(error)) => {
            tracing::debug!(%error, "media-session takeover claim reply is ambiguous");
            reconcile_pending_takeover(io, pending, None).await
        }
        Err(_) => {
            tracing::debug!("media-session takeover claim deadline became ambiguous");
            reconcile_pending_takeover(io, pending, None).await
        }
    }
}

/// Resolve one takeover CAS independently of the inventory tick that started
/// it. The loop replays the exact fixed proposal and then reads by incarnation:
/// replay is safe before or after a lost reply, while the read distinguishes
/// our successor from a terminal, renewed, or competing generation. The
/// proposed lease owns reconciliation; after proving the exact winner, this
/// task renews from the still-provisional worker before adopting its public id.
async fn reconcile_pending_takeover<I, W, A>(
    io: &I,
    pending: PendingTakeoverSettlement<W, A>,
    initial_winner: Option<MediaSessionRoute>,
) -> Result<(), String>
where
    I: TakeoverSettlementIo<A, W>,
    W: TakeoverWorkerLifecycle,
    A: Send + 'static,
{
    let mut observed_winner = initial_winner.map(|route| (route, pending.claim_cache_generation));
    let (mut claimed, winning_cache_generation) = loop {
        if let Some((candidate, cache_generation)) = observed_winner.take() {
            match takeover_claim_verdict(
                &pending.original,
                &pending.claim,
                Some(candidate),
                unix_ms(),
            ) {
                TakeoverClaimVerdict::Won(route) => break (*route, cache_generation),
                TakeoverClaimVerdict::Lost => {
                    stop_pending_takeover(pending, "media-session takeover lost", TAKEOVER_LOST)
                        .await;
                    return Ok(());
                }
                TakeoverClaimVerdict::Pending => {}
            }
        }

        let Some(replay_deadline) = takeover_reconciliation_deadline(
            pending.claim.lease_expires_at_ms,
            pending.monotonic_expiry,
        ) else {
            stop_pending_takeover(
                pending,
                "media-session takeover claim expired",
                TAKEOVER_FAILED,
            )
            .await;
            return Err("media-session takeover claim expired before settlement".to_owned());
        };
        let replay_cache_generation = io.route_generation(&pending.original.session_id);
        match tokio::time::timeout_at(replay_deadline, io.replay(&pending.claim)).await {
            Ok(Ok(Some(route))) => {
                observed_winner = Some((route, replay_cache_generation));
                continue;
            }
            Ok(Ok(None)) => {}
            Ok(Err(error)) => {
                tracing::debug!(%error, "takeover claim replay remains commit-unknown");
            }
            Err(_) => {
                tracing::debug!("takeover claim replay timed out");
            }
        }

        let Some(read_deadline) = takeover_reconciliation_deadline(
            pending.claim.lease_expires_at_ms,
            pending.monotonic_expiry,
        ) else {
            continue;
        };
        let read_cache_generation = io.route_generation(&pending.original.session_id);
        let current =
            match tokio::time::timeout_at(read_deadline, io.read(&pending.original.incarnation_id))
                .await
            {
                Ok(Ok(current)) => current,
                Ok(Err(error)) => {
                    tracing::debug!(%error, "takeover exact reconciliation read unavailable");
                    if pause_takeover_reconciliation(
                        pending.claim.lease_expires_at_ms,
                        pending.monotonic_expiry,
                    )
                    .await
                    {
                        continue;
                    }
                    continue;
                }
                Err(_) => {
                    tracing::debug!("takeover exact reconciliation read timed out");
                    if pause_takeover_reconciliation(
                        pending.claim.lease_expires_at_ms,
                        pending.monotonic_expiry,
                    )
                    .await
                    {
                        continue;
                    }
                    continue;
                }
            };
        match takeover_claim_verdict(&pending.original, &pending.claim, current, unix_ms()) {
            TakeoverClaimVerdict::Won(route) => break (*route, read_cache_generation),
            TakeoverClaimVerdict::Lost => {
                stop_pending_takeover(pending, "media-session takeover lost", TAKEOVER_LOST).await;
                return Ok(());
            }
            TakeoverClaimVerdict::Pending => {
                if pause_takeover_reconciliation(
                    pending.claim.lease_expires_at_ms,
                    pending.monotonic_expiry,
                )
                .await
                {
                    continue;
                }
            }
        }
    };

    let PendingTakeoverSettlement {
        provisional_id,
        mut worker,
        adoption,
        mut metric,
        claim,
        monotonic_expiry,
        ..
    } = pending;
    if !takeover_reconciliation_remaining(claim.lease_expires_at_ms, monotonic_expiry)
        .is_some_and(|remaining| remaining >= TAKEOVER_PUBLICATION_MIN_RUNWAY)
    {
        metric.outcome = TAKEOVER_FAILED;
        worker
            .stop_and_retain_until(
                "media-session takeover claim expired",
                claim.lease_expires_at_ms,
                monotonic_expiry,
            )
            .await;
        return Err("media-session takeover winner had no safe publication runway".to_owned());
    }

    // A staged successor belongs to the predecessor owner that admitted it.
    // The new process starts with a fresh ControlState and cannot safely
    // rehydrate that old node's engine-local slot. Resolve the durable row
    // before publishing the adopted worker; staging itself is owner-fenced,
    // so no old detached task can recreate it after the takeover CAS.
    let Some(preparation_deadline) =
        takeover_reconciliation_deadline(claim.lease_expires_at_ms, monotonic_expiry)
    else {
        metric.outcome = TAKEOVER_FAILED;
        worker
            .stop_and_retain_until(
                "media-session takeover preparation cleanup expired",
                claim.lease_expires_at_ms,
                monotonic_expiry,
            )
            .await;
        return Err("takeover preparation cleanup expired".to_owned());
    };
    match tokio::time::timeout_at(
        preparation_deadline,
        io.abort_inherited_preparation(&claimed),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::debug!(%error, "takeover inherited preparation cleanup failed");
            metric.outcome = TAKEOVER_FAILED;
            worker
                .stop_and_retain_until(
                    "media-session takeover preparation cleanup failed",
                    claim.lease_expires_at_ms,
                    monotonic_expiry,
                )
                .await;
            return Err("takeover could not settle inherited preparation".to_owned());
        }
        Err(_) => {
            metric.outcome = TAKEOVER_FAILED;
            worker
                .stop_and_retain_until(
                    "media-session takeover preparation cleanup timed out",
                    claim.lease_expires_at_ms,
                    monotonic_expiry,
                )
                .await;
            return Err("takeover inherited preparation cleanup timed out".to_owned());
        }
    }

    // A shared-cache pin is a second Store mutation and therefore has the
    // same lost-reply shape. Prove it against the provisional worker before
    // the stable public capability is installed; a pin failure can therefore
    // never expose unretained shared bytes.
    let pinned = loop {
        if !takeover_reconciliation_remaining(claim.lease_expires_at_ms, monotonic_expiry)
            .is_some_and(|remaining| remaining >= TAKEOVER_PUBLICATION_MIN_RUNWAY)
        {
            break false;
        }
        let Some(pin_deadline) =
            takeover_reconciliation_deadline(claim.lease_expires_at_ms, monotonic_expiry)
        else {
            break false;
        };
        match tokio::time::timeout_at(pin_deadline, io.pin(&provisional_id, &claimed)).await {
            Ok(Ok(true)) => break true,
            Ok(Ok(false)) => break false,
            Ok(Err(error)) => {
                tracing::debug!(%error, "takeover shared-cache pin remains commit-unknown");
            }
            Err(_) => {
                tracing::debug!("takeover shared-cache pin timed out");
            }
        }
        if !pause_takeover_reconciliation(claim.lease_expires_at_ms, monotonic_expiry).await {
            break false;
        }
    };

    if !pinned {
        metric.outcome = TAKEOVER_FAILED;
        worker
            .stop_and_retain_until(
                "media-session takeover pin failed",
                claim.lease_expires_at_ms,
                monotonic_expiry,
            )
            .await;
        return Err("takeover winner could not publish its local worker".to_owned());
    }

    if !takeover_reconciliation_remaining(claim.lease_expires_at_ms, monotonic_expiry)
        .is_some_and(|remaining| remaining >= TAKEOVER_PUBLICATION_MIN_RUNWAY)
    {
        metric.outcome = TAKEOVER_FAILED;
        worker
            .stop_and_retain_until(
                "media-session takeover publication runway spent",
                claim.lease_expires_at_ms,
                monotonic_expiry,
            )
            .await;
        return Err("media-session takeover pin consumed its publication runway".to_owned());
    }

    // Renew the durable route from the provisional worker's frontier before
    // installing its stable public capability. The ordinary interval may be
    // midway through an inventory/publication/cleanup tick, but no request can
    // reach the successor by durable id until this exact bootstrap succeeds.
    let bootstrap_now = tokio::time::Instant::now();
    let bootstrap_monotonic_expiry = bootstrap_now
        + Duration::from_millis(u64::try_from(TAKEOVER_CLAIM_LEASE_TTL_MS).unwrap_or_default());
    let bootstrap_expires_at_ms = unix_ms().saturating_add(TAKEOVER_CLAIM_LEASE_TTL_MS);
    worker.retain_until(bootstrap_expires_at_ms, bootstrap_monotonic_expiry);
    let bootstrap_deadline = bootstrap_now + LEASE_RENEWAL_DEADLINE;
    claimed = match tokio::time::timeout_at(
        bootstrap_deadline,
        io.renew_first(&claimed, &provisional_id, bootstrap_expires_at_ms),
    )
    .await
    {
        Ok(Ok(Some(route))) => route,
        Ok(Ok(None)) => {
            metric.outcome = TAKEOVER_LOST;
            worker
                .stop("media-session takeover bootstrap renewal lost")
                .await;
            return Ok(());
        }
        Ok(Err(error)) => {
            tracing::debug!(%error, "takeover bootstrap renewal remains commit-unknown");
            metric.outcome = TAKEOVER_FAILED;
            worker
                .stop_and_retain_until(
                    "media-session takeover bootstrap renewal failed",
                    bootstrap_expires_at_ms,
                    bootstrap_monotonic_expiry,
                )
                .await;
            return Err("takeover bootstrap renewal remained commit-unknown".to_owned());
        }
        Err(_) => {
            tracing::debug!("takeover bootstrap renewal timed out");
            metric.outcome = TAKEOVER_FAILED;
            worker
                .stop_and_retain_until(
                    "media-session takeover bootstrap renewal timed out",
                    bootstrap_expires_at_ms,
                    bootstrap_monotonic_expiry,
                )
                .await;
            return Err("takeover bootstrap renewal timed out".to_owned());
        }
    };

    let Some(adoption_deadline) =
        takeover_reconciliation_deadline(bootstrap_expires_at_ms, bootstrap_monotonic_expiry)
    else {
        metric.outcome = TAKEOVER_FAILED;
        worker
            .stop_and_retain_until(
                "media-session takeover adoption expired",
                bootstrap_expires_at_ms,
                bootstrap_monotonic_expiry,
            )
            .await;
        return Err("media-session takeover bootstrap lease expired before adoption".to_owned());
    };
    worker = match tokio::time::timeout_at(
        adoption_deadline,
        io.adopt(&provisional_id, &claimed.session_id, worker, adoption),
    )
    .await
    {
        Ok(Ok(worker)) => worker,
        Ok(Err(worker)) => {
            metric.outcome = TAKEOVER_FAILED;
            worker
                .stop_and_retain_until(
                    "media-session takeover adoption failed",
                    bootstrap_expires_at_ms,
                    bootstrap_monotonic_expiry,
                )
                .await;
            return Err("takeover winner could not adopt its local worker".to_owned());
        }
        Err(_) => {
            // The timed-out future owned the worker. Dropping it invokes exact
            // teardown using whichever identity the synchronous registry move
            // had reached, and retains settlement through the bootstrap lease.
            metric.outcome = TAKEOVER_FAILED;
            return Err("media-session takeover adoption timed out".to_owned());
        }
    };
    io.seed(&claimed).await;
    worker.publish();
    metric.outcome = TAKEOVER_WON;
    let cache_deadline = tokio::time::Instant::now() + TAKEOVER_RECONCILIATION_STORE_DEADLINE;
    let _ =
        tokio::time::timeout_at(cache_deadline, io.cache(claimed, winning_cache_generation)).await;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn supervise_takeover_settlement(
    state: MediaSessionDeps,
    original: MediaSessionRoute,
    request: SessionRequest,
    user_name: String,
    start: SessionTakeoverStart,
    creation_deadline: tokio::time::Instant,
    adoption: SessionAdoptionToken,
    settlement: SessionSettlementGuard,
    slot: tokio::sync::OwnedSemaphorePermit,
    metric: TakeoverMetricGuard,
    clock: TakeoverClockAdmission,
) -> Result<(), String> {
    let provisional_id = start.provisional_session_id.clone();
    let replacement = state
        .transcode
        .acquire_cluster_takeover_replacement(&request, &original.principal, creation_deadline)
        .await?;
    // The takeover id is predetermined, so it can be fenced from the moment the
    // gate is held — including by a later open that has to reclaim the key
    // because this supervisor never finished.
    replacement.publish_fenceable(&provisional_id);
    let worker = TakeoverWorkerGuard::new(
        Arc::clone(&state.transcode),
        provisional_id.clone(),
        replacement,
        settlement,
        slot,
    );

    // Creation runs under a child join so this supervisor, not the inventory
    // future, owns timeout and panic cleanup. Aborting a deadline-spent child
    // first prevents a later registration; the predetermined id and retained
    // replacement guard then make exact teardown possible in every phase.
    let creation_manager = Arc::clone(&state.transcode);
    let creation_request = request.clone();
    let creation_user = user_name.clone();
    let creation_start = start.clone();
    let creation_recovery = crate::transcode::SessionRecoveryIdentity {
        principal: original.principal.clone(),
        incarnation_id: original.incarnation_id.clone(),
        recovery_epoch: original.recovery_epoch.clone(),
    };
    let creation = tokio::spawn(async move {
        creation_manager
            .create_cluster_takeover_session_under_guard(
                &creation_request,
                &creation_recovery,
                &creation_user,
                creation_deadline,
                creation_start,
            )
            .await
    });
    let (created, mut worker) = TakeoverCreationOwner::new(creation, worker)
        .finish(creation_deadline)
        .await?;
    if created.session_id != provisional_id {
        worker.adopted(&created.session_id);
        worker
            .stop("media-session takeover returned an unexpected local id")
            .await;
        return Err("media-session takeover creation changed its provisional id".to_owned());
    }

    // Preparation spends this original 24-second lease, rather than replacing
    // the ticket's wall time or silently extending its monotonic lifetime.
    // Existing minimum-runway checks refuse a late publication; bootstrap
    // renewal remains unchanged once the exact fixed proposal has won.
    let claim_monotonic_expiry = clock.monotonic_expiry;
    let claim_cache_generation = state.media_sessions.route_generation(&original.session_id);
    let takeover = clock.claim(&original, &state.node_id);
    worker.retain_settlement_until(takeover.lease_expires_at_ms, claim_monotonic_expiry);
    let pending = PendingTakeoverSettlement {
        original,
        claim: takeover,
        provisional_id,
        worker,
        adoption,
        monotonic_expiry: claim_monotonic_expiry,
        claim_cache_generation,
        metric,
    };
    settle_initial_takeover_claim(&state, pending, || clock.ticket.revalidate()).await
}

/// A route whose durable recipe the takeover path accepts, for the tests in
/// this module and the HTTP ones. Defined once so the two suites cannot
/// disagree about what "eligible" means.
#[cfg(any(test, feature = "test-support"))]
pub fn takeover_eligible_route(session_id: &str, incarnation_id: &str) -> MediaSessionRoute {
    let mut route = media_route(session_id);
    route.incarnation_id = incarnation_id.to_owned();
    let base = valid_start_request();
    let recipe = RemoteStartRequest {
        incarnation_id: incarnation_id.to_owned(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
            user_id: route
                .principal
                .local_user_id()
                .expect("local test principal"),
        },
        typeless_playlist: true,
        request: SessionRequest {
            dv_processing_destination: None,
            retain_output: None,
            dv_refit_digest: None,
            continuous_media: None,
            quality_catalog: None,
            candidate_context: None,
            accepted_processed_ask: None,
            hdr10plus_known_peak: false,
            vod_only: false,
            passive_vod: false,
            finite_bitrate_limit_bps: None,
            request_id: Some(incarnation_id.to_owned()),
            presentation: crate::transcode::Presentation::Live,
            ..base.request
        },
        ..base
    };
    debug_assert!(takeover_recipe_matches_route(&recipe, &route));
    route.recipe_json = serde_json::to_string(&recipe).expect("serialize eligible recipe");
    route
}

/// Drive takeover from the HTTP recovery fixtures.
#[cfg(any(test, feature = "test-support"))]
pub async fn attempt_takeover_for_test(
    state: &MediaSessionDeps,
    clock: &Arc<ClusterClockGuard>,
    select_node: &TakeoverPlacement,
    route: MediaSessionRoute,
) -> Result<(), String> {
    attempt_takeover(state, clock, select_node, route).await
}

#[cfg(any(test, feature = "test-support"))]
pub async fn abort_inherited_preparation_for_test(
    state: &MediaSessionDeps,
    route: &MediaSessionRoute,
) -> Result<(), StoreError> {
    state.abort_inherited_preparation(route).await
}

async fn attempt_takeover(
    state: &MediaSessionDeps,
    clock: &Arc<ClusterClockGuard>,
    select_node: &TakeoverPlacement,
    route: MediaSessionRoute,
) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + TAKEOVER_DEADLINE;
    let mut metric = TakeoverMetricGuard::new();
    if route.owner_node_id == state.node_id {
        metric.outcome = TAKEOVER_SKIPPED;
        return Ok(());
    }
    let clock = acquire_takeover_clock(clock, &route.owner_node_id).map_err(|cause| {
        metric.outcome = TAKEOVER_SKIPPED;
        format!("media-session takeover clock refused: {cause:?}")
    })?;
    let Some(takeover_slot) = try_admit_takeover_settlement() else {
        metric.outcome = TAKEOVER_SKIPPED;
        return Err("media-session takeover settlement capacity is full".to_owned());
    };
    // Acquired before the first Store/offer await. The next inventory tick
    // therefore suppresses this exact capability during preparation as well
    // as during commit-unknown reconciliation.
    let settlement = SessionSettlementGuard::begin(&route.session_id);
    // Retain the durable capability's exact release generation across every
    // slow offer/start/CAS step. A DELETE that wins meanwhile flips this
    // token monotonically, so the late provisional worker cannot be renamed
    // into an already-ended public id.
    let Some(adoption) = state.transcode.session_adoption_token(&route.session_id) else {
        metric.outcome = TAKEOVER_SKIPPED;
        return Err("media-session adoption admission is full".to_owned());
    };
    // Settle the successor's numbering before spending any store read on it.
    // An epoch whose floor cannot be represented has no legal playlist, so
    // there is nothing to gain by discovering that after the work.
    let next_epoch = route
        .owner_epoch
        .checked_add(1)
        .ok_or_else(|| "media-session takeover epoch space exhausted".to_owned())?;
    let start_number = takeover_start_number(route.media_sequence, next_epoch)
        .ok_or_else(|| "media-session takeover sequence space exhausted".to_owned())?;
    let mut envelope = serde_json::from_str::<RemoteStartRequest>(&route.recipe_json)
        .map_err(|error| format!("invalid persisted takeover recipe: {error}"))?;
    if !takeover_recipe_matches_route(&envelope, &route) {
        // A route whose recipe no longer describes it is stale, not broken —
        // this node declines it. Counting it as a failure pages an operator
        // for ordinary rollout skew.
        metric.outcome = TAKEOVER_SKIPPED;
        return Err("persisted takeover recipe no longer matches its route".to_owned());
    }
    metric.method = match envelope.request.kind {
        SessionKind::Copy { .. } => TAKEOVER_METHOD_COPY,
        SessionKind::Transcode { .. } => TAKEOVER_METHOD_TRANSCODE,
    };
    // The rollout OPERATIONS.md prescribes turns this gate on while sessions
    // are already playing. Those sessions were created before the gate and
    // are serving `EXT-X-PLAYLIST-TYPE:EVENT`; a replacement generation
    // cannot satisfy EVENT semantics, and changing one URL's shape mid-film
    // is the failure this whole mechanism is supposed to avoid. Refusing is
    // the graceful degradation — the viewer restarts, which they would have
    // had to do before P7 anyway.
    if !envelope.typeless_playlist {
        metric.outcome = TAKEOVER_SKIPPED;
        return Err("takeover cannot replace a session serving an EVENT playlist".to_owned());
    }
    // Takeover and a rolling incumbent's prepared successor are the only
    // producers of a `Presentation::Live` recipe — both public and worker
    // ingress refuse it — so they are the paths that could put a session on
    // the retained growing-HLS engine while the switch that governs that
    // engine was off. Each consults the switch (preparation in
    // `rolling_successor_admitted`).
    //
    // This is a decision, and it was taken the other way first. The argument
    // for adopting anyway is that the session already exists and someone is
    // watching it, so refusing ends a film rather than preventing a stream.
    // The argument that won is simpler and is a rule rather than a trade: the
    // cluster does not do what a setting says it may not do. The window is
    // narrow — a session that started while the fallback was on, kept running
    // when an operator turned it off, and then outlived its owner — and a
    // cluster-wide setting means every node agrees about it, so the refusal
    // cannot be a disagreement between nodes. The message names the switch,
    // because "takeover failed" would send an operator looking at the node
    // that died.
    // A store read that fails is not an answer of "on". It is a skip, so the
    // next sweep asks again, rather than an adoption taken on a value nobody
    // read — which is the shape of the readiness rows an earlier review
    // rejected for reporting a status from a reading the code never took.
    match state.transcode.live_hls_recovery_enabled().await {
        Ok(true) => {}
        Ok(false) => {
            metric.outcome = TAKEOVER_SKIPPED;
            return Err(
                "live HLS fallback is disabled cluster-wide, so this session cannot be adopted"
                    .to_owned(),
            );
        }
        Err(error) => {
            metric.outcome = TAKEOVER_SKIPPED;
            return Err(format!(
                "takeover could not read the live HLS fallback setting: {error}"
            ));
        }
    }
    let file = tokio::time::timeout_at(deadline, state.store.get_file(envelope.request.file_id))
        .await
        .map_err(|_| "media-session takeover timed out".to_owned())?
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "takeover source is missing".to_owned())?;
    if !takeover_source_matches(&envelope, file.size, file.mtime) {
        // The library was rescanned under the session. Refusing is the
        // correct behaviour, so it is a skip and not a failure.
        metric.outcome = TAKEOVER_SKIPPED;
        return Err("takeover source revision changed".to_owned());
    }
    if envelope.request.subtitle_burn.is_some_and(|index| {
        file.downloaded_subtitle(index).is_some()
            || !file
                .subtitle_streams
                .iter()
                .any(|track| track.index == index)
    }) {
        metric.outcome = TAKEOVER_SKIPPED;
        return Err("takeover cannot verify the original subtitle burn track".to_owned());
    }
    let (frontier_offset_ms, restart_ms) = takeover_resume(&route, &envelope.request.kind);
    envelope.request.start_seconds = restart_ms as f64 / 1_000.0;
    envelope.request.request_id = None;
    envelope.request.previous_session_id = None;
    envelope.request.reopen_reason = None;
    let target_height = match envelope.request.kind {
        SessionKind::Transcode { height } => height,
        SessionKind::Copy { .. } => file.height.unwrap_or(crate::transcode::MIN_HEIGHT),
    }
    .clamp(crate::transcode::MIN_HEIGHT, crate::transcode::MAX_HEIGHT);
    let offer_request = MediaOfferRequest::new(
        &file,
        target_height,
        restart_ms,
        envelope.request.audio_index,
        envelope.request.subtitle_burn,
        envelope.request.hdr10,
        crate::transcode::split_copy_eligible(&envelope.request, &file),
    )
    .map_err(str::to_owned)?;
    let selected_node = tokio::time::timeout_at(deadline, select_node(offer_request))
        .await
        .map_err(|_| "media-session takeover timed out".to_owned())?;
    if selected_node.as_deref() != Some(state.node_id.as_str()) {
        metric.outcome = TAKEOVER_SKIPPED;
        return Ok(());
    }
    // Persisted candidate envelopes omit process-local execution context. Rebind
    // the exact source/worker recipe before dispatch; never silently execute
    // an ordinary height plan after takeover.
    tokio::time::timeout_at(
        deadline,
        state
            .transcode
            .restore_candidate_context_with_deadline(&mut envelope, deadline, None),
    )
    .await
    .map_err(|_| "candidate takeover validation timed out".to_owned())?
    .map_err(|error| error.to_string())?;
    envelope.request.presentation = crate::transcode::Presentation::Live;
    let user = tokio::time::timeout_at(
        deadline,
        state.store.get_user(
            route
                .principal
                .local_user_id()
                .ok_or_else(|| "sharing takeover requires typed source authority".to_owned())?,
        ),
    )
    .await
    .map_err(|_| "media-session takeover timed out".to_owned())?
    .map_err(|error| error.to_string())?
    .ok_or_else(|| "takeover user is missing".to_owned())?;
    let provisional_id = uuid::Uuid::new_v4().to_string();
    let start = SessionTakeoverStart {
        provisional_session_id: provisional_id,
        incarnation_id: route.incarnation_id.clone(),
        origin_base_ms: route.media_origin_ms,
        frontier_offset_ms,
        media_sequence: start_number,
        discontinuity_sequence: route.discontinuity_sequence.saturating_add(1),
        owner_epoch: next_epoch,
        predecessor_node_id: Some(route.owner_node_id.clone()),
    };
    let settlement_state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = supervise_takeover_settlement(
            settlement_state,
            route,
            envelope.request,
            user.username,
            start,
            deadline,
            adoption,
            settlement,
            takeover_slot,
            metric,
            clock,
        )
        .await
        {
            tracing::debug!(%error, "detached media-session takeover did not publish");
        }
    });
    Ok(())
}

/// The first HLS media sequence an ownership epoch may publish.
///
/// Each epoch owns a disjoint range, so a successor can never name a URI its
/// predecessor used — including segments the predecessor produced after its
/// last successful heartbeat, which the replicated `media_sequence` cannot
/// have seen. That is why the epoch floor and not the replicated sequence is
/// what the successor starts from.
///
/// `None` once the number would leave the range ffmpeg can represent: the HLS
/// muxer carries the segment number through a C `int`, so anything past
/// `i32::MAX` is truncated into a negative filename that no allowlist
/// accepts. Refusing the takeover beats publishing a playlist whose every
/// segment 404s. The check is on the number actually handed to the muxer, not
/// on the floor alone — a replicated sequence above the floor is what gets
/// published.
fn takeover_start_number(media_sequence: i64, next_epoch: i64) -> Option<i64> {
    next_epoch
        .checked_mul(TAKEOVER_SEQUENCE_STRIDE)
        .map(|floor| floor.max(media_sequence))
        .filter(|start| *start <= i64::from(i32::MAX))
}

/// How far behind the client's fetched frontier a successor restarts, and
/// where that lands on the source timeline.
///
/// The overlap is one whole segment of this session's own shape plus a
/// margin, never a fixed two seconds: `fetched_through_ms` advances to the
/// *end* of a segment as soon as the client requests it, so an owner that
/// dies during a fifteen-second copy segment has published a frontier well
/// past what the client holds. Anything less than a full segment of overlap
/// leaves media that no generation ever produces.
fn takeover_resume(route: &MediaSessionRoute, kind: &SessionKind) -> (i64, i64) {
    let overlap_ms = resume_overlap_ms(Some(kind));
    let frontier_offset_ms = route
        .fetched_through_ms
        .saturating_sub(overlap_ms)
        .clamp(0, route.produced_playable_through_ms);
    (
        frontier_offset_ms,
        route.media_origin_ms.saturating_add(frontier_offset_ms),
    )
}

/// Whether the persisted recipe still describes the file on this node's disk.
///
/// §7.3 requires an eligible candidate to prove the source snapshot, not to
/// assume a replicated row implies a mount. A row that could not be read when
/// the session started records an impossible `0/0` snapshot, so this is also
/// what refuses a takeover whose original placement never saw the file.
fn takeover_source_matches(envelope: &RemoteStartRequest, size: i64, mtime: i64) -> bool {
    size == envelope.source_size && mtime == envelope.source_mtime
}

fn takeover_recipe_matches_route(envelope: &RemoteStartRequest, route: &MediaSessionRoute) -> bool {
    takeover_recipe_is_valid(envelope)
        && envelope.incarnation_id == route.incarnation_id
        && route.principal == envelope.principal
}

/// What one lease tick may touch.
///
/// `live` is every session id this node is answerable for: the workers it can
/// produce for, plus routes protected during takeover or replacement.
/// `active` is the subset it can actually renew.
///
/// A protected route belongs to the first and not the second. It cannot report
/// a frontier while its old worker is gone and its successor is not durable:
/// leaving it out of `live` lets stale settlement delete the activation CAS
/// predecessor, while leaving it in `active` turns the missing frontier into a
/// false lease-loss verdict. Both halves are derived from the guard registry.
fn lease_tick_live(renewable_session_ids: Vec<String>) -> HashSet<String> {
    let mut live = renewable_session_ids.into_iter().collect::<HashSet<_>>();
    live.extend(settlement_protected_ids());
    live
}

/// Sample workers again after protection. If the first worker snapshot ran
/// before attachment and the guard snapshot after its release, the published
/// worker must be visible here. Existing takeover/replacement seeds still
/// close their own handoffs; adaptive owners need no new retained seed map.
async fn lease_tick_live_after_handoff(
    manager: &TranscodeManager,
    first_renewable: Vec<String>,
) -> HashSet<String> {
    let mut live = lease_tick_live(first_renewable);
    live.extend(manager.renewable_session_ids().await);
    live
}

/// Take a route whose rolling producer failed for good out of `live`, so the
/// tick hands it to stale settlement, which ends it.
///
/// Its worker is already retired, but `live` can still name the session: a
/// request that tries to restore it holds a VOD preparation marker for the
/// length of its route read. A route sampled live is put in `active`, has no
/// frontier, and is neither renewed nor settled, so a client retrying fast
/// enough could keep it out of settlement until its lease ran out, and the
/// route would fall back to waiting for a takeover. Only the exact failed
/// generation is touched. A protected takeover or replacement keeps its
/// liveness, and so does a worker still renewable (its cleanup has not
/// retired it yet): the route is still being renewed, so the verdict's clock
/// is restarted rather than left to run out before the worker retires.
async fn exclude_terminally_failed_generations(
    manager: &TranscodeManager,
    routes: &[OwnedMediaSessionLease],
    live: &mut HashSet<String>,
) {
    let failed = manager.rolling_terminal_failures();
    if failed.is_empty() {
        return;
    }
    let protected = settlement_protected_ids();
    for route in routes {
        if failed.get(&route.incarnation_id) != Some(&route.owner_epoch)
            || protected.contains(&route.session_id)
        {
            continue;
        }
        if manager.rolling_worker_is_renewable(&route.session_id).await {
            manager.refresh_rolling_terminal_failure(&route.incarnation_id, route.owner_epoch);
        } else {
            live.remove(&route.session_id);
        }
    }
}

fn lease_tick_active<'a>(
    routes: &'a [OwnedMediaSessionLease],
    live: &HashSet<String>,
    now_ms: i64,
) -> Vec<&'a OwnedMediaSessionLease> {
    let settling = settlement_protected_ids();
    routes
        .iter()
        .filter(|route| live.contains(&route.session_id) && !settling.contains(&route.session_id))
        // A route whose drain window has closed is ended by this same tick,
        // below. Renewing it first would move the lease boundary the end has
        // to name, and it is about to stop existing anyway. Excluding it here
        // touches nothing else: a route left out of this list is simply not
        // renewed this tick — it is still in the owner inventory, so the
        // missing-from-inventory reaper does not see it either.
        .filter(|route| !drain_window_closed(route, now_ms))
        .collect()
}

/// Classify the real post-Adopt lease through the production lease tick.
/// The attempt is paused before attachment, so no worker frontier exists yet.
#[cfg(all(test, feature = "cluster-integration-tests", target_os = "linux"))]
pub(crate) fn assert_adaptive_adopt_lease_transition(
    routes: &[OwnedMediaSessionLease],
    session_id: &str,
    renewable: Vec<String>,
    now_ms: i64,
) {
    assert!(
        routes.iter().any(|route| route.session_id == session_id),
        "committed owner is inventoried"
    );
    assert!(
        !renewable.iter().any(|id| id == session_id),
        "worker is not attached at the barrier"
    );
    let live = lease_tick_live(renewable);
    assert!(
        live.contains(session_id),
        "Adopt-to-attach gap must retain durable ownership"
    );
    assert!(
        !lease_tick_active(routes, &live, now_ms)
            .iter()
            .any(|route| route.session_id == session_id),
        "no frontier means no renewal"
    );
    let stale = take_stale_settlement_candidates(
        routes,
        &live,
        &mut HashSet::new(),
        &mut HashMap::new(),
        tokio::time::Instant::now(),
        now_ms,
    );
    assert!(
        !stale
            .iter()
            .any(|(route, _)| route.session_id == session_id),
        "stale settlement must not race adaptive attachment"
    );
}

#[cfg(all(test, feature = "cluster-integration-tests", target_os = "linux"))]
pub(crate) async fn assert_adaptive_adopt_liveness_handoff(
    manager: &TranscodeManager,
    routes: &[OwnedMediaSessionLease],
    session_id: &str,
    stale_workers: Vec<String>,
    now_ms: i64,
) {
    assert!(!stale_workers.iter().any(|id| id == session_id));
    assert!(
        !settlement_protected_ids().contains(session_id),
        "original guard handed off"
    );
    let live = lease_tick_live_after_handoff(manager, stale_workers).await;
    assert!(
        live.contains(session_id),
        "actual published worker closes the guard snapshot gap"
    );
    assert!(
        lease_tick_active(routes, &live, now_ms)
            .iter()
            .any(|route| route.session_id == session_id),
        "established worker is renewable"
    );
    let stale = take_stale_settlement_candidates(
        routes,
        &live,
        &mut HashSet::new(),
        &mut HashMap::new(),
        tokio::time::Instant::now(),
        now_ms,
    );
    assert!(!stale
        .iter()
        .any(|(route, _)| route.session_id == session_id));
}

/// Whether this owned route is draining and its deadline has passed.
///
/// `None` is not draining, which is every ordinary session. The comparison is
/// against the tick's own clock rather than the deadline's origin, because the
/// node that wrote the deadline may not be this one.
fn drain_window_closed(route: &OwnedMediaSessionLease, now_ms: i64) -> bool {
    route
        .drain_deadline_ms
        .is_some_and(|deadline_ms| deadline_ms <= now_ms)
}

/// The owned routes whose drain window has closed, in inventory order.
fn lease_tick_drained<'a>(
    routes: &'a [OwnedMediaSessionLease],
    live: &HashSet<String>,
    now_ms: i64,
) -> Vec<&'a OwnedMediaSessionLease> {
    let settling = settlement_protected_ids();
    routes
        .iter()
        .filter(|route| live.contains(&route.session_id) && !settling.contains(&route.session_id))
        .filter(|route| drain_window_closed(route, now_ms))
        .collect()
}

fn known_generation_missing_from_inventory(
    incarnation_id: &str,
    session_id: &str,
    inventory_incarnations: &HashSet<&str>,
    live_session_ids: &HashSet<String>,
    fresh_seed_incarnations: &HashSet<String>,
) -> bool {
    live_session_ids.contains(session_id)
        && !inventory_incarnations.contains(incarnation_id)
        && !fresh_seed_incarnations.contains(incarnation_id)
}

fn renewal_has_full_runway(
    lease_expires_at_ms: i64,
    now_ms: i64,
    cycle_deadline: tokio::time::Instant,
) -> bool {
    tokio::time::Instant::now() < cycle_deadline
        && lease_expires_at_ms > now_ms.saturating_add(LEASE_RENEWAL_MIN_REMAINING_MS)
}

/// A renewal the cycle never dispatched wrote nothing and cannot commit late.
/// It keeps its lease for the next tick exactly when it would still have been
/// sent now: the lease clause of [`renewal_has_full_runway`], without the
/// spent cycle deadline.
fn undispatched_renewal_keeps_lease(lease_expires_at_ms: i64, now_ms: i64) -> bool {
    lease_expires_at_ms > now_ms.saturating_add(LEASE_RENEWAL_MIN_REMAINING_MS)
}

/// An acknowledgement can be polled late without moving the expiry that
/// was proposed at dispatch. A receipt past that fixed boundary fences now.
fn renewal_receipt_is_live(dispatched_at_ms: i64, received_at_ms: i64) -> bool {
    dispatched_at_ms.saturating_add(LEASE_TTL_MS) > received_at_ms
}

fn renewal_chunks<T>(items: &[T]) -> impl Iterator<Item = &[T]> {
    items.chunks(LEASE_RENEWAL_BATCH)
}

fn stale_settlement_retry_delay(failures: u32) -> Duration {
    let exponent = failures.saturating_sub(1).min(4);
    STALE_SETTLEMENT_RETRY_BACKOFF
        .saturating_mul(1_u32 << exponent)
        .min(STALE_SETTLEMENT_MAX_BACKOFF)
}

fn release_reconciliation_retry_delay(failures: u32) -> Duration {
    let exponent = failures.saturating_sub(1).min(5);
    RELEASE_RECONCILIATION_RETRY_BACKOFF
        .saturating_mul(1_u32 << exponent)
        .min(RELEASE_RECONCILIATION_MAX_BACKOFF)
}

fn stale_settlement_capacity(
    settling: usize,
    backoff: &HashMap<String, StaleSettlementBackoff>,
) -> usize {
    MAX_STALE_SETTLEMENTS_PER_TICK.saturating_sub(settling.saturating_add(backoff.len()))
}

fn take_stale_settlement_candidates(
    routes: &[OwnedMediaSessionLease],
    live: &HashSet<String>,
    settling: &mut HashSet<String>,
    backoff: &mut HashMap<String, StaleSettlementBackoff>,
    now: tokio::time::Instant,
    now_ms: i64,
) -> Vec<(OwnedMediaSessionLease, u32)> {
    let mut candidates = Vec::new();

    // A due retry already owns one of the fixed slots. Convert that exact slot
    // from retained backoff to in-flight before fresh rows are considered, so
    // route ordering cannot let unrelated work steal it.
    for route in routes {
        if live.contains(&route.session_id)
            || settling.contains(&route.session_id)
            || route.lease_expires_at_ms <= now_ms.saturating_add(STALE_SETTLEMENT_MIN_RUNWAY_MS)
        {
            continue;
        }
        let Some(retry) = backoff.get(&route.session_id).copied() else {
            continue;
        };
        if retry.next_attempt > now {
            continue;
        }
        backoff.remove(&route.session_id);
        settling.insert(route.session_id.clone());
        candidates.push((route.clone(), retry.failures));
    }

    let mut fresh_capacity = stale_settlement_capacity(settling.len(), backoff);
    for route in routes {
        if fresh_capacity == 0 {
            break;
        }
        if live.contains(&route.session_id)
            || settling.contains(&route.session_id)
            || backoff.contains_key(&route.session_id)
            || route.lease_expires_at_ms <= now_ms.saturating_add(STALE_SETTLEMENT_MIN_RUNWAY_MS)
        {
            continue;
        }
        settling.insert(route.session_id.clone());
        candidates.push((route.clone(), 0));
        fresh_capacity -= 1;
    }
    candidates
}

/// A relay owner's HTTP base from one media-worker answer: `None` is the
/// deadline passing, an error is a roster read that failed, and an owner
/// that is not a reachable worker with a base is unreachable.
fn owner_base(
    answer: Option<Result<crate::cluster::Peers, crate::cluster::ClusterError>>,
    node_id: &str,
) -> Result<String, PeerTransportError> {
    answer
        .ok_or(PeerTransportError::TimedOut)?
        .map_err(|_| PeerTransportError::Unreachable)?
        .find(node_id)
        .map(|(_, base)| base)
        .ok_or(PeerTransportError::Unreachable)
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(any(test, feature = "test-support"))]
use test_support::{media_route, valid_start_request};

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "media_sessions/cleanup_tests.rs"]
mod cleanup_tests;

/// E1c: the route cache over the applied view, through a replica double.
#[cfg(any(test, feature = "test-support"))]
#[path = "media_sessions/route_view_fixture.rs"]
pub mod route_view_tests;

/// K-03: the takeover loop's switch reads, on a virtual clock.
#[cfg(test)]
mod takeover_gate_tests;

/// A4: the lease loop's owner inventory on an idle node.
#[cfg(test)]
#[path = "media_sessions/lease_inventory_tests.rs"]
mod lease_inventory_tests;
