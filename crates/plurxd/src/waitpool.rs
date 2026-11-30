//! The wait pool behind blocking VOD segment GETs.
//!
//! Plan §2.3's second outcome is a GET that *blocks* until the segment
//! materializes, and review B4's operational half is why that blocking needs
//! a pool rather than a bare `Notify` per request: an unbounded set of parked
//! request futures is a resource the client controls, and a seek storm — or a
//! misbehaving client that opens GETs and walks away — must not be able to
//! grow it without limit. So every wait is *registered* here first, behind a
//! per-session cap and a global cap, and a wait that would exceed either is
//! refused before it parks anything ([`WaitRefused`] → the caller answers a
//! typed `segment_pending` 503 immediately, no wait, no state).
//!
//! Three properties the plan names, and this module owns:
//!
//! - **A client disconnect cancels the wait.** When axum drops the request
//!   future mid-block, the slot must come back *synchronously* — a pool that
//!   waits for a sweeper leaks a future per abandoned request until a seek
//!   storm finds it. Deregistration is a `Drop` impl on a guard the wait
//!   future holds, so cancellation at any await point releases both caps
//!   before the drop returns.
//! - **N waiters on one segment are one unit of demand.** Ten viewers parked
//!   on `(rendition, 512)` do not ask the producer for ten things; they ask
//!   for segment 512 once. [`WaitPool::demands`] preserves every distinct
//!   session/index so scheduling can use the session's accepted playback
//!   intent, rather than mistake the lowest old request for the playhead.
//! - **Every wait ends through exactly one named path** (review B4 deleted
//!   the escape hatch): the segment lands ([`WaitOutcome::Ready`]), the
//!   deadline expires ([`WaitOutcome::Deadline`] → typed retryable 503), the
//!   producer dies ([`WaitOutcome::ProducerFailed`] → typed 502), or the
//!   rendition goes terminal ([`WaitOutcome::Gone`] → 410). Deadline expiry
//!   is an `Ok` outcome, not an error — it is the *common* end of a long
//!   block, and the client's retry ladder is designed around it (§12.7).
//!
//! Wakeups are delivered over per-waiter oneshot channels created under the
//! same lock that registers the waiter, so a `satisfy()` that races
//! registration finds the sender already in the map and the wakeup is
//! buffered — there is no window between "registered" and "sleeping" in
//! which a wakeup can be lost.

// M3 builds the pool before the segment GET handler attaches to it, so
// nothing outside the tests calls it yet.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

const POISONED: &str = "waitpool state mutex poisoned";

/// One blocked segment: which rendition, which plan index.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WaitKey {
    pub rendition: String,
    pub index: u32,
}

/// How a wait ended. Every variant is a named path to a typed response
/// (plan §2.3); none of them is an error from the pool's point of view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitOutcome {
    /// The segment materialized while waiting → the caller serves the bytes.
    Ready,
    /// The per-request budget expired → typed `segment_pending` 503.
    Deadline,
    /// The reader moved off this incarnation and must resolve its session again.
    #[cfg(target_os = "linux")]
    Deferred,
    /// The rendition's producer died mid-wait → typed `producer_failed` 502.
    /// Carries the cause so the refusal body can say what actually happened.
    ProducerFailed(String),
    /// The entry's materialize deadline expired while its rendition was
    /// still waiting for an encoder permit: no producer ever ran for it, so
    /// nothing failed → typed `transcode_capacity_pending` 503. Carries the
    /// pool's refusal.
    CapacityUnavailable(String),
    /// The deadline expired after the producer delivered the entry's
    /// fragment but before publication made it servable → typed
    /// `segment_publication_failed` 502.
    PublicationFailed(String),
    /// Shared charged finite failure, retained through each HTTP body.
    FiniteMaterialization(Arc<FiniteWaitFailure>),
    /// The rendition went terminal mid-wait → 410.
    Gone,
}

/// The same finite diagnostic is shared by every woken request and its HTTP
/// body. Its original client slot remains live through the last body alias;
/// no String or serialized payload is cloned once per waiter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FiniteFailureKind {
    Capacity,
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Finite native producer/publication failures currently originate only on Linux; retain the shared waiter diagnostic classification and payload owner."
        )
    )]
    Producer,
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Finite native producer/publication failures currently originate only on Linux; retain the shared waiter diagnostic classification and payload owner."
        )
    )]
    Publication,
}

pub struct FiniteWaitFailure {
    kind: FiniteFailureKind,
    message: String,
    body: Vec<u8>,
    // Destroy both payload allocations before releasing their original slot.
    #[cfg(unix)]
    _slot: Arc<plurx_core::adaptive_resources::runtime::finite_vod::FiniteClientSlot>,
}

impl std::fmt::Debug for FiniteWaitFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FiniteWaitFailure")
            .field("kind", &self.kind)
            .field("message", &self.message)
            .finish_non_exhaustive()
    }
}
impl PartialEq for FiniteWaitFailure {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.message == other.message && self.body == other.body
    }
}
impl Eq for FiniteWaitFailure {}

impl FiniteWaitFailure {
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "The original client-slot-backed finite failure constructor is used by Linux native workers; preserve payload lifetime and portable HTTP diagnostic accessors."
        )
    )]
    pub(crate) const MESSAGE_BYTES: usize = 512;
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "The original client-slot-backed finite failure constructor is used by Linux native workers; preserve payload lifetime and portable HTTP diagnostic accessors."
        )
    )]
    const WIRE_MESSAGE_BYTES: usize = Self::MESSAGE_BYTES + 64;
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "The original client-slot-backed finite failure constructor is used by Linux native workers; preserve payload lifetime and portable HTTP diagnostic accessors."
        )
    )]
    const BODY_BYTES: usize = 4096;

    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "The original client-slot-backed finite failure constructor is used by Linux native workers; preserve payload lifetime and portable HTTP diagnostic accessors."
        )
    )]
    pub(crate) fn required_payload_bytes() -> Option<usize> {
        std::mem::size_of::<Self>()
            .checked_add(2 * std::mem::size_of::<usize>())?
            .checked_add(Self::MESSAGE_BYTES)?
            .checked_add(Self::WIRE_MESSAGE_BYTES)?
            .checked_add(Self::BODY_BYTES)
    }

    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "The original client-slot-backed finite failure constructor is used by Linux native workers; preserve payload lifetime and portable HTTP diagnostic accessors."
        )
    )]
    #[cfg(unix)]
    pub(crate) fn new(
        kind: FiniteFailureKind,
        message: String,
        retry_after: Duration,
        slot: Arc<plurx_core::adaptive_resources::runtime::finite_vod::FiniteClientSlot>,
    ) -> std::io::Result<Arc<Self>> {
        use std::fmt::Write as _;
        if message.capacity() > Self::MESSAGE_BYTES {
            return Err(std::io::Error::other(
                "finite failure message exceeds its partition",
            ));
        }
        // Reserve the complete escaped JSON capacity before writing. A fixed
        // writer refuses growth, including for six-byte JSON escapes.
        let mut wire_message = String::new();
        wire_message
            .try_reserve_exact(Self::WIRE_MESSAGE_BYTES)
            .map_err(std::io::Error::other)?;
        if wire_message.capacity() > Self::WIRE_MESSAGE_BYTES {
            return Err(std::io::Error::other(
                "finite wire message capacity exceeds its partition",
            ));
        }
        wire_message.push_str(&message);
        if kind == FiniteFailureKind::Capacity {
            write!(
                &mut wire_message,
                "; retry in {}s",
                retry_after.as_secs().max(1)
            )
            .map_err(std::io::Error::other)?;
        }
        let mut body = Vec::new();
        body.try_reserve_exact(Self::BODY_BYTES)
            .map_err(std::io::Error::other)?;
        if body.capacity() > Self::BODY_BYTES {
            return Err(std::io::Error::other(
                "finite error body capacity exceeds its partition",
            ));
        }
        struct FixedWriter<'a>(&'a mut Vec<u8>);
        impl std::io::Write for FixedWriter<'_> {
            fn write(&mut self, input: &[u8]) -> std::io::Result<usize> {
                if self
                    .0
                    .len()
                    .checked_add(input.len())
                    .is_none_or(|len| len > self.0.capacity())
                {
                    return Err(std::io::Error::other(
                        "finite error JSON exceeds its partition",
                    ));
                }
                self.0.extend_from_slice(input);
                Ok(input.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        #[derive(serde::Serialize)]
        struct Wire<'a> {
            code: &'static str,
            message: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            cause: Option<&'static str>,
        }
        let (code, cause) = match kind {
            FiniteFailureKind::Capacity => ("segment_pending", Some("transcode_capacity_pending")),
            FiniteFailureKind::Producer => ("producer_failed", None),
            FiniteFailureKind::Publication => ("segment_publication_failed", None),
        };
        serde_json::to_writer(
            FixedWriter(&mut body),
            &Wire {
                code,
                message: &wire_message,
                cause,
            },
        )
        .map_err(std::io::Error::other)?;
        slot.validate_actual(
            Self::required_payload_bytes()
                .ok_or_else(|| std::io::Error::other("finite failure size overflow"))?,
        )?;
        drop(wire_message);
        Ok(Arc::new(Self {
            kind,
            message,
            body,
            _slot: slot,
        }))
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }
    pub(crate) fn code(&self) -> &'static str {
        match self.kind {
            FiniteFailureKind::Capacity => "segment_pending",
            FiniteFailureKind::Producer => "producer_failed",
            FiniteFailureKind::Publication => "segment_publication_failed",
        }
    }
    pub(crate) fn diagnostic_code(&self) -> &'static str {
        if self.kind == FiniteFailureKind::Capacity {
            "transcode_capacity_pending"
        } else {
            self.code()
        }
    }
    pub(crate) fn status(&self) -> axum::http::StatusCode {
        match self.kind {
            FiniteFailureKind::Capacity => axum::http::StatusCode::SERVICE_UNAVAILABLE,
            _ => axum::http::StatusCode::BAD_GATEWAY,
        }
    }
    pub(crate) fn body(self: &Arc<Self>) -> bytes::Bytes {
        struct BodyOwner(Arc<FiniteWaitFailure>);
        impl AsRef<[u8]> for BodyOwner {
            fn as_ref(&self) -> &[u8] {
                &self.0.body
            }
        }
        bytes::Bytes::from_owner(BodyOwner(Arc::clone(self)))
    }
}

/// Why a wait was refused at the door. A refused wait touched no state:
/// nothing was registered, nothing needs releasing, the caller answers a
/// typed 503 immediately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitRefused {
    /// The session already has its cap of blocked GETs in flight.
    SessionBusy,
    /// The pool as a whole is at its cap.
    PoolFull,
}

/// The refusal classes, in [`WaitRefused::index`] order.
///
/// Two fixed strings for two enum variants: the label set cannot grow with
/// traffic, which is the property that lets these be counted per reason at
/// all. Session ids and rendition keys are the labels an attribution counter
/// invites and the ones it must never carry.
const REFUSAL_REASONS: [&str; 2] = ["session_busy", "pool_full"];

impl WaitRefused {
    fn index(self) -> usize {
        match self {
            Self::SessionBusy => 0,
            Self::PoolFull => 1,
        }
    }
}

/// Blocked-GET admission counters, readable without the pool's lock.
///
/// Separated from `State` rather than derived from it, because that lock is
/// taken on every blocked segment GET and on every driver pass that reads
/// demand, and this node's metrics surface is deliberately free of anything a
/// live request can hold — the same rule that keeps the session map out of the
/// transcode snapshot, and that has its own regression. Every field here is
/// read with a plain atomic load.
///
/// Owned by the pool and handed out as a handle rather than kept in a module
/// static, so a test can drive a pool of its own and read exactly what that
/// pool did. The statics this replaced could not be asserted at all under a
/// parallel suite.
#[derive(Debug, Default)]
pub struct BlockedGetMetrics {
    /// Segment GETs being served from bytes that are already on disk.
    ///
    /// These never reach the pool: `serve_segment` opens a materialized
    /// segment and returns, so nothing counts them and no cap applies. That is
    /// the overwhelmingly common case and the one an operator has had no way
    /// to see — a node serving a hundred concurrent cache hits and one serving
    /// none report the same thing, which makes "is this node busy" a question
    /// only `ps` can answer.
    ///
    /// A gauge and not a cap. Refusing a viewer a segment that exists on disk
    /// is a policy decision about what a viewer loses, and nobody has made it;
    /// this is the number that decision would have to be set from, and the
    /// evidence for whether it needs making at all.
    serving: AtomicUsize,
    waiting: AtomicUsize,
    cap: AtomicUsize,
    admitted: AtomicU64,
    refused: [AtomicU64; 2],
    producer_generations: [AtomicU64; 2],
    producer_terminations: [AtomicU64; 4],
    /// Segment GETs answered, by whether the bytes were already stored when
    /// the GET arrived or had to be produced while it waited. `serving` is
    /// only the number in flight; this is the running reuse ratio a split
    /// presentation's shared renditions are measured by.
    segment_answers: [AtomicU64; 2],
}

/// Closed segment-answer labels, in exposition order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VodSegmentAnswer {
    /// The bytes were materialized before the GET looked.
    Stored,
    /// The GET waited for a producer to publish them.
    Produced,
}

/// Closed producer-generation labels, in exposition order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VodProducerKind {
    Copy,
    Encoded,
}

/// Closed producer-termination labels, in exposition order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VodProducerTermination {
    Idle,
    IndefiniteHold,
    YieldToWaiter,
    Restart,
}

impl BlockedGetMetrics {
    /// The node's blocked-GET picture, read whole.
    ///
    /// Answered whole because no subset answers the question. A refusal count
    /// without the ceiling it is against cannot tell a node at its limit from
    /// one nowhere near it; a ceiling without refusals cannot tell one that is
    /// doing its job from one sized for a different machine; and the two
    /// classes summed cannot tell one client's seek storm from a full node —
    /// which is the entire question this exists to answer.
    pub fn snapshot(&self) -> BlockedGets {
        BlockedGets {
            serving: self.serving.load(Relaxed),
            waiting: self.waiting.load(Relaxed),
            cap: self.cap.load(Relaxed),
            admitted: self.admitted.load(Relaxed),
            refused: [self.refused[0].load(Relaxed), self.refused[1].load(Relaxed)],
        }
    }

    /// Prometheus text for blocked-GET admission.
    pub fn prometheus(&self) -> String {
        let mut out = render_blocked_gets(self.snapshot());
        use std::fmt::Write;
        out.push_str(
            "# HELP plurx_vod_producer_generations_total VOD producer generations spawned, by bounded recipe kind.\n\
             # TYPE plurx_vod_producer_generations_total counter\n",
        );
        for (index, kind) in ["copy", "encoded"].iter().enumerate() {
            let _ = writeln!(
                out,
                "plurx_vod_producer_generations_total{{kind=\"{kind}\"}} {}",
                self.producer_generations[index].load(Relaxed)
            );
        }
        out.push_str(
            "# HELP plurx_vod_producer_terminations_total VOD producer generations ended by a driver operation, by bounded reason.\n\
             # TYPE plurx_vod_producer_terminations_total counter\n",
        );
        for (index, why) in ["idle", "indefinite_hold", "yield_to_waiter", "restart"]
            .iter()
            .enumerate()
        {
            let _ = writeln!(
                out,
                "plurx_vod_producer_terminations_total{{why=\"{why}\"}} {}",
                self.producer_terminations[index].load(Relaxed)
            );
        }
        out.push_str(
            "# HELP plurx_vod_segment_answers_total VOD segment GETs answered, by whether the bytes were already stored or were produced while the GET waited.\n\
             # TYPE plurx_vod_segment_answers_total counter\n",
        );
        for (index, source) in ["stored", "produced"].iter().enumerate() {
            let _ = writeln!(
                out,
                "plurx_vod_segment_answers_total{{source=\"{source}\"}} {}",
                self.segment_answers[index].load(Relaxed)
            );
        }
        out
    }

    pub(crate) fn count_segment_answer(&self, answer: VodSegmentAnswer) {
        let index = match answer {
            VodSegmentAnswer::Stored => 0,
            VodSegmentAnswer::Produced => 1,
        };
        self.segment_answers[index].fetch_add(1, Relaxed);
    }

    pub(crate) fn count_producer_generation(&self, kind: VodProducerKind) {
        let index = match kind {
            VodProducerKind::Copy => 0,
            VodProducerKind::Encoded => 1,
        };
        self.producer_generations[index].fetch_add(1, Relaxed);
    }

    pub(crate) fn count_producer_termination(&self, why: VodProducerTermination) {
        let index = match why {
            VodProducerTermination::Idle => 0,
            VodProducerTermination::IndefiniteHold => 1,
            VodProducerTermination::YieldToWaiter => 2,
            VodProducerTermination::Restart => 3,
        };
        self.producer_terminations[index].fetch_add(1, Relaxed);
    }
}

/// What blocked-GET admission looks like right now, and what it has done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockedGets {
    /// Segment GETs being served from disk right now, admitted against
    /// nothing. See [`BlockedGetMetrics::serving`].
    pub serving: usize,
    /// Parked right now.
    pub waiting: usize,
    /// The node-wide ceiling those waits are against.
    pub cap: usize,
    /// Admitted since boot.
    pub admitted: u64,
    /// Refused since boot, in [`REFUSAL_REASONS`] order.
    pub refused: [u64; 2],
}

/// Holds the serving gauge up for as long as one cache-hit GET is in flight.
///
/// A guard rather than a pair of counter calls, for the reason every other
/// gauge here is guarded: the request future is dropped when the client goes
/// away, and a decrement that lives on the success path leaks on exactly the
/// disconnects an operator most wants to see.
pub struct ServingGuard(Arc<BlockedGetMetrics>);

impl Drop for ServingGuard {
    fn drop(&mut self) {
        self.0.serving.fetch_sub(1, Relaxed);
    }
}

impl BlockedGetMetrics {
    /// Count one GET being served from bytes already on disk.
    pub fn serving(self: &Arc<Self>) -> ServingGuard {
        self.serving.fetch_add(1, Relaxed);
        ServingGuard(Arc::clone(self))
    }
}

impl BlockedGets {
    /// Refusals for one class, by name — so a caller naming a class cannot
    /// silently read the other one's counter off a wrong index.
    pub fn refused(&self, reason: WaitRefused) -> u64 {
        self.refused[reason.index()]
    }
}

fn render_blocked_gets(snapshot: BlockedGets) -> String {
    use std::fmt::Write;
    let mut out = String::from(
        "# HELP plurx_vod_gets_serving Segment GETs being served from disk right now, admitted against no cap.\n\
         # TYPE plurx_vod_gets_serving gauge\n",
    );
    let _ = writeln!(out, "plurx_vod_gets_serving {}", snapshot.serving);
    out.push_str(
        "# HELP plurx_vod_blocked_gets_waiting Segment GETs parked waiting for media right now.\n\
         # TYPE plurx_vod_blocked_gets_waiting gauge\n",
    );
    let _ = writeln!(out, "plurx_vod_blocked_gets_waiting {}", snapshot.waiting);
    out.push_str(
        "# HELP plurx_vod_blocked_get_cap Node-wide ceiling those waits are admitted against.\n\
         # TYPE plurx_vod_blocked_get_cap gauge\n",
    );
    let _ = writeln!(out, "plurx_vod_blocked_get_cap {}", snapshot.cap);
    out.push_str(
        "# HELP plurx_vod_blocked_gets_admitted_total Segment GETs admitted to the wait pool.\n\
         # TYPE plurx_vod_blocked_gets_admitted_total counter\n",
    );
    let _ = writeln!(
        out,
        "plurx_vod_blocked_gets_admitted_total {}",
        snapshot.admitted
    );
    out.push_str(
        "# HELP plurx_vod_blocked_get_refusals_total Segment GETs refused at admission, by bounded cap class.\n\
         # TYPE plurx_vod_blocked_get_refusals_total counter\n",
    );
    for (index, reason) in REFUSAL_REASONS.iter().enumerate() {
        let _ = writeln!(
            out,
            "plurx_vod_blocked_get_refusals_total{{reason=\"{reason}\"}} {}",
            snapshot.refused[index]
        );
    }
    out
}

/// One registered waiter: who to wake, and whose session slot to release.
struct Waiter {
    id: u64,
    session: String,
    parent: String,
    started: Instant,
    tx: oneshot::Sender<WaitOutcome>,
}

/// Bounded, per-session view of HTTP requests currently parked for media.
///
/// This is delivery state, not a producer or client-buffer inference. Reading
/// it walks only the already-capped wait set and does not add a sampler,
/// watchdog, or request-path write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionWaitSnapshot {
    pub count: usize,
    pub oldest_ms: Option<i64>,
    pub oldest_segment: Option<u32>,
}

#[derive(Default)]
struct State {
    waiters: HashMap<WaitKey, Vec<Waiter>>,
    /// Retention outlives the notification: a just-woken request still has
    /// to open its file before eviction can safely unlink it.
    retained: HashMap<u64, WaitKey>,
    per_session: HashMap<String, usize>,
    total: usize,
    next_id: u64,
}

/// How much of the node cap a session that already holds slots may fill.
///
/// The remainder is reachable only by a session holding nothing, so a viewer
/// arriving with no foothold is never refused on behalf of one that already
/// has several.
///
/// An eighth, and at least one slot, because the point is to keep the door
/// from being shut completely rather than to divide the pool evenly — an
/// incumbent should still get the great majority of a busy node, since it is
/// serving a viewer who is already watching. The floor of one general slot
/// keeps a degenerate cap from locking incumbents out entirely.
fn general_admission(global_cap: usize) -> usize {
    let reserve = (global_cap / 8).max(1);
    global_cap.saturating_sub(reserve).max(1)
}

impl State {
    /// Release the cap slots one departing waiter held. The waiter itself
    /// must already be out of `waiters`.
    fn release(&mut self, session: &str) {
        if let Some(n) = self.per_session.get_mut(session) {
            *n -= 1;
            if *n == 0 {
                self.per_session.remove(session);
            }
        }
        self.total -= 1;
    }

    /// Remove pending demand and hand the senders back for waking. Admission
    /// slots remain owned through the caller's file open, bounding retention
    /// as well as the number of parked notification receivers.
    fn drain_key(&mut self, key: &WaitKey) -> Vec<Waiter> {
        self.waiters.remove(key).unwrap_or_default()
    }
}

/// Deregisters its waiter when dropped. This is the disconnect path: axum
/// drops the request future when the client goes away, the future drops this
/// guard, and both cap slots come back synchronously — no sweeper, no delay.
struct SlotGuard {
    state: Arc<Mutex<State>>,
    /// Carried so the gauge falls on every path a slot comes back, the
    /// disconnect one included — this destructor is that path.
    metrics: Arc<BlockedGetMetrics>,
    key: WaitKey,
    id: u64,
    session: String,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        let mut state = self.state.lock().expect(POISONED);
        if state.retained.remove(&self.id).is_some() {
            state.release(&self.session);
            // The gauge's only decrement, paired with the only increment, and
            // taken under the same lock that owns `total` so the two cannot
            // drift.
            self.metrics.waiting.fetch_sub(1, Relaxed);
        }
        // The caller now has its file or has abandoned the request. If the
        // notification already arrived, only its pin/slot needed releasing.
        let Some(waiters) = state.waiters.get_mut(&self.key) else {
            return;
        };
        let Some(pos) = waiters.iter().position(|w| w.id == self.id) else {
            return;
        };
        waiters.swap_remove(pos);
        if waiters.is_empty() {
            state.waiters.remove(&self.key);
        }
    }
}

/// A bounded, admitted request. Keep this owner until the caller has opened
/// the response file; dropping it releases both pending demand and retention.
pub struct RegisteredWait {
    _guard: SlotGuard,
    rx: oneshot::Receiver<WaitOutcome>,
    /// `plurx_admission_wait_seconds{pool="vod_blocked_get"}`, timed from
    /// admission rather than from the `wait` call, because the recheck between
    /// the two is part of what the viewer waits through. Taken when `wait`
    /// resolves; otherwise it records when this wait is dropped, which covers
    /// a recheck that found the segment and a GET the player aborted mid-wait.
    timer: Option<crate::telemetry::AdmissionWaitTimer>,
}

impl RegisteredWait {
    pub async fn wait(&mut self, deadline: Duration) -> WaitOutcome {
        let outcome = match tokio::time::timeout(deadline, &mut self.rx).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => WaitOutcome::Gone,
            Err(_) => self.rx.try_recv().unwrap_or(WaitOutcome::Deadline),
        };
        // Every outcome is a wait that happened; a deadline is its long tail.
        // The registration itself can outlive this (it pins the target until
        // the file is open), so the wait ends here, not at that drop.
        drop(self.timer.take());
        outcome
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitDemand {
    pub session: String,
    pub index: u32,
    /// First admitted request still waiting for this session/index. A later
    /// prefetch cannot continually jump ahead of an older viewer's request.
    pub arrival_order: u64,
}

/// The pool itself. Shared via `Arc` between the segment GET handler (which
/// waits), the materialization path (which satisfies), the producer watchdog
/// (which fails), and the lifecycle path (which closes).
pub struct WaitPool {
    state: Arc<Mutex<State>>,
    /// Node-wide, and settable at runtime: the right number is a property of
    /// the deployment rather than of the code, so an operator watching
    /// `pool_full` refusals can raise or lower it without a restart. Read
    /// once per admission, so a change takes effect on the next blocked GET
    /// and never retroactively refuses a request already parked.
    global_cap: AtomicUsize,
    /// Fixed, because it bounds one viewer rather than the node. A viewer who
    /// could raise their own ceiling is not capped.
    per_session_cap: usize,
    /// What the operator surfaces read. An `Arc` so a scrape holds the
    /// counters directly rather than reaching back through whichever
    /// `VodServe` the transcode manager currently owns — it replaces its own
    /// on the cluster boot path.
    metrics: Arc<BlockedGetMetrics>,
}

impl WaitPool {
    pub fn new(global_cap: usize, per_session_cap: usize) -> WaitPool {
        WaitPool {
            state: Arc::new(Mutex::new(State::default())),
            global_cap: AtomicUsize::new(global_cap),
            per_session_cap,
            metrics: Arc::new(BlockedGetMetrics {
                cap: AtomicUsize::new(global_cap),
                ..BlockedGetMetrics::default()
            }),
        }
    }

    /// A cheap clone of the counters, for the metrics and system surfaces.
    pub fn metrics_handle(&self) -> Arc<BlockedGetMetrics> {
        Arc::clone(&self.metrics)
    }

    /// Requests for one session that are actively waiting for materialized
    /// media. The per-session and global admission caps bound this scan.
    pub fn session_snapshot(&self, session: &str) -> SessionWaitSnapshot {
        let state = self.lock();
        let now = Instant::now();
        let mut count = 0usize;
        let mut oldest: Option<(Duration, u32)> = None;
        for (key, waiters) in &state.waiters {
            for waiter in waiters.iter().filter(|waiter| waiter.parent == session) {
                count += 1;
                let age = now.saturating_duration_since(waiter.started);
                if oldest.is_none_or(|(current, _)| age > current) {
                    oldest = Some((age, key.index));
                }
            }
        }
        SessionWaitSnapshot {
            count,
            oldest_ms: oldest.map(|(age, _)| i64::try_from(age.as_millis()).unwrap_or(i64::MAX)),
            oldest_segment: oldest.map(|(_, index)| index),
        }
    }

    /// Apply the configured node-wide cap.
    ///
    /// Lowering it below what is already parked refuses the *next* admission
    /// rather than evicting a request that is already waiting: a parked GET
    /// holds a client's response open, and answering it early to satisfy a
    /// number an operator has just changed would turn a settings edit into a
    /// visible playback failure.
    pub fn set_global_cap(&self, cap: usize) {
        let cap = cap.max(1);
        self.global_cap.store(cap, Relaxed);
        // Published with the same store, so the ceiling an operator reads is
        // the one the next admission will actually use rather than the one
        // the settings row happens to hold.
        self.metrics.cap.store(cap, Relaxed);
    }

    /// The ceiling currently in force, for the tests that pin the floor.
    ///
    /// Still test-only, and no longer a gap: the number an operator needs is
    /// published by `BlockedGetMetrics`, beside the refusals it explains,
    /// rather than by an accessor on the pool that a scrape would have to take
    /// a request-path lock to reach.
    #[cfg(test)]
    pub fn global_cap(&self) -> usize {
        self.global_cap.load(Relaxed)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect(POISONED)
    }

    /// Register and wait. Returns `Err` before waiting when a cap is hit —
    /// a refused wait touches no state. The wait future deregisters itself
    /// when dropped (client disconnect cancels the wait and releases both
    /// caps), and ends through exactly one of the four named outcomes.
    #[cfg(test)]
    pub async fn wait(
        &self,
        key: WaitKey,
        session: &str,
        deadline: Duration,
    ) -> Result<WaitOutcome, WaitRefused> {
        // Registration is synchronous — no await between the cap check and
        // the guard existing — so a cancellation can never strand a slot.
        Ok(self.register(key, session)?.wait(deadline).await)
    }

    #[cfg(test)]
    pub fn register(&self, key: WaitKey, session: &str) -> Result<RegisteredWait, WaitRefused> {
        self.register_reader(key, session, session)
    }

    /// Demand and retirement follow the exact private reader; all children
    /// spend the public parent's single admission and fairness allowance.
    pub(crate) fn register_reader(
        &self,
        key: WaitKey,
        session: &str,
        parent: &str,
    ) -> Result<RegisteredWait, WaitRefused> {
        let mut state = self.lock();
        // Counted at the door, where the answer is exact: a refused wait
        // touches no state, so there is no later path on which the refusal
        // could be undone and no double-count to guard against. The two
        // classes are counted apart deliberately — folding them together is
        // what makes "was that one storm or a full node" unanswerable, and
        // the per-session refusal deliberately wins even on a full node, so
        // conflating them would inflate the very number an operator sizes the
        // node cap from.
        let held = state.per_session.get(parent).copied().unwrap_or(0);
        if held >= self.per_session_cap {
            self.metrics.refused[WaitRefused::SessionBusy.index()].fetch_add(1, Relaxed);
            return Err(WaitRefused::SessionBusy);
        }
        // A session holding nothing may draw on the whole cap; one that
        // already has a foothold may not take the last of it.
        //
        // Admission below the per-session ceiling used to be pure arrival
        // order, and that is worse than it sounds: a struggling client
        // retries, so the viewers doing worst compete hardest for slots and
        // crowd out the ones who would have been fine. A viewer forty minutes
        // into a film lost to whoever asked first.
        //
        // This is a reservation rather than a queue on purpose. Round-robin
        // is fairer in principle and needs ordering, per-waiter bookkeeping
        // and a starvation rule; the pathology worth fixing is narrower than
        // that — a session with slots taking the last slot from a session
        // with none — and a reservation fixes exactly it, in one comparison,
        // with no state that can go stale.
        let global_cap = self.global_cap.load(Relaxed);
        let ceiling = if held == 0 {
            global_cap
        } else {
            general_admission(global_cap)
        };
        if state.total >= ceiling {
            self.metrics.refused[WaitRefused::PoolFull.index()].fetch_add(1, Relaxed);
            return Err(WaitRefused::PoolFull);
        }
        let id = state.next_id;
        state.next_id += 1;
        let (tx, rx) = oneshot::channel();
        state.waiters.entry(key.clone()).or_default().push(Waiter {
            id,
            session: session.to_string(),
            parent: parent.to_string(),
            started: Instant::now(),
            tx,
        });
        state.retained.insert(id, key.clone());
        *state.per_session.entry(parent.to_string()).or_insert(0) += 1;
        state.total += 1;
        // Mirrored under the same lock that owns `total`, so the gauge cannot
        // drift from it: every increment here is matched by the release in
        // `State::release`, which runs under this lock too and on every path
        // a slot comes back — including the disconnect one, through the guard.
        self.metrics.waiting.fetch_add(1, Relaxed);
        self.metrics.admitted.fetch_add(1, Relaxed);
        drop(state);
        let guard = SlotGuard {
            state: Arc::clone(&self.state),
            metrics: Arc::clone(&self.metrics),
            key,
            id,
            session: parent.to_string(),
        };
        Ok(RegisteredWait {
            _guard: guard,
            rx,
            timer: Some(crate::telemetry::AdmissionWaitTimer::start(
                crate::telemetry::AdmissionPool::VodBlockedGet,
            )),
        })
    }

    /// A segment materialized: wake every waiter on `(rendition, index)`.
    pub fn satisfy(&self, rendition: &str, index: u32) {
        self.wake_key(rendition, index, WaitOutcome::Ready);
    }

    /// A demanded entry missed its service deadline. That is not evidence
    /// that another entry or the rendition's producer has failed.
    pub fn expire_entry(&self, rendition: &str, index: u32, outcome: WaitOutcome) {
        self.wake_key(rendition, index, outcome);
    }

    fn wake_key(&self, rendition: &str, index: u32, outcome: WaitOutcome) {
        let key = WaitKey {
            rendition: rendition.to_string(),
            index,
        };
        let waiters = self.lock().drain_key(&key);
        for w in waiters {
            // A receiver gone mid-send is a disconnect that raced the
            // wakeup; its guard already ran or is about to find nothing.
            let _ = w.tx.send(outcome.clone());
        }
    }

    /// The rendition's producer failed: wake every waiter on the rendition
    /// with `ProducerFailed(cause)`, whatever index each was blocked on.
    pub fn fail(&self, rendition: &str, cause: &str) {
        self.wake_rendition(rendition, WaitOutcome::ProducerFailed(cause.to_string()));
    }

    /// The rendition went terminal: wake every waiter on it with `Gone`.
    pub fn close(&self, rendition: &str) {
        self.wake_rendition(rendition, WaitOutcome::Gone);
    }

    /// Retire everything one departing session still has parked on this
    /// rendition.
    ///
    /// A detached viewer's registered GET otherwise stays in `demands` with no
    /// reader behind it, and the scheduler's fallback marks a session's oldest
    /// wait *foreground* precisely because it cannot see a reader to rank it
    /// against — so an abandoned request outranks a present viewer's and takes
    /// the producer with it until its HTTP deadline expires. Waking them
    /// `Gone` is the same answer their own disconnect would have produced, and
    /// each response dropping its guard is what returns the cap slots.
    pub fn retire_session(&self, rendition: &str, session: &str) {
        for waiter in self.drain_session(rendition, session) {
            let _ = waiter.tx.send(WaitOutcome::Gone);
        }
    }

    /// Wake one reader's waits on `rendition` with the retryable pending
    /// answer: its session is live but parked while a successor generation
    /// replaces the incarnation it waited on. Each request then re-resolves
    /// through its session, and none keeps the old incarnation alive.
    #[cfg(target_os = "linux")]
    pub fn defer_session(&self, rendition: &str, session: &str) {
        for waiter in self.drain_session(rendition, session) {
            let _ = waiter.tx.send(WaitOutcome::Deferred);
        }
    }

    fn drain_session(&self, rendition: &str, session: &str) -> Vec<Waiter> {
        let mut drained = Vec::new();
        {
            let mut state = self.lock();
            let keys: Vec<WaitKey> = state
                .waiters
                .keys()
                .filter(|key| key.rendition == rendition)
                .cloned()
                .collect();
            for key in keys {
                let Some(waiters) = state.waiters.get_mut(&key) else {
                    continue;
                };
                let mut kept = Vec::with_capacity(waiters.len());
                for waiter in waiters.drain(..) {
                    if waiter.session == session {
                        drained.push(waiter);
                    } else {
                        kept.push(waiter);
                    }
                }
                if kept.is_empty() {
                    state.waiters.remove(&key);
                } else {
                    *waiters = kept;
                }
            }
        }
        drained
    }

    fn wake_rendition(&self, rendition: &str, outcome: WaitOutcome) {
        let mut drained = Vec::new();
        {
            let mut state = self.lock();
            let keys: Vec<WaitKey> = state
                .waiters
                .keys()
                .filter(|k| k.rendition == rendition)
                .cloned()
                .collect();
            for key in keys {
                drained.extend(state.drain_key(&key));
            }
        }
        for w in drained {
            let _ = w.tx.send(outcome.clone());
        }
    }

    /// A diagnostic lowest blocked index. Lifecycle code uses its presence
    /// to distinguish owed work from speculative completion; the scheduler
    /// uses `demands()` because this projection loses session ownership.
    pub fn blocked_on(&self, rendition: &str) -> Option<u32> {
        self.lock()
            .waiters
            .keys()
            .filter(|k| k.rendition == rendition)
            .map(|k| k.index)
            .min()
    }

    pub fn demands(&self, rendition: &str) -> Vec<WaitDemand> {
        let mut coalesced = HashMap::new();
        let state = self.lock();
        for (key, waiters) in state
            .waiters
            .iter()
            .filter(|(key, _)| key.rendition == rendition)
        {
            for waiter in waiters {
                let order = coalesced
                    .entry((waiter.session.clone(), key.index))
                    .or_insert(waiter.id);
                *order = (*order).min(waiter.id);
            }
        }
        let mut demands = coalesced
            .into_iter()
            .map(|((session, index), arrival_order)| WaitDemand {
                session,
                index,
                arrival_order,
            })
            .collect::<Vec<_>>();
        demands.sort_unstable_by(|a, b| (&a.session, a.index).cmp(&(&b.session, b.index)));
        demands.dedup();
        demands
    }

    pub fn retained(&self, rendition: &str) -> Vec<u32> {
        let mut indexes = self
            .lock()
            .retained
            .values()
            .filter(|key| key.rendition == rendition)
            .map(|key| key.index)
            .collect::<Vec<_>>();
        indexes.sort_unstable();
        indexes.dedup();
        indexes
    }

    /// Number of registered waiters (for telemetry and tests).
    #[allow(dead_code)] // telemetry/test-facing
    pub fn len(&self) -> usize {
        self.lock().total
    }

    #[allow(dead_code)] // telemetry/test-facing
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::task::Poll;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn key(index: u32) -> WaitKey {
        WaitKey {
            rendition: "abcd1234".into(),
            index,
        }
    }

    /// Poll a pinned future exactly once. Registration happens on the first
    /// poll of `wait()`, so this is how a test parks a waiter without
    /// spawning — and how it proves what a *single* poll does or does not do.
    async fn poll_once<F>(fut: &mut F) -> Poll<F::Output>
    where
        F: Future + Unpin,
    {
        std::future::poll_fn(|cx| Poll::Ready(Pin::new(&mut *fut).poll(cx))).await
    }

    #[tokio::test]
    async fn private_readers_share_parent_caps_but_retire_independently() {
        let pool = WaitPool::new(16, 2);
        let mut video = pool
            .register_reader(key(1), "private-video", "parent")
            .expect("video");
        let audio_key = WaitKey {
            rendition: "soundtrack".into(),
            index: 2,
        };
        let mut audio = pool
            .register_reader(audio_key.clone(), "private-audio", "parent")
            .expect("audio");
        assert!(matches!(
            pool.register(key(3), "parent"),
            Err(WaitRefused::SessionBusy)
        ));
        assert!(matches!(
            pool.register_reader(key(4), "private-second-video", "parent"),
            Err(WaitRefused::SessionBusy)
        ));
        assert_eq!(pool.session_snapshot("parent").count, 2);
        assert_eq!(pool.demands("abcd1234")[0].session, "private-video");
        let other = pool
            .register_reader(key(5), "other-video", "other-parent")
            .expect("another parent");
        pool.retire_session("abcd1234", "private-video");
        assert_eq!(video.wait(secs(1)).await, WaitOutcome::Gone);
        assert_eq!(pool.demands("soundtrack")[0].session, "private-audio");
        assert!(
            matches!(
                pool.register(key(6), "parent"),
                Err(WaitRefused::SessionBusy)
            ),
            "retention keeps admission until the response drops its guard"
        );
        drop(video);
        let root = pool
            .register(key(6), "parent")
            .expect("retired reader released parent slot");
        pool.satisfy("soundtrack", 2);
        assert_eq!(audio.wait(secs(1)).await, WaitOutcome::Ready);
        assert!(matches!(
            pool.register(key(7), "parent"),
            Err(WaitRefused::SessionBusy)
        ));
        drop(audio);
        let next = pool
            .register_reader(audio_key, "new-audio", "parent")
            .expect("completed body released parent slot");
        drop((root, next, other));
        assert!(pool.is_empty());
        assert_eq!(pool.metrics_handle().snapshot().waiting, 0);
    }

    /// Every admitted wait is timed, whether it was satisfied or ran out.
    #[tokio::test]
    async fn an_admitted_wait_is_timed_into_the_vod_blocked_get_pool() {
        use crate::telemetry::{admission_waits_for_test, AdmissionPool};
        let pool = WaitPool::new(4, 4);
        let before = admission_waits_for_test(AdmissionPool::VodBlockedGet);
        let mut ready = pool.register(key(1), "viewer").expect("admitted");
        pool.satisfy("abcd1234", 1);
        assert_eq!(ready.wait(secs(1)).await, WaitOutcome::Ready);
        let mut late = pool.register(key(2), "other").expect("admitted");
        assert_eq!(
            late.wait(Duration::from_millis(5)).await,
            WaitOutcome::Deadline
        );
        let after = admission_waits_for_test(AdmissionPool::VodBlockedGet);
        assert!(after - before >= 2, "{before} -> {after}");
    }

    /// The waits that never reach the end of `wait` are timed too, each once:
    /// one the player aborted while it was parked (its future dropped, the
    /// way hyper drops a handler whose client went away), and one whose
    /// recheck found the segment and returned before waiting at all.
    #[tokio::test]
    async fn an_abandoned_or_unawaited_wait_is_still_timed_once() {
        use crate::telemetry::{admission_waits_on_this_thread, AdmissionPool};
        let pool = WaitPool::new(4, 4);
        let before = admission_waits_on_this_thread(AdmissionPool::VodBlockedGet);
        let mut parked = pool.register(key(1), "viewer").expect("admitted");
        {
            let mut waiting = Box::pin(parked.wait(secs(30)));
            assert!(poll_once(&mut waiting).await.is_pending(), "it parked");
            // The GET is aborted here: its future is dropped mid-await.
        }
        drop(parked);
        assert_eq!(
            admission_waits_on_this_thread(AdmissionPool::VodBlockedGet) - before,
            1,
            "the aborted wait is recorded, once"
        );
        let found_at_recheck = pool.register(key(2), "viewer").expect("admitted");
        drop(found_at_recheck);
        assert_eq!(
            admission_waits_on_this_thread(AdmissionPool::VodBlockedGet) - before,
            2,
            "so is one that never waited"
        );
        let mut served = pool.register(key(3), "viewer").expect("admitted");
        pool.satisfy("abcd1234", 3);
        assert_eq!(served.wait(secs(1)).await, WaitOutcome::Ready);
        drop(served);
        assert_eq!(
            admission_waits_on_this_thread(AdmissionPool::VodBlockedGet) - before,
            3,
            "and one that was served counts once, not again at its drop"
        );
    }

    #[tokio::test]
    async fn a_notified_request_keeps_its_bounded_pin_until_the_file_is_open() {
        let pool = WaitPool::new(4, 1);
        let mut request = pool.register(key(5), "viewer").expect("admitted");
        pool.satisfy("abcd1234", 5);
        assert!(pool.demands("abcd1234").is_empty());
        assert_eq!(request.wait(secs(1)).await, WaitOutcome::Ready);
        assert_eq!(pool.retained("abcd1234"), vec![5]);
        assert_eq!(
            pool.wait(key(6), "viewer", secs(1)).await,
            Err(WaitRefused::SessionBusy)
        );
        drop(request);
        assert!(pool.retained("abcd1234").is_empty());
        assert!(pool.is_empty());
    }

    #[tokio::test]
    async fn entry_deadline_does_not_fail_other_demand_and_cancellation_removes_exactly_one() {
        let pool = WaitPool::new(4, 4);
        let mut old = pool.register(key(3), "viewer").expect("old admitted");
        let target = pool.register(key(90), "viewer").expect("target admitted");
        let other = pool
            .register(key(8), "other")
            .expect("other viewer admitted");
        assert_eq!(pool.demands("abcd1234").len(), 3);
        pool.expire_entry(
            "abcd1234",
            3,
            WaitOutcome::ProducerFailed("deadline".into()),
        );
        assert_eq!(
            old.wait(secs(1)).await,
            WaitOutcome::ProducerFailed("deadline".into())
        );
        assert_eq!(pool.demands("abcd1234").len(), 2);
        drop(target);
        assert_eq!(
            pool.demands("abcd1234"),
            vec![WaitDemand {
                session: "other".into(),
                index: 8,
                arrival_order: 2,
            }]
        );
        drop((old, other));
        assert!(pool.is_empty());
    }

    #[tokio::test]
    async fn a_client_disconnect_cancels_the_wait_and_releases_its_slot() {
        // per_session_cap of 1 so admission of the second wait proves the
        // first one's slot actually came back, not just that len() says so.
        let pool = WaitPool::new(64, 1);
        let mut fut = Box::pin(pool.wait(key(5), "sess-a", secs(8)));
        assert_eq!(poll_once(&mut fut).await, Poll::Pending);
        assert_eq!(pool.len(), 1);

        // The client disconnects: axum drops the request future mid-wait.
        drop(fut);
        assert_eq!(pool.len(), 0, "the dropped wait must deregister itself");
        assert!(pool.is_empty());

        // The freed slot admits a subsequent wait from the same session.
        let mut again = Box::pin(pool.wait(key(5), "sess-a", secs(8)));
        assert_eq!(poll_once(&mut again).await, Poll::Pending);
        assert_eq!(pool.len(), 1);
        drop(again);
        assert!(pool.is_empty());
    }

    #[test]
    fn session_snapshot_separates_active_waits_and_their_oldest_target() {
        let pool = WaitPool::new(8, 4);
        let first = pool.register(key(5), "sess-a").expect("first wait");
        let second = pool.register(key(8), "sess-a").expect("second wait");
        let other = pool.register(key(3), "sess-b").expect("other wait");

        let snapshot = pool.session_snapshot("sess-a");
        assert_eq!(snapshot.count, 2);
        assert_eq!(snapshot.oldest_segment, Some(5));
        assert!(snapshot.oldest_ms.is_some());
        assert_eq!(
            pool.session_snapshot("missing"),
            SessionWaitSnapshot {
                count: 0,
                oldest_ms: None,
                oldest_segment: None,
            }
        );
        drop((first, second, other));
    }

    #[tokio::test]
    async fn a_producer_death_mid_wait_answers_every_waiter_typed() {
        let pool = WaitPool::new(64, 4);
        let mut a = Box::pin(pool.wait(key(3), "sess-a", secs(8)));
        let mut b = Box::pin(pool.wait(key(4), "sess-a", secs(8)));
        let mut c = Box::pin(pool.wait(key(9), "sess-b", secs(8)));
        assert_eq!(poll_once(&mut a).await, Poll::Pending);
        assert_eq!(poll_once(&mut b).await, Poll::Pending);
        assert_eq!(poll_once(&mut c).await, Poll::Pending);
        assert_eq!(pool.len(), 3);

        pool.fail("abcd1234", "ffmpeg exited with status 1");

        let want = Ok(WaitOutcome::ProducerFailed(
            "ffmpeg exited with status 1".into(),
        ));
        assert_eq!(a.await, want);
        assert_eq!(b.await, want);
        assert_eq!(c.await, want);
        assert!(
            pool.is_empty(),
            "answered waiters must not linger in the pool"
        );
    }

    #[tokio::test]
    async fn ten_concurrent_waiters_on_one_segment_coalesce_to_one_demand() {
        let pool = WaitPool::new(64, 16);
        let sessions: Vec<String> = (0..10).map(|i| format!("viewer-{i}")).collect();
        let mut waiters = Vec::new();
        for session in &sessions {
            let mut fut = Box::pin(pool.wait(key(512), session, secs(8)));
            assert_eq!(poll_once(&mut fut).await, Poll::Pending);
            waiters.push(fut);
        }
        assert_eq!(pool.len(), 10);

        // Ten waiters, ONE demand: the producer is asked for index 512 once.
        assert_eq!(pool.blocked_on("abcd1234"), Some(512));

        pool.satisfy("abcd1234", 512);
        for fut in waiters {
            assert_eq!(fut.await, Ok(WaitOutcome::Ready));
        }
        assert_eq!(pool.blocked_on("abcd1234"), None);
        assert!(pool.is_empty());
    }

    #[tokio::test]
    async fn a_twenty_seek_storm_stays_inside_the_blocked_get_caps() {
        let pool = WaitPool::new(64, 4);
        let mut admitted = Vec::new();
        let mut refused = 0;
        for i in 0..20u32 {
            let mut fut = Box::pin(pool.wait(key(100 + i), "storm", secs(8)));
            match poll_once(&mut fut).await {
                Poll::Pending => admitted.push((100 + i, fut)),
                Poll::Ready(Err(WaitRefused::SessionBusy)) => refused += 1,
                Poll::Ready(other) => panic!("unexpected storm outcome: {other:?}"),
            }
        }
        assert_eq!(admitted.len(), 4, "at most per_session_cap waits admitted");
        assert_eq!(refused, 16, "the rest refused SessionBusy, immediately");
        assert_eq!(pool.len(), 4, "a refused wait must touch no state");

        // Another session is unaffected by the storm's session cap.
        let mut bystander = Box::pin(pool.wait(key(7), "calm", secs(8)));
        assert_eq!(poll_once(&mut bystander).await, Poll::Pending);
        assert_eq!(pool.len(), 5);
        drop(bystander);

        // Two waits end by materialization, two by disconnect: nothing leaks.
        let (idx_a, fut_a) = admitted.remove(0);
        let (idx_b, fut_b) = admitted.remove(0);
        pool.satisfy("abcd1234", idx_a);
        pool.satisfy("abcd1234", idx_b);
        assert_eq!(fut_a.await, Ok(WaitOutcome::Ready));
        assert_eq!(fut_b.await, Ok(WaitOutcome::Ready));
        drop(admitted);
        assert!(pool.is_empty(), "the storm must leave nothing behind");
    }

    #[tokio::test(start_paused = true)]
    async fn deadline_expiry_answers_deadline_as_an_outcome_not_an_error() {
        let pool = Arc::new(WaitPool::new(64, 4));
        let started = tokio::time::Instant::now();
        let handle = {
            let pool = Arc::clone(&pool);
            tokio::spawn(async move { pool.wait(key(5), "sess-a", secs(8)).await })
        };
        assert_eq!(
            handle.await.expect("waiter task"),
            Ok(WaitOutcome::Deadline)
        );
        assert!(
            started.elapsed() >= secs(8),
            "the deadline is hard: expiry must not arrive early"
        );
        assert!(pool.is_empty(), "an expired wait must deregister itself");
    }

    #[tokio::test]
    async fn a_satisfy_landing_before_the_waiter_sleeps_is_not_a_lost_wakeup() {
        let pool = WaitPool::new(64, 4);
        let mut fut = Box::pin(pool.wait(key(5), "sess-a", secs(8)));
        // One poll registers the waiter; it has not been woken since.
        assert_eq!(poll_once(&mut fut).await, Poll::Pending);

        // The segment lands before the waiter is ever polled again — the
        // wakeup must be buffered, not lost.
        pool.satisfy("abcd1234", 5);
        assert_eq!(fut.await, Ok(WaitOutcome::Ready));
        assert!(pool.is_empty());
    }

    #[tokio::test]
    async fn a_rendition_going_terminal_answers_every_waiter_gone() {
        let pool = WaitPool::new(64, 4);
        let mut a = Box::pin(pool.wait(key(3), "sess-a", secs(8)));
        let mut b = Box::pin(pool.wait(key(8), "sess-b", secs(8)));
        assert_eq!(poll_once(&mut a).await, Poll::Pending);
        assert_eq!(poll_once(&mut b).await, Poll::Pending);

        pool.close("abcd1234");
        assert_eq!(a.await, Ok(WaitOutcome::Gone));
        assert_eq!(b.await, Ok(WaitOutcome::Gone));
        assert!(pool.is_empty());
    }

    /// The node-wide cap is the operator's, and takes effect on the next
    /// admission rather than on requests already parked.
    ///
    /// Lowering it below what is waiting must not answer a live request
    /// early: a parked GET holds a client's response open, and turning a
    /// settings edit into a visible playback failure is worse than briefly
    /// running over the new number.
    #[test]
    fn the_node_cap_is_settable_and_never_evicts_what_is_already_waiting() {
        let pool = WaitPool::new(64, 4);
        let _first = pool.register(key(1), "a").expect("first");
        let _second = pool.register(key(2), "b").expect("second");
        assert_eq!(pool.len(), 2);

        pool.set_global_cap(1);
        assert_eq!(pool.global_cap(), 1);
        assert_eq!(
            pool.len(),
            2,
            "the requests already parked are not answered early"
        );
        assert!(
            matches!(pool.register(key(3), "c"), Err(WaitRefused::PoolFull)),
            "the new ceiling binds the next admission"
        );

        // A zero would refuse every blocked GET, so every seek past the
        // materialized run would answer 503 immediately. The floor is what
        // stops a settings edit from reading like "no limit" and behaving
        // like "no playback".
        pool.set_global_cap(0);
        assert_eq!(pool.global_cap(), 1, "the cap floors at one, never zero");
    }

    /// What the two caps actually promise, including what they do not.
    ///
    /// The per-session cap bounds one viewer: a session at its own ceiling is
    /// refused `SessionBusy` while node room remains, so a newcomer takes that
    /// room. That refusal wins even when the node is *also* full, because the
    /// two answers mean different things to a client — `SessionBusy` says slow
    /// down, `PoolFull` says the node is out — and conflating them would
    /// inflate the very counter an operator sizes the node cap from.
    ///
    /// What neither cap provides is a fair share. Admission is
    /// first-come-first-served under a per-session ceiling, so with sixteen
    /// sessions each holding four, a seventeenth viewer holding *none* is
    /// refused. This states that outcome rather than hiding it: the
    /// fair-service item is still open, and a test implying otherwise would
    /// close it by assertion.
    /// A GET served from disk is counted, and it is counted against nothing.
    ///
    /// Two claims, and the second is the one worth writing down. The gauge
    /// exists because the cache-hit path never reaches this pool — a node
    /// serving a hundred concurrent segments off disk and one serving none
    /// report identical pool numbers, which makes the busiest thing the node
    /// does the one thing an operator cannot see.
    ///
    /// It is deliberately not a cap. Refusing a viewer a segment that is
    /// already on disk is a decision about what a viewer loses, and nobody has
    /// made it; this is the number such a decision would have to be set from,
    /// and the evidence for whether it needs making. If a cap is ever added,
    /// this test fails and its replacement has to say what happens to the
    /// viewer at the ceiling.
    ///
    /// The guard is the mechanism because the request future is dropped when a
    /// client disconnects, so a decrement written on the success path would
    /// leak on exactly the departures worth counting.
    #[test]
    fn a_served_get_is_counted_and_bounded_by_nothing() {
        let pool = WaitPool::new(1, 1);
        let metrics = pool.metrics_handle();
        assert_eq!(metrics.snapshot().serving, 0);

        // Far past both caps, and every one is admitted.
        let guards = (0..64).map(|_| metrics.serving()).collect::<Vec<_>>();
        assert_eq!(
            metrics.snapshot().serving,
            64,
            "a cache hit is admitted against no ceiling, and the gauge says so",
        );
        assert_eq!(
            metrics.snapshot().waiting,
            0,
            "and it never enters the wait pool",
        );

        // Dropped rather than completed: the disconnect path.
        drop(guards);
        assert_eq!(
            metrics.snapshot().serving,
            0,
            "the gauge falls when the request future is dropped, not only when \
             it succeeds",
        );
    }

    /// Two caps bound a viewer and the node, and the last of the node is
    /// held back for a viewer holding nothing.
    ///
    /// This test used to be named `..._but_do_not_share_fairly` and its final
    /// assertion pinned the gap: a newcomer with no slots at all was refused
    /// while a session that already had a foothold kept taking room. That was
    /// honest about the behaviour and the behaviour was wrong.
    ///
    /// Why it mattered more than it sounds: admission below the per-session
    /// ceiling was pure arrival order, and a struggling client retries. So the
    /// viewers doing worst competed hardest for slots and crowded out the ones
    /// who would have been fine, and a viewer forty minutes into a film lost
    /// to whoever asked first.
    ///
    /// The reservation is one comparison, not a queue. Round-robin is fairer
    /// in principle and needs ordering, per-waiter bookkeeping and a
    /// starvation rule; the pathology worth fixing is narrower — a session
    /// with slots taking the last slot from a session with none.
    #[test]
    fn two_caps_bound_a_viewer_and_the_node_and_the_last_slot_waits_for_a_newcomer() {
        // Cap 6, so general admission is 5 and one slot is newcomer-only.
        let pool = WaitPool::new(6, 4);
        assert_eq!(general_admission(6), 5, "one slot of six is held back");

        let mut storm = Vec::new();
        for index in 0..4 {
            storm.push(
                pool.register(key(index), "storm")
                    .expect("within its own cap"),
            );
        }
        assert!(
            matches!(
                pool.register(key(9), "storm"),
                Err(WaitRefused::SessionBusy)
            ),
            "one viewer is bounded by its own cap, not by the node's"
        );
        assert_eq!(pool.len(), 4, "and the node still has room");

        let _quiet = pool
            .register(key(20), "quiet")
            .expect("a newcomer takes the room the storm could not");

        // `quiet` now holds one, so it is an incumbent and general admission
        // is where it stops. The remaining slot is not for it.
        assert!(
            matches!(pool.register(key(21), "quiet"), Err(WaitRefused::PoolFull)),
            "a session that already has a foothold cannot take the last slot"
        );

        // A session at its own ceiling on a node that is also full still
        // hears `SessionBusy`. The per-session bound is the more specific
        // truth and the one a client can act on.
        assert!(
            matches!(
                pool.register(key(30), "storm"),
                Err(WaitRefused::SessionBusy)
            ),
            "the per-session refusal is not swallowed by the node being full"
        );

        // And the slot that was held back goes to the viewer holding nothing.
        // This is the assertion that was inverted before.
        let _third = pool
            .register(key(22), "third")
            .expect("a viewer with no slots reaches the reserved one");
        assert_eq!(pool.len(), 6, "which fills the node exactly");

        // With the node genuinely full, even a newcomer is refused. The
        // reservation moves who gets the last slot; it does not invent one.
        assert!(
            matches!(pool.register(key(23), "fourth"), Err(WaitRefused::PoolFull)),
            "a reservation is not extra capacity",
        );

        drop(storm);
        assert!(
            pool.register(key(24), "fourth").is_ok(),
            "and the room comes back when the storm's requests finish"
        );
    }

    /// The reserve scales with the cap and never eats it.
    ///
    /// A fixed number would be most of a small node and nothing on a large
    /// one. The floor of one general slot is what keeps a degenerate cap from
    /// locking incumbents out of their own node entirely — at cap 1 the
    /// reservation has to be inert, because the alternative is a pool that
    /// can only ever serve a session's first request.
    #[test]
    fn the_reserve_is_a_slice_of_the_cap_with_room_left_for_incumbents() {
        for (cap, general) in [(1, 1), (2, 1), (8, 7), (64, 56), (256, 224)] {
            assert_eq!(
                general_admission(cap),
                general,
                "cap {cap} should leave {general} for a session that already \
                 holds slots",
            );
            assert!(
                general_admission(cap) >= 1,
                "an incumbent can always hold at least one slot",
            );
            assert!(
                general_admission(cap) <= cap,
                "the reservation never grants capacity the node does not have",
            );
        }
    }

    /// A departing session's parked requests leave with it.
    ///
    /// Left behind they stay in `demands` with no reader to rank them
    /// against, and the scheduler's fallback marks a session's oldest wait
    /// foreground for exactly that reason — so an abandoned request outranks a
    /// present viewer's and aims the producer at media nobody is watching.
    /// Only that session goes; everyone else's waits survive.
    #[tokio::test]
    async fn a_departing_session_takes_its_own_waits_and_nobody_elses() {
        let pool = WaitPool::new(64, 4);
        let mut leaving = pool.register(key(1), "gone").expect("leaving wait");
        let mut staying = pool.register(key(2), "here").expect("staying wait");
        let mut same_index = pool.register(key(1), "here").expect("shared index");
        assert_eq!(pool.demands("abcd1234").len(), 3);

        pool.retire_session("abcd1234", "gone");

        assert_eq!(
            leaving.wait(secs(1)).await,
            WaitOutcome::Gone,
            "the departing session's waiter is answered, not left to time out"
        );
        let surviving = pool.demands("abcd1234");
        assert_eq!(surviving.len(), 2, "only the departing session left");
        assert!(
            surviving.iter().all(|demand| demand.session == "here"),
            "a shared index must not take another session's waiter with it"
        );

        // Retirement answers the waiter; it does not hand back the admission
        // slot. Retention is released by the response dropping its guard, and
        // an implementation that cleared it here would leak both the
        // per-session and the global cap for the life of the pool.
        assert_eq!(pool.len(), 3, "retiring answers waiters, it does not unpin");
        drop(leaving);
        assert_eq!(
            pool.len(),
            2,
            "the retired request's slot comes back on drop"
        );

        pool.satisfy("abcd1234", 1);
        assert_eq!(
            same_index.wait(secs(1)).await,
            WaitOutcome::Ready,
            "the other session waiting on the same segment is served normally"
        );
        pool.satisfy("abcd1234", 2);
        assert_eq!(staying.wait(secs(1)).await, WaitOutcome::Ready);
        drop(same_index);
        drop(staying);
        assert!(
            pool.is_empty(),
            "every slot returns once its request is done"
        );
    }

    #[tokio::test]
    async fn blocked_on_reports_the_lowest_index_across_waiters() {
        let pool = WaitPool::new(64, 4);
        let mut a = Box::pin(pool.wait(key(7), "sess-a", secs(8)));
        let mut b = Box::pin(pool.wait(key(3), "sess-a", secs(8)));
        let mut c = Box::pin(pool.wait(key(9), "sess-b", secs(8)));
        assert_eq!(poll_once(&mut a).await, Poll::Pending);
        assert_eq!(poll_once(&mut b).await, Poll::Pending);
        assert_eq!(poll_once(&mut c).await, Poll::Pending);

        assert_eq!(pool.blocked_on("abcd1234"), Some(3));
        assert_eq!(pool.blocked_on("some-other-rendition"), None);

        // The lowest demand satisfied, the next-lowest becomes the demand.
        pool.satisfy("abcd1234", 3);
        assert_eq!(b.await, Ok(WaitOutcome::Ready));
        assert_eq!(pool.blocked_on("abcd1234"), Some(7));
        drop((a, c));
        assert!(pool.is_empty());
    }

    /// The node can say which cap turned a request away, and against what.
    ///
    /// This is the operator's question — *was that 503 one seek storm, many
    /// healthy viewers, or a ceiling sized for a different node* — and until
    /// these counters existed nothing on the node could answer any part of it.
    /// The refusal reached a log line that named neither cap, and both classes
    /// answered the same typed code.
    ///
    /// The five numbers are asserted together because no subset is an answer.
    /// Refusals without the ceiling cannot tell a node at its limit from one
    /// nowhere near it; the ceiling without refusals cannot tell one that is
    /// working from one sized for a smaller machine; and the classes summed
    /// cannot tell a single client asking for too much from a full node —
    /// which is the distinction that decides whether raising the setting helps
    /// at all.
    #[test]
    fn refusals_are_attributed_to_the_cap_that_produced_them() {
        let pool = WaitPool::new(3, 2);
        let metrics = pool.metrics_handle();
        assert_eq!(
            metrics.snapshot(),
            BlockedGets {
                serving: 0,
                waiting: 0,
                cap: 3,
                admitted: 0,
                refused: [0, 0],
            },
            "a fresh pool publishes its ceiling before anything has happened"
        );

        let storm = vec![
            pool.register(key(1), "storm").expect("first"),
            pool.register(key(2), "storm").expect("second"),
        ];
        assert!(matches!(
            pool.register(key(3), "storm"),
            Err(WaitRefused::SessionBusy)
        ));
        let quiet = pool.register(key(4), "quiet").expect("node room remains");
        assert!(matches!(
            pool.register(key(5), "third"),
            Err(WaitRefused::PoolFull)
        ));

        let after = metrics.snapshot();
        assert_eq!(
            after,
            BlockedGets {
                serving: 0,
                waiting: 3,
                cap: 3,
                admitted: 3,
                refused: [1, 1],
            },
            "three admitted against a ceiling of three, and one refusal of each class"
        );
        assert_eq!(after.refused(WaitRefused::SessionBusy), 1);
        assert_eq!(after.refused(WaitRefused::PoolFull), 1);

        // The gauge follows release, including the path a disconnect takes:
        // dropping a registered wait is what a dropped request future does.
        drop(quiet);
        assert_eq!(metrics.snapshot().waiting, 2);
        drop(storm);
        let idle = metrics.snapshot();
        assert_eq!(idle.waiting, 0, "an idle pool is parking nothing");
        assert_eq!(
            (idle.admitted, idle.refused),
            (3, [1, 1]),
            "and the counters are cumulative, not a picture of right now"
        );

        pool.set_global_cap(9);
        assert_eq!(
            metrics.snapshot().cap,
            9,
            "an operator's change is published with the store that applies it"
        );
    }

    /// The counters name classes, never sessions or renditions.
    ///
    /// Those are exactly the labels an attribution counter invites and the
    /// ones that make a metrics endpoint a cardinality bomb, so the render is
    /// held to the two fixed reason strings and nothing else.
    #[test]
    fn the_blocked_get_render_carries_only_bounded_labels() {
        let pool = WaitPool::new(1, 1);
        let metrics = pool.metrics_handle();
        let admitted = pool
            .register(key(1), "a-very-distinctive-session-id")
            .expect("first");
        assert!(matches!(
            pool.register(
                WaitKey {
                    rendition: "a-very-distinctive-rendition-key".into(),
                    index: 2
                },
                // The same session, so the per-session cap answers first —
                // with a global cap of one, any other session would be refused
                // for the node instead and this would be testing a different
                // class than it says.
                "a-very-distinctive-session-id"
            ),
            Err(WaitRefused::SessionBusy)
        ));

        let text = metrics.prometheus();
        assert!(text.contains("plurx_vod_blocked_gets_waiting 1"));
        assert!(text.contains("plurx_vod_blocked_get_cap 1"));
        assert!(text.contains("plurx_vod_blocked_gets_admitted_total 1"));
        assert!(text.contains("plurx_vod_blocked_get_refusals_total{reason=\"session_busy\"} 1"));
        assert!(text.contains("plurx_vod_blocked_get_refusals_total{reason=\"pool_full\"} 0"));
        metrics.count_producer_generation(VodProducerKind::Copy);
        metrics.count_producer_generation(VodProducerKind::Encoded);
        metrics.count_producer_termination(VodProducerTermination::YieldToWaiter);
        metrics.count_segment_answer(VodSegmentAnswer::Stored);
        metrics.count_segment_answer(VodSegmentAnswer::Stored);
        metrics.count_segment_answer(VodSegmentAnswer::Produced);
        let text = metrics.prometheus();
        assert!(text.contains("plurx_vod_segment_answers_total{source=\"stored\"} 2"));
        assert!(text.contains("plurx_vod_segment_answers_total{source=\"produced\"} 1"));
        assert!(text.contains("plurx_vod_producer_generations_total{kind=\"copy\"} 1"));
        assert!(text.contains("plurx_vod_producer_generations_total{kind=\"encoded\"} 1"));
        assert!(text.contains("plurx_vod_producer_terminations_total{why=\"yield_to_waiter\"} 1"));
        assert!(
            !text.contains("distinctive"),
            "session ids and rendition keys must never become labels"
        );
        assert!(!text.contains("session=") && !text.contains("rendition="));
        drop(admitted);
    }

    #[tokio::test]
    async fn the_global_cap_refuses_pool_full_without_touching_state() {
        let pool = WaitPool::new(2, 10);
        let mut a = Box::pin(pool.wait(key(1), "sess-a", secs(8)));
        let mut b = Box::pin(pool.wait(key(2), "sess-b", secs(8)));
        assert_eq!(poll_once(&mut a).await, Poll::Pending);
        assert_eq!(poll_once(&mut b).await, Poll::Pending);

        assert_eq!(
            pool.wait(key(3), "sess-c", secs(8)).await,
            Err(WaitRefused::PoolFull)
        );
        assert_eq!(pool.len(), 2, "a refused wait must touch no state");
        drop((a, b));
        assert!(pool.is_empty());
    }
}
