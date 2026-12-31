//! Store-free serving authority derived from the passive Raft quorum proof.
//!
//! Readiness and media teardown cannot wait for a fresh Store call after a
//! partition: that call owns a multi-second timeout, while the quorum
//! watermark is already a short monotonic lease refreshed by the replication
//! monitor. This projection turns that lease into one process-wide watch.
//!
//! Authority is current when this node has applied a quorum confirmation of
//! the current generation that is still inside its own lease: the newest
//! one at zero apply lag, or any one the passive metrics still keep
//! (`PassiveRaftMetrics::eligible_serving_proof`). A newer confirmation this
//! node has not applied yet does not take that away. No lease is extended.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(feature = "cluster")]
use plurx_core::cluster::migration::status::{PassiveRaftMetrics, ServingProof};

const SERVING_FENCE_POLL: Duration = plurx_core::cluster::timing::serving::SERVING_FENCE_POLL;

pub const SERVING_FENCED_MESSAGE: &str = "this node has lost quorum serving authority";
pub const SERVING_FENCED_JSON: &str =
    r#"{"code":"serving_fenced","message":"this node has lost quorum serving authority"}"#;
pub const RESTART_DRAIN_JSON: &str = r#"{"code":"restart_drain_active","message":"this node is preparing for restart and is not accepting new mutable media work"}"#;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RestartDrainStatus {
    pub new_admissions_blocked: bool,
    pub admissions_in_flight: u64,
    pub expires_at_unix_ms: Option<u64>,
    pub drained: bool,
}

/// Original registered ownership, not utilization telemetry or close proof.
/// Counts can overlap (an attempt may own P/M); every nonzero field blocks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OwnedWorkCounts {
    pub registered_adaptive_attempts: usize,
    pub planning_metadata_roles: usize,
    pub native_producer_roles: usize,
    pub unknown_resource_roles: usize,
    pub legacy_hardware_slots: usize,
    pub legacy_software_threads: usize,
    pub legacy_live_waiters: usize,
    pub legacy_reservations: usize,
    pub legacy_background_active: bool,
    pub background_heavy_held: bool,
    /// Ended Live TV sessions whose FFmpeg exit is not confirmed. They have
    /// left the public session count, and one that copied its video holds no
    /// encoder permit, so nothing else here shows it. Absent from older peers.
    #[serde(default)]
    pub live_tv_unreaped_processes: usize,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnedWorkUnknown {
    NotSampled,
    AdmissionsInFlight,
    InventoryBusy,
    AdaptiveRegistryUnavailable,
    ResourceLedgerUnavailable,
    CounterOverflow,
    NativeCleanupUncertain {
        collector_dropped: bool,
        leader_reap_failed: bool,
        pipe_drain_failed: bool,
        runtime_unavailable: bool,
    },
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum OwnedWorkInventory {
    Known { counts: OwnedWorkCounts },
    Unknown { reason: OwnedWorkUnknown },
}
impl Default for OwnedWorkInventory {
    fn default() -> Self {
        Self::Unknown {
            reason: OwnedWorkUnknown::NotSampled,
        }
    }
}
impl OwnedWorkInventory {
    pub fn is_empty(self) -> bool {
        matches!(self, Self::Known { counts } if counts == OwnedWorkCounts::default())
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PlannedOutageFenceOwner {
    Restart,
    Maintenance,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    DesktopShutdown,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PlannedOutageFenceToken {
    owner: PlannedOutageFenceOwner,
    generation: u64,
}

impl PlannedOutageFenceToken {
    pub fn is_restart(self) -> bool {
        self.owner == PlannedOutageFenceOwner::Restart
    }

    pub fn identity(self) -> String {
        let owner = match self.owner {
            PlannedOutageFenceOwner::Restart => "restart",
            PlannedOutageFenceOwner::Maintenance => "maintenance",
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            PlannedOutageFenceOwner::DesktopShutdown => "desktop-shutdown",
        };
        format!("{owner}:{}", self.generation)
    }
}

#[derive(Default)]
struct RestartDrainState {
    expires_at: Option<tokio::time::Instant>,
    expires_at_unix_ms: Option<u64>,
    token: Option<PlannedOutageFenceToken>,
    committed: bool,
    /// The process is going away. Unlike `committed`, ordinary requests still
    /// finish during the drain; like it, nothing reopens admissions.
    stopping: bool,
}

impl RestartDrainState {
    fn is_final(&self) -> bool {
        self.committed || self.stopping
    }
}

#[derive(Default)]
struct RestartDrain {
    state: tokio::sync::Mutex<RestartDrainState>,
    admissions: AtomicU64,
    next_generation: AtomicU64,
    // Persistent restart-drain diagnostic, not an intake fence. Existing P/R
    // charges and native selectors stay with their original owners; this bit creates
    // or refunds no reservation. Other work may enter while the phase is open
    // and its own resource checks admit it. No timeout, successful unrelated
    // work or response may turn this uncertainty into a drained verdict.
    native_cleanup_uncertainty: AtomicU64,
    unresolved_releases: std::sync::Mutex<HashSet<PlannedOutageFenceToken>>,
    operation_gate: Arc<tokio::sync::Mutex<()>>,
    changed: tokio::sync::Notify,
}

pub struct RestartAdmission {
    drain: Arc<RestartDrain>,
}

impl RestartAdmission {
    pub fn retain_native_cleanup_uncertainty(
        &self,
        reason: plurx_core::process::bounded::OriginalWorkUncertainty,
    ) {
        use plurx_core::process::bounded::OriginalWorkUncertainty;
        let bit = match reason {
            OriginalWorkUncertainty::CollectorDropped => 1,
            OriginalWorkUncertainty::LeaderReapFailed => 2,
            OriginalWorkUncertainty::PipeDrainFailed => 4,
            OriginalWorkUncertainty::RuntimeUnavailable => 8,
        };
        self.drain
            .native_cleanup_uncertainty
            .fetch_or(bit, Ordering::AcqRel);
        self.drain.changed.notify_waiters();
    }
}

impl RestartDrain {
    fn native_cleanup_unknown(&self) -> Option<OwnedWorkUnknown> {
        let reasons = self.native_cleanup_uncertainty.load(Ordering::Acquire);
        (reasons != 0).then_some(OwnedWorkUnknown::NativeCleanupUncertain {
            collector_dropped: reasons & 1 != 0,
            leader_reap_failed: reasons & 2 != 0,
            pipe_drain_failed: reasons & 4 != 0,
            runtime_unavailable: reasons & 8 != 0,
        })
    }
}

impl Drop for RestartAdmission {
    fn drop(&mut self) {
        self.drain.admissions.fetch_sub(1, Ordering::AcqRel);
        self.drain.changed.notify_waiters();
    }
}

/// Monotonic serving authority. `ready` may recover, but a loss generation
/// never does: an admission or commit made under generation N must refuse
/// itself when it observes any generation greater than N, even if a fast
/// loss/recovery was coalesced into one watch notification before that
/// consumer was scheduled. Work that is already running is not an admission:
/// rolling sessions and progressive remuxes survive a loss that recovers
/// within [`SERVING_FENCE_SESSION_GRACE`] (see [`SessionGrace`]), because
/// nothing they hold is published while authority is lost.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServingState {
    pub ready: bool,
    pub loss_generation: u64,
}

/// Cloneable, read-only view of the synchronous authority projection.
/// Publication paths use this directly rather than waiting for the teardown
/// watch consumer to mirror a loss into subsystem-local state.
#[derive(Clone)]
pub struct ServingAuthority {
    word: AuthorityWord,
    #[cfg(target_os = "linux")]
    trial_loss: Arc<tokio::sync::Notify>,
    loss_transitions_pending: Arc<AtomicU64>,
    transition: Arc<tokio::sync::RwLock<()>>,
    restart_drain: Arc<RestartDrain>,
}

/// `ready` and the loss generation in one atomic word: the top bit is
/// `ready`, the low 63 bits the generation. A loss clears `ready` and bumps
/// the generation in one store, so a reader can never pair the new `ready`
/// with the old generation.
#[derive(Clone)]
struct AuthorityWord(Arc<AtomicU64>);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct AuthorityWordValue {
    ready: bool,
    loss_generation: u64,
}

const AUTHORITY_READY_BIT: u64 = 1 << 63;

impl AuthorityWord {
    fn new(initial: ServingState) -> Self {
        Self(Arc::new(AtomicU64::new(
            initial.loss_generation
                | if initial.ready {
                    AUTHORITY_READY_BIT
                } else {
                    0
                },
        )))
    }

    fn load(&self) -> AuthorityWordValue {
        Self::decode(self.0.load(Ordering::Acquire))
    }

    fn decode(raw: u64) -> AuthorityWordValue {
        AuthorityWordValue {
            ready: raw & AUTHORITY_READY_BIT != 0,
            loss_generation: raw & !AUTHORITY_READY_BIT,
        }
    }

    /// Set `ready` to `desired`, bumping the generation when that is a loss.
    /// Returns the value now published, or `None` when `ready` already was
    /// `desired`.
    #[cfg(any(feature = "cluster", test))]
    fn publish(&self, desired: bool) -> Option<AuthorityWordValue> {
        let mut published = None;
        let _ = self
            .0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |raw| {
                let current = Self::decode(raw);
                if current.ready == desired {
                    published = None;
                    return None;
                }
                let next = AuthorityWordValue {
                    ready: desired,
                    loss_generation: if current.ready && !desired {
                        (current.loss_generation + 1) & !AUTHORITY_READY_BIT
                    } else {
                        current.loss_generation
                    },
                };
                published = Some(next);
                Some(next.loss_generation | if desired { AUTHORITY_READY_BIT } else { 0 })
            });
        published
    }
}

/// The generation last held, for a word and pending-loss count read together
/// (see [`ServingAuthority::outage_baseline`]).
fn outage_baseline_of(word: AuthorityWordValue, pending: u64) -> Option<u64> {
    match (word.ready, pending) {
        (true, 0) => None,
        (true, _) => Some(word.loss_generation),
        (false, _) => Some(word.loss_generation.saturating_sub(1)),
    }
}

/// The exact serving generation held by an original distributed trial.
#[cfg(target_os = "linux")]
pub struct TrialServingGeneration {
    authority: ServingAuthority,
    generation: u64,
}

#[cfg(target_os = "linux")]
impl std::fmt::Debug for TrialServingGeneration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrialServingGeneration")
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

#[cfg(target_os = "linux")]
impl TrialServingGeneration {
    pub fn is_current(&self) -> bool {
        self.authority.is_current(self.generation)
    }

    pub async fn lost(&self) {
        loop {
            let changed = self.authority.trial_loss.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if !self.is_current() {
                return;
            }
            changed.await;
        }
    }
}

impl ServingAuthority {
    pub fn always_ready() -> Self {
        Self {
            word: AuthorityWord::new(ServingState {
                ready: true,
                loss_generation: 0,
            }),
            #[cfg(target_os = "linux")]
            trial_loss: Arc::new(tokio::sync::Notify::new()),
            loss_transitions_pending: Arc::new(AtomicU64::new(0)),
            transition: Arc::new(tokio::sync::RwLock::new(())),
            restart_drain: Arc::new(RestartDrain::default()),
        }
    }

    pub async fn try_restart_admission(&self) -> Option<RestartAdmission> {
        let mut state = self.restart_drain.state.lock().await;
        expire_restart_drain(&mut state);
        if state.is_final()
            || state.token.is_some()
            || !self
                .restart_drain
                .unresolved_releases
                .lock()
                .expect("planned-outage release set")
                .is_empty()
        {
            return None;
        }
        self.restart_drain.admissions.fetch_add(1, Ordering::AcqRel);
        Some(RestartAdmission {
            drain: Arc::clone(&self.restart_drain),
        })
    }

    pub fn try_restart_admission_now(&self) -> Option<RestartAdmission> {
        let mut state = self.restart_drain.state.try_lock().ok()?;
        expire_restart_drain(&mut state);
        if state.is_final()
            || state.token.is_some()
            || !self
                .restart_drain
                .unresolved_releases
                .lock()
                .ok()?
                .is_empty()
        {
            return None;
        }
        self.restart_drain.admissions.fetch_add(1, Ordering::AcqRel);
        Some(RestartAdmission {
            drain: Arc::clone(&self.restart_drain),
        })
    }

    // Shared original outage ownership. No metrics/name/path clone is needed
    // to inspect the exact fence or retain its original operation mutex.
    pub async fn current_planned_outage(&self) -> Option<PlannedOutageFenceToken> {
        let mut state = self.restart_drain.state.lock().await;
        expire_restart_drain(&mut state);
        state.token.or_else(|| {
            self.restart_drain
                .unresolved_releases
                .lock()
                .expect("planned-outage release set")
                .iter()
                .copied()
                .max_by_key(|token| token.generation)
        })
    }

    pub async fn planned_outage_is_current(&self, token: PlannedOutageFenceToken) -> bool {
        self.current_planned_outage().await == Some(token)
    }

    /// Same read-only placement observation as ServingFence: preserve its two
    /// original ready/pending loads and original outage. Native uncertainty
    /// holds the original work and restart drain, not unrelated placement.
    /// This does not acquire admission or substitute the generation loop.
    pub async fn accepting_new_media(&self) -> bool {
        self.word.load().ready
            && self.loss_transitions_pending.load(Ordering::Acquire) == 0
            && self.current_planned_outage().await.is_none()
    }

    pub fn try_planned_outage_operation_guard(
        &self,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, &'static str> {
        Arc::clone(&self.restart_drain.operation_gate)
            .try_lock_owned()
            .map_err(|_| "planned-outage operation already in progress")
    }

    pub fn state(&self) -> ServingState {
        let (word, pending) = self.observe();
        ServingState {
            ready: word.ready && pending == 0,
            loss_generation: word.loss_generation,
        }
    }

    /// One coherent read of the authority word and the pending-loss count.
    /// The word carries `ready` and the loss generation together, so the two
    /// can never be seen half-published.
    fn observe(&self) -> (AuthorityWordValue, u64) {
        loop {
            let pending_before = self.loss_transitions_pending.load(Ordering::Acquire);
            let word = self.word.load();
            let pending_after = self.loss_transitions_pending.load(Ordering::Acquire);
            if pending_before == pending_after {
                return (word, pending_after);
            }
        }
    }

    pub fn admit(&self) -> Option<u64> {
        self.admit_or_outage_baseline().ok()
    }

    /// [`Self::admit`], and when it refuses, [`Self::outage_baseline`] from
    /// the same observation, so a refusal always names the generation a
    /// waiter should wait after (a recovery between two separate reads
    /// would otherwise leave it with none).
    pub fn admit_or_outage_baseline(&self) -> Result<u64, u64> {
        let (word, pending) = self.observe();
        match outage_baseline_of(word, pending) {
            None => Ok(word.loss_generation),
            Some(baseline) => Err(baseline),
        }
    }

    /// When `admit` would refuse, the loss generation this node last held
    /// authority under: the generation an outage resolution has to be newer
    /// than before it says anything about the outage happening now. `None`
    /// while authority is held.
    ///
    /// During the pending-loss window `ready` still reads true and the
    /// generation has not moved, so the last held generation is the current
    /// one. Once the loss is published the generation has already moved past
    /// it by one: the two change in one atomic store, so no reader sees the
    /// loss without its generation. Reading it this way means a waiter never
    /// mistakes the previous outage's `Recovered` for this one's.
    pub fn outage_baseline(&self) -> Option<u64> {
        let (word, pending) = self.observe();
        outage_baseline_of(word, pending)
    }

    pub fn is_current(&self, admitted_generation: u64) -> bool {
        !self.state().authority_lost_since(admitted_generation)
    }

    #[cfg(target_os = "linux")]
    pub fn trial_generation(&self, generation: u64) -> Option<TrialServingGeneration> {
        self.is_current(generation).then(|| TrialServingGeneration {
            authority: self.clone(),
            generation,
        })
    }

    /// Serialize an EOF-side mutation before or after the synchronous quorum
    /// loss transition. The returned read guard must be held across the exact
    /// commit; a loss publisher takes the write side before changing either
    /// atomic, so no commit can straddle the authority boundary.
    pub async fn commit_guard_before(
        &self,
        admitted_generation: u64,
        deadline: std::time::Instant,
    ) -> Option<tokio::sync::OwnedRwLockReadGuard<()>> {
        self.commit_guard_or_refusal_before(admitted_generation, deadline)
            .await
            .ok()
    }

    /// [`Self::commit_guard_before`], saying why it refused: a response that
    /// is still only buffered may wait out an authority loss, never a passed
    /// deadline.
    pub async fn commit_guard_or_refusal_before(
        &self,
        admitted_generation: u64,
        deadline: std::time::Instant,
    ) -> Result<tokio::sync::OwnedRwLockReadGuard<()>, CommitGuardRefusal> {
        let guard = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            Arc::clone(&self.transition).read_owned(),
        )
        .await
        .map_err(|_| CommitGuardRefusal::DeadlinePassed)?;
        if self.is_current(admitted_generation) {
            Ok(guard)
        } else {
            Err(CommitGuardRefusal::AuthorityLost)
        }
    }
}

/// Why [`ServingAuthority::commit_guard_before`] refused a commit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommitGuardRefusal {
    /// Serving authority was lost since the admission (the generation moved,
    /// or the node is fenced now).
    AuthorityLost,
    /// The commit's deadline passed before the transition lock was free.
    DeadlinePassed,
}

/// How the running-work owner's handling of one outage stands, as
/// `TranscodeManager::serving_fence_loop` publishes it. HTTP only reads this:
/// it never spends or resets the outage budget itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OutageResolution {
    /// The serving loss generation this resolution describes: the one the
    /// loss was observed at for `Pending`, and the one current when it ended
    /// for `Recovered` and `Expired`.
    pub loss_generation: u64,
    pub state: OutageState,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutageState {
    /// The owner is waiting, at most until `expires_at`, for authority.
    Pending { expires_at: tokio::time::Instant },
    /// Authority came back inside the grace; running work was kept.
    Recovered,
    /// The grace ran out (or the fence closed); running work was ended.
    Expired,
}

impl OutageResolution {
    /// Nothing has been lost yet.
    pub fn initial() -> Self {
        Self {
            loss_generation: 0,
            state: OutageState::Recovered,
        }
    }
}

/// What a read-only waiter on an [`OutageResolution`] learned.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutageWait {
    /// The outage after `baseline` was resolved with authority back.
    Recovered,
    /// It ended with the grace spent, or the owner is gone.
    Expired,
    /// The waiter's own deadline, or the outage's `expires_at`, came first.
    TimedOut,
}

/// Wait, read-only, until the outage after loss generation `baseline` is
/// resolved, or `deadline` (bounded further by the outage's own
/// `expires_at`) passes. A resolution counts only when it is newer than
/// `baseline` and no longer pending, so the previous outage's `Recovered`
/// never answers for this one.
pub async fn wait_for_outage_resolution(
    resolutions: &mut tokio::sync::watch::Receiver<OutageResolution>,
    baseline: u64,
    deadline: tokio::time::Instant,
) -> OutageWait {
    loop {
        let resolution = *resolutions.borrow_and_update();
        let mut until = deadline;
        if resolution.loss_generation > baseline {
            match resolution.state {
                OutageState::Recovered => return OutageWait::Recovered,
                OutageState::Expired => return OutageWait::Expired,
                OutageState::Pending { expires_at } => until = until.min(expires_at),
            }
        }
        match tokio::time::timeout_at(until, resolutions.changed()).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return OutageWait::Expired,
            Err(_) => return OutageWait::TimedOut,
        }
    }
}

impl ServingState {
    pub fn authority_lost_since(self, admitted_generation: u64) -> bool {
        !self.ready || self.loss_generation != admitted_generation
    }
}

/// How long running media work outlives a loss of serving authority, summed
/// over one outage, before it is ended. Elections and one-second leader
/// stalls recover well inside it (234 ms and 1.7 s on 2026-10-04). It also
/// stays inside the window in which a rolling session's twelve-second
/// replicated lease can still be renewed (a renewal needs four seconds left,
/// and the last one is at most a tick and a renewal deadline old), so a loss
/// longer than this would end that session through the lease loop anyway.
///
/// One policy for every owner of running work: the rolling-session registry
/// (`TranscodeManager::serving_fence_loop`) and each progressive remux owner
/// (`http::stream`) resolve a loss through [`SessionGrace`] against this one
/// bound. New admissions and commits never get it; they refuse a stale
/// generation exactly as before.
// Real-media qualification exercises the same 2468 ms outage and five-second
// boundary as production; an accelerated test-only budget would retire it.
pub const SERVING_FENCE_SESSION_GRACE: Duration =
    plurx_core::cluster::timing::serving::SERVING_FENCE_SESSION_GRACE;

/// How one loss of serving authority ended for an owner of running work.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LossOutcome {
    /// Authority came back inside what was left of the grace. The owner keeps
    /// its work and adopts the generation that is current now.
    Recovered {
        /// How long this loss lasted.
        outage: Duration,
        /// The outage budget spent so far, this loss included.
        budget_spent: Duration,
        /// The loss generation current in the observation that saw authority
        /// ready. A loss published after that observation is a new outage,
        /// so a recovery is only ever reported under this generation, never
        /// under whatever the watch holds by the time the owner reads it.
        generation: u64,
    },
    /// The grace ran out first. The owner ends its work.
    Expired,
    /// The fence is gone (shutdown). The owner ends its work.
    Closed,
}

/// One owner's outage budget against [`SERVING_FENCE_SESSION_GRACE`].
///
/// The grace is a budget for one outage, not per loss: losses that follow
/// each other within a grace of the last recovery spend the same budget, so a
/// quorum that keeps flapping cannot keep work alive forever. A node that has
/// truly lost authority therefore ends every owner's work within one grace of
/// the loss.
///
/// The owner calls [`SessionGrace::resolve_loss`] from its own loop when it
/// observes `authority_lost_since(generation)`; the bounded wait runs on that
/// owner's task, so no separate timer task or watchdog exists for it.
///
/// A loss and recovery that reach the owner as one notification (only the
/// generation moved) spend no budget: authority was held when the owner
/// looked, and nothing was published in between because every publication
/// checks the fence itself.
#[derive(Debug, Default)]
pub struct SessionGrace {
    outage_spent: Duration,
    last_recovered_at: Option<tokio::time::Instant>,
}

impl SessionGrace {
    /// Wait, at most for what is left of this outage's grace, for `serving`
    /// to report ready again. Returns at once when it already does (a loss and
    /// recovery that were coalesced into one notification).
    ///
    /// Not cancel-safe with respect to the budget: an owner must not race it
    /// against anything that would drop the wait and then call it again for
    /// the same loss. Racing it against the owner's own cancellation, which
    /// ends the owner, is fine.
    pub async fn resolve_loss(
        &mut self,
        serving: &mut tokio::sync::watch::Receiver<ServingState>,
    ) -> LossOutcome {
        self.resolve_loss_from(serving, tokio::time::Instant::now())
            .await
    }

    /// When a loss observed at `lost_at` runs out of grace: `lost_at` plus
    /// what is left of this outage's budget. A loss that starts a grace or
    /// more after the last recovery starts a fresh budget. This is the bound
    /// [`Self::resolve_loss_from`] waits to, computed the same way, so an
    /// observer told this deadline is told the one the owner enforces.
    pub fn deadline_for_loss(&self, lost_at: tokio::time::Instant) -> tokio::time::Instant {
        lost_at + SERVING_FENCE_SESSION_GRACE.saturating_sub(self.spent_at(lost_at))
    }

    fn spent_at(&self, lost_at: tokio::time::Instant) -> Duration {
        if self.last_recovered_at.is_some_and(|recovered| {
            lost_at.saturating_duration_since(recovered) >= SERVING_FENCE_SESSION_GRACE
        }) {
            Duration::ZERO
        } else {
            self.outage_spent
        }
    }

    /// [`Self::resolve_loss`] for a loss observed at `lost_at`, so an owner
    /// that publishes [`Self::deadline_for_loss`] first waits to exactly that
    /// deadline.
    pub async fn resolve_loss_from(
        &mut self,
        serving: &mut tokio::sync::watch::Receiver<ServingState>,
        lost_at: tokio::time::Instant,
    ) -> LossOutcome {
        let deadline = self.deadline_for_loss(lost_at);
        self.outage_spent = self.spent_at(lost_at);
        // `Some(Some(generation))`: authority came back inside the grace,
        // under `generation`; `Some(None)`: the grace ran out; `None`: the
        // fence is gone.
        let observed = *serving.borrow_and_update();
        let recovered = if observed.ready {
            Some(Some(observed.loss_generation))
        } else {
            tokio::time::timeout_at(deadline, async {
                loop {
                    if serving.changed().await.is_err() {
                        return None;
                    }
                    let observed = *serving.borrow_and_update();
                    if observed.ready {
                        return Some(Some(observed.loss_generation));
                    }
                }
            })
            .await
            .unwrap_or(Some(None))
        };
        self.settle(lost_at, recovered)
    }

    /// [`Self::resolve_loss_from`] for an outage the fence does not publish:
    /// this owner's own proof is unknown while the node may still hold
    /// authority (a quorum read timed out or erred). `recovery` resolves
    /// with the loss generation under which the proof became known again,
    /// or `None` when the fence is gone. The span spends the same budget as
    /// a published loss, so flapping between the two kinds of outage is
    /// still one outage.
    pub async fn resolve_from(
        &mut self,
        lost_at: tokio::time::Instant,
        recovery: impl std::future::Future<Output = Option<u64>>,
    ) -> LossOutcome {
        let deadline = self.deadline_for_loss(lost_at);
        self.outage_spent = self.spent_at(lost_at);
        let recovered = match tokio::time::timeout_at(deadline, recovery).await {
            Ok(Some(generation)) => Some(Some(generation)),
            Ok(None) => None,
            Err(_) => Some(None),
        };
        self.settle(lost_at, recovered)
    }

    fn settle(
        &mut self,
        lost_at: tokio::time::Instant,
        recovered: Option<Option<u64>>,
    ) -> LossOutcome {
        match recovered {
            Some(Some(generation)) => {
                let outage = lost_at.elapsed();
                self.outage_spent = self.outage_spent.saturating_add(outage);
                self.last_recovered_at = Some(tokio::time::Instant::now());
                LossOutcome::Recovered {
                    outage,
                    budget_spent: self.outage_spent,
                    generation,
                }
            }
            Some(None) => {
                self.outage_spent = Duration::ZERO;
                self.last_recovered_at = None;
                LossOutcome::Expired
            }
            None => LossOutcome::Closed,
        }
    }
}

/// How an owner's unknown proof resolved.
#[derive(Debug, Eq, PartialEq)]
pub enum SpanOutcome<T> {
    /// A definite observation, read while this node held authority under one
    /// unchanged loss generation.
    Known(T),
    /// The grace ran out with the proof still unknown. The owner ends its
    /// work as an outage, not as a revocation.
    Expired,
    /// The fence is gone (shutdown).
    Closed,
}

/// An owner of running work whose authority is its own replicated proof
/// (a grant, a delivery binding) rather than the fence alone. An unreadable
/// proof is an outage of this node, resolved through the same
/// [`SessionGrace`] budget as a published loss; only a definite observation
/// ends the span. Holding one span per owner shares the budget across every
/// unknown and published outage that owner sees.
#[derive(Debug, Default)]
pub struct UnknownSpan {
    grace: SessionGrace,
}

impl UnknownSpan {
    /// Re-observe with `look` every `every` until an observation that
    /// `unknown` rejects arrives while the fence is ready under one loss
    /// generation for the whole read, or the grace runs out. Not cancel-safe
    /// with respect to the budget, as [`SessionGrace::resolve_loss`].
    pub async fn resolve<T, Look, Read>(
        &mut self,
        serving: &mut tokio::sync::watch::Receiver<ServingState>,
        lost_at: tokio::time::Instant,
        every: Duration,
        mut look: Look,
        unknown: impl Fn(&T) -> bool,
    ) -> SpanOutcome<T>
    where
        Look: FnMut() -> Read,
        Read: std::future::Future<Output = T>,
    {
        let mut known = None;
        let outcome = self
            .grace
            .resolve_from(lost_at, async {
                loop {
                    let before = *serving.borrow_and_update();
                    if !before.ready {
                        if serving.changed().await.is_err() {
                            return None;
                        }
                        continue;
                    }
                    let observed = look().await;
                    let after = *serving.borrow();
                    if after.ready
                        && after.loss_generation == before.loss_generation
                        && !unknown(&observed)
                    {
                        known = Some(observed);
                        return Some(after.loss_generation);
                    }
                    tokio::time::sleep(every).await;
                }
            })
            .await;
        match (outcome, known) {
            (LossOutcome::Recovered { .. }, Some(observed)) => SpanOutcome::Known(observed),
            (LossOutcome::Closed, _) => SpanOutcome::Closed,
            _ => SpanOutcome::Expired,
        }
    }
}

/// Storage-independent HTTP behavior shared by the daemon router and the
/// separate-process partition proof. A response here is final; `None` means
/// the request may continue to its ordinary handler.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServingHttpPolicy {
    pub status: u16,
    pub content_type: &'static str,
    pub body: &'static str,
    pub retry_after: bool,
    /// The typed `code` in `body`, when it carries one.
    pub code: Option<&'static str>,
}

/// Passive lateness of the existing serving monitor's sleep wake.
#[derive(Clone, Debug, Default)]
pub struct MonitorWakeObservation {
    #[cfg(feature = "cluster")]
    pub instance: u64,
    pub samples: u64,
    pub total: std::time::Duration,
    pub maximum: std::time::Duration,
    pub last: std::time::Duration,
}
impl MonitorWakeObservation {
    fn new() -> Self {
        #[cfg(feature = "cluster")]
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            #[cfg(feature = "cluster")]
            instance: NEXT.fetch_add(1, Ordering::Relaxed),
            ..Self::default()
        }
    }
    fn record(&mut self, late: std::time::Duration) {
        self.samples = self.samples.saturating_add(1);
        self.total = self.total.saturating_add(late);
        self.maximum = self.maximum.max(late);
        self.last = late;
    }
}

#[derive(Clone)]
pub struct ServingFence {
    monitor_wake: Arc<StdMutex<MonitorWakeObservation>>,
    #[cfg(feature = "cluster")]
    metrics: Option<PassiveRaftMetrics>,
    quorum_managed: Arc<AtomicBool>,
    word: AuthorityWord,
    #[cfg(target_os = "linux")]
    trial_loss: Arc<tokio::sync::Notify>,
    loss_transitions_pending: Arc<AtomicU64>,
    transition: Arc<tokio::sync::RwLock<()>>,
    state: tokio::sync::watch::Sender<ServingState>,
    restart_drain: Arc<RestartDrain>,
    /// The proof this node is currently serving under, captured while it was
    /// eligible. Only ever read as a fallback, and only ever holds a proof
    /// this node genuinely earned — see `refresh`.
    ///
    /// A `std::sync::Mutex` rather than an atomic because the value is a small
    /// record, and rather than a `tokio` one because the only holder is the
    /// 25 ms poller and nothing awaits inside it.
    #[cfg(feature = "cluster")]
    retained_proof: Arc<StdMutex<Option<ServingProof>>>,
}

impl ServingFence {
    /// A standalone node's fence: no quorum to manage, so authority is held
    /// from the start and never lapses, while the restart, maintenance and
    /// desktop drains stay live. This is the fence an unreplicated store's
    /// metrics produced before the facade had a standalone backend.
    pub fn local() -> Self {
        Self::initial(false)
    }

    #[cfg(feature = "cluster")]
    pub fn new(metrics: PassiveRaftMetrics) -> Self {
        let quorum_managed = metrics.snapshot().watermark_source;
        Self {
            metrics: Some(metrics),
            ..Self::initial(quorum_managed)
        }
    }

    fn initial(quorum_managed: bool) -> Self {
        let ready = !quorum_managed;
        let initial = ServingState {
            ready,
            // A node that starts without authority is in its first outage.
            // Counting it as one gives it a generation newer than the one a
            // waiter measures from (`outage_baseline`), so its resolution
            // releases requests held since the start.
            loss_generation: u64::from(!ready),
        };
        let (state, _) = tokio::sync::watch::channel(initial);
        let transition = Arc::new(tokio::sync::RwLock::new(()));
        Self {
            #[cfg(feature = "cluster")]
            metrics: None,
            quorum_managed: Arc::new(AtomicBool::new(quorum_managed)),
            word: AuthorityWord::new(initial),
            #[cfg(target_os = "linux")]
            trial_loss: Arc::new(tokio::sync::Notify::new()),
            loss_transitions_pending: Arc::new(AtomicU64::new(0)),
            transition,
            state,
            restart_drain: Arc::new(RestartDrain::default()),
            #[cfg(feature = "cluster")]
            retained_proof: Arc::new(StdMutex::new(None)),
            monitor_wake: Arc::new(StdMutex::new(MonitorWakeObservation::new())),
        }
    }

    pub fn is_quorum_managed(&self) -> bool {
        self.quorum_managed.load(Ordering::Acquire)
    }

    pub fn is_ready(&self) -> bool {
        self.word.load().ready && self.loss_transitions_pending.load(Ordering::Acquire) == 0
    }

    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<ServingState> {
        self.state.subscribe()
    }

    /// The epoch an advisory answer is read under: the loss generation, which
    /// advances on every published loss, while the fence is ready with no
    /// loss pending; `None` otherwise, so nothing read then is kept.
    #[cfg(feature = "cluster")]
    pub fn advisory_epoch(&self) -> Option<u64> {
        // The same coherent read the authority projection's `observe` makes.
        loop {
            let pending_before = self.loss_transitions_pending.load(Ordering::Acquire);
            let word = self.word.load();
            let pending_after = self.loss_transitions_pending.load(Ordering::Acquire);
            if pending_before == pending_after {
                return (word.ready && pending_after == 0).then_some(word.loss_generation);
            }
        }
    }

    /// A fence that starts as a quorum-managed node does: without authority.
    #[cfg(any(test, feature = "test-support"))]
    pub fn starting_without_authority_for_test() -> Self {
        Self::initial(true)
    }

    pub fn authority(&self) -> ServingAuthority {
        ServingAuthority {
            word: self.word.clone(),
            #[cfg(target_os = "linux")]
            trial_loss: Arc::clone(&self.trial_loss),
            loss_transitions_pending: Arc::clone(&self.loss_transitions_pending),
            transition: Arc::clone(&self.transition),
            restart_drain: Arc::clone(&self.restart_drain),
        }
    }

    pub fn requires_authority(path: &str) -> bool {
        path.starts_with("/jellyfin")
            || path.contains("/files/")
            || path.contains("/hls/")
            || path.ends_with("/stream.mp4")
            || path.ends_with("/offline-packages")
            || path.contains("/offline/packages/")
            || path.contains("/offline/media/")
            || path.ends_with("/direct")
            || path.starts_with("/library/parts/")
            || path.ends_with("/content")
            || path.ends_with("/publication")
            || path.contains("/publication/")
            || path.contains("/subs/")
            || path.contains("/overlay")
            || path.contains("/images/")
            || path.ends_with("/photo")
            || path.starts_with("/library/metadata/")
            || path == "/photo/:/transcode"
            || path.ends_with("/live-tv/channels")
            // The guide is a read of owner state exactly as the lineup is, and
            // an ingress that has lost serving authority must not answer it
            // from a memory it can no longer refresh. It admits no media work,
            // which is why it is here and not in `starts_mutable_media`.
            || path.ends_with("/live-tv/guide")
            // A refresh reaches out to the tuner or to the XMLTV host on the
            // owner's behalf. An owner that has lost serving authority must
            // not do that work: `owner_node_id == node_id` still holds while
            // authority is gone, so the handler's own owner check is not the
            // fence this needs.
            || path.ends_with("/live-tv/guide/refresh")
            // `/live-tv/guide/readiness` is deliberately absent. It reads
            // saved configuration and contacts nothing, exactly as `/settings`
            // does, and it is advisory: an operator diagnosing why an ingress
            // is not serving is precisely who needs it to still answer.
            || path == "/_internal/v1/live-tv/snapshot"
            || path == "/_internal/v1/live-tv/guide"
    }

    /// Routes whose successful handler may admit new process-local media
    /// work. Existing segment/control requests intentionally remain outside
    /// this set so a preparation drains rather than interrupts them.
    pub fn starts_mutable_media(method: &str, path: &str) -> bool {
        (method == "POST"
            && (path.ends_with("/hls/sessions")
                // The continuous family create spawns the same session work
                // through the same create path, so it drains the same way.
                || path.ends_with("/hls/continuous-sessions")
                || path.ends_with("/offline-packages")
                || path.ends_with("/publication")
                || (path.contains("/live-tv/channels/") && path.ends_with("/sessions"))
                || (path.contains("/library-channels/") && path.ends_with("/sessions"))
                || path == "/_internal/v1/live-tv/start"
                || path == "/_internal/v1/live-tv/activate"))
            || (method == "GET"
                && (path.ends_with("/hls/start")
                    || path.ends_with("/stream.mp4")
                    || path.ends_with("/direct")
                    || path.starts_with("/library/parts/")
                    || path == "/photo/:/transcode"))
    }

    /// Native shutdown accounts for every HTTP body (including proxy and
    /// internal relay paths) before its handler runs. Legacy rolling drains
    /// retain their existing read/control policy; only a desktop owner rejects
    /// all new ordinary HTTP work while preparing an exact process shutdown.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn try_desktop_http_admission(&self) -> Option<RestartAdmission> {
        let mut state = self.restart_drain.state.lock().await;
        expire_restart_drain(&mut state);
        if state.committed
            || state
                .token
                .is_some_and(|token| token.owner == PlannedOutageFenceOwner::DesktopShutdown)
            || self
                .restart_drain
                .unresolved_releases
                .lock()
                .expect("planned-outage release set")
                .iter()
                .any(|token| token.owner == PlannedOutageFenceOwner::DesktopShutdown)
        {
            return None;
        }
        self.restart_drain.admissions.fetch_add(1, Ordering::AcqRel);
        Some(RestartAdmission {
            drain: Arc::clone(&self.restart_drain),
        })
    }

    /// Linearize one new admission against restart preparation.
    pub async fn try_restart_admission(&self) -> Option<RestartAdmission> {
        let mut state = self.restart_drain.state.lock().await;
        expire_restart_drain(&mut state);
        if state.is_final()
            || state.expires_at.is_some()
            || !self
                .restart_drain
                .unresolved_releases
                .lock()
                .expect("planned-outage release set")
                .is_empty()
        {
            return None;
        }
        self.restart_drain.admissions.fetch_add(1, Ordering::AcqRel);
        Some(RestartAdmission {
            drain: Arc::clone(&self.restart_drain),
        })
    }

    /// The exact planned outage currently fencing new media, if its bounded
    /// owner is still live. Existing playback control uses this as relocation
    /// intent; it never treats a quorum-authority loss as a planned handoff.
    pub async fn current_planned_outage(&self) -> Option<PlannedOutageFenceToken> {
        self.authority().current_planned_outage().await
    }

    pub async fn planned_outage_is_current(&self, token: PlannedOutageFenceToken) -> bool {
        self.authority().planned_outage_is_current(token).await
    }

    /// Read-only placement predicate. Unlike `try_restart_admission`, it does
    /// not hold an admission open; the eventual start/prime endpoint acquires
    /// that real guard again before allocating anything.
    pub async fn accepting_new_media(&self) -> bool {
        self.authority().accepting_new_media().await
    }

    /// [`Self::accepting_new_media`], waiting out a loss of quorum authority
    /// until `deadline`. For work only this node can do: most losses last under
    /// a second, and turning it away meanwhile refuses the viewer for good.
    /// Nothing is admitted while the authority is gone. A planned outage already
    /// begun is not waited for: it ends with this node going away.
    pub async fn accepting_new_media_before(&self, deadline: tokio::time::Instant) -> bool {
        // Subscribed before the first look, so no recovery falls in between.
        let mut serving = self.subscribe();
        loop {
            if self.accepting_new_media().await {
                return true;
            }
            if self.current_planned_outage().await.is_some() {
                return false;
            }
            match tokio::time::timeout_at(deadline, serving.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) | Err(_) => return false,
            }
        }
    }

    /// Admit one direct prepare/cancel handler without queuing request futures.
    /// Once accepted, its detached owner retains this guard until every
    /// replicated and local outcome is definitive.
    pub fn try_planned_outage_operation_guard(
        &self,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, &'static str> {
        self.authority().try_planned_outage_operation_guard()
    }

    /// Cleanup created by an already-admitted owner may wait behind that one
    /// owner. External requests use the fail-fast acquire above, so this queue
    /// has at most the cleanup belonging to the accepted operation.
    pub async fn planned_outage_cleanup_guard(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.restart_drain.operation_gate)
            .lock_owned()
            .await
    }

    /// Fence new local work only until the already-committed replicated lease
    /// expires. The returned generation is the only authority that may retain
    /// or cancel this exact local fence.
    pub async fn begin_restart_preparation_until(
        &self,
        expires_at_unix_ms: u64,
    ) -> Option<PlannedOutageFenceToken> {
        self.begin_planned_outage_preparation_until(
            expires_at_unix_ms,
            PlannedOutageFenceOwner::Restart,
        )
        .await
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn begin_desktop_preparation_until(
        &self,
        expires_at_unix_ms: u64,
    ) -> Option<PlannedOutageFenceToken> {
        self.begin_planned_outage_preparation_until(
            expires_at_unix_ms,
            PlannedOutageFenceOwner::DesktopShutdown,
        )
        .await
    }

    /// The same mutex linearizes all admissions, expiry, cancellation and commit.
    /// A committed owner is deliberately not represented by a far-future timer.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub async fn commit_desktop_shutdown(
        &self,
        token: PlannedOutageFenceToken,
        active_sessions: usize,
    ) -> bool {
        // Serialize this final ready observation with authority publication,
        // as publication commits elsewhere do. A fresh preflight is not
        // permission to commit after an intervening local quorum loss.
        let _authority = self.transition.read().await;
        if !self.is_ready() {
            return false;
        }
        let mut state = self.restart_drain.state.lock().await;
        expire_restart_drain(&mut state);
        if self.restart_drain.native_cleanup_unknown().is_some()
            || state.committed
            || state.token != Some(token)
            || token.owner != PlannedOutageFenceOwner::DesktopShutdown
            || active_sessions != 0
            || self.restart_drain.admissions.load(Ordering::Acquire) != 0
        {
            return false;
        }
        state.committed = true;
        state.expires_at = None;
        state.expires_at_unix_ms = None;
        true
    }

    pub async fn begin_maintenance_preparation_until(
        &self,
        expires_at_unix_ms: u64,
    ) -> Option<PlannedOutageFenceToken> {
        self.begin_planned_outage_preparation_until(
            expires_at_unix_ms,
            PlannedOutageFenceOwner::Maintenance,
        )
        .await
    }

    async fn begin_planned_outage_preparation_until(
        &self,
        expires_at_unix_ms: u64,
        owner: PlannedOutageFenceOwner,
    ) -> Option<PlannedOutageFenceToken> {
        let mut state = self.restart_drain.state.lock().await;
        expire_restart_drain(&mut state);
        if !self
            .restart_drain
            .unresolved_releases
            .lock()
            .expect("planned-outage release set")
            .is_empty()
            || state.is_final()
            || state.expires_at.is_some()
        {
            return None;
        }
        let now_unix_ms = unix_ms();
        let Some(remaining_ms) = expires_at_unix_ms.checked_sub(now_unix_ms) else {
            state.expires_at = None;
            state.expires_at_unix_ms = None;
            state.token = None;
            return None;
        };
        if remaining_ms == 0 {
            state.expires_at = None;
            state.expires_at_unix_ms = None;
            state.token = None;
            return None;
        }
        let generation = self
            .restart_drain
            .next_generation
            .fetch_add(1, Ordering::AcqRel)
            .checked_add(1)
            .expect("planned-outage fence generation exhausted");
        let token = PlannedOutageFenceToken { owner, generation };
        let now = tokio::time::Instant::now();
        state.expires_at = Some(now + Duration::from_millis(remaining_ms));
        state.expires_at_unix_ms = Some(expires_at_unix_ms);
        state.token = Some(token);
        Some(token)
    }

    /// Keep admissions closed while an exact replicated release has no
    /// definitive response. This synchronous latch is safe to set from a
    /// guard's `Drop` before its asynchronous cleanup task can be scheduled.
    /// Only a confirmed exact release clears it.
    pub fn retain_planned_outage_preparation_until_cancelled(
        &self,
        token: PlannedOutageFenceToken,
    ) {
        self.restart_drain
            .unresolved_releases
            .lock()
            .expect("planned-outage release set")
            .insert(token);
        self.restart_drain.changed.notify_waiters();
    }

    /// A stopping process admits nothing again, however long its drain takes:
    /// no timer, cancellation or release reopens it, or a second voter could be
    /// cleared to restart while this one is still going down.
    pub async fn fence_until_exit(&self) {
        let mut state = self.restart_drain.state.lock().await;
        expire_restart_drain(&mut state);
        if state.token.is_none() {
            state.token = Some(PlannedOutageFenceToken {
                owner: PlannedOutageFenceOwner::Restart,
                generation: self
                    .restart_drain
                    .next_generation
                    .fetch_add(1, Ordering::AcqRel)
                    .checked_add(1)
                    .expect("planned-outage fence generation exhausted"),
            });
        }
        state.expires_at = None;
        state.expires_at_unix_ms = None;
        state.stopping = true;
        self.restart_drain.changed.notify_waiters();
    }

    /// Own the direct restart-cancellation request independently of the exact
    /// preparation it observed. The operation gate prevents a successor from
    /// beginning before this token is resolved.
    pub fn retain_restart_cancellation(&self) -> PlannedOutageFenceToken {
        let generation = self
            .restart_drain
            .next_generation
            .fetch_add(1, Ordering::AcqRel)
            .checked_add(1)
            .expect("planned-outage fence generation exhausted");
        let token = PlannedOutageFenceToken {
            owner: PlannedOutageFenceOwner::Restart,
            generation,
        };
        self.retain_planned_outage_preparation_until_cancelled(token);
        token
    }

    /// A definitive replicated response ends only this attempt's ambiguity.
    /// The timed fence remains until its exact owner cancels it or it expires.
    pub fn resolve_planned_outage_release(&self, token: PlannedOutageFenceToken) {
        self.restart_drain
            .unresolved_releases
            .lock()
            .expect("planned-outage release set")
            .remove(&token);
        self.restart_drain.changed.notify_waiters();
    }

    /// A definitive current-operation cancellation supersedes every exact
    /// cleanup generation for that owner. Callers hold the operation gate, so
    /// no successor of the same owner can be admitted while this set is
    /// drained. Tokens belonging to the other planned-outage lifecycle remain
    /// authoritative.
    fn resolve_planned_outage_owner_releases(&self, owner: PlannedOutageFenceOwner) {
        self.restart_drain
            .unresolved_releases
            .lock()
            .expect("planned-outage release set")
            .retain(|token| token.owner != owner);
        self.restart_drain.changed.notify_waiters();
    }

    /// Wait until every admission that won before this exact drain flag has
    /// either failed or published its owned-work lifetime. The wait cannot
    /// outlive that fence or process shutdown, so a stuck handler cannot own
    /// the serialized planned-outage lane forever.
    pub async fn wait_for_restart_admissions_until(
        &self,
        token: PlannedOutageFenceToken,
        shutdown: &tokio_util::sync::CancellationToken,
    ) -> bool {
        loop {
            let expires_at = {
                let mut state = self.restart_drain.state.lock().await;
                expire_restart_drain(&mut state);
                if state.token != Some(token) {
                    return false;
                }
                let Some(expires_at) = state.expires_at else {
                    return false;
                };
                expires_at
            };
            if self.restart_drain.admissions.load(Ordering::Acquire) == 0 {
                return true;
            }
            let wake_at = expires_at.min(tokio::time::Instant::now() + SERVING_FENCE_POLL);
            tokio::select! {
                () = shutdown.cancelled() => return false,
                () = tokio::time::sleep_until(wake_at) => {}
            }
        }
    }

    pub async fn cancel_planned_outage_preparation(
        &self,
        token: PlannedOutageFenceToken,
        active_sessions: usize,
    ) -> RestartDrainStatus {
        let mut state = self.restart_drain.state.lock().await;
        if !state.is_final() && state.token == Some(token) {
            state.expires_at = None;
            state.expires_at_unix_ms = None;
            state.token = None;
        }
        self.resolve_planned_outage_release(token);
        self.restart_drain.changed.notify_waiters();
        restart_drain_status(&self.restart_drain, &state, active_sessions)
    }

    /// Complete the direct "cancel current restart" operation. This is the
    /// only owner allowed to clear a non-exact restart generation, and callers
    /// hold `planned_outage_operation_guard` across the complete operation so
    /// a successor cannot appear between replicated deletion and this step.
    pub async fn cancel_current_restart_preparation(
        &self,
        cancellation: PlannedOutageFenceToken,
        active_sessions: usize,
    ) -> RestartDrainStatus {
        debug_assert_eq!(cancellation.owner, PlannedOutageFenceOwner::Restart);
        let mut state = self.restart_drain.state.lock().await;
        let restart = state
            .token
            .filter(|token| token.owner == PlannedOutageFenceOwner::Restart);
        if restart.is_some() && !state.is_final() {
            state.expires_at = None;
            state.expires_at_unix_ms = None;
            state.token = None;
        }
        // A detached exact cleanup may not have acquired the operation gate
        // yet, and an expired timed fence no longer retains its token in
        // `state`. This definitive current-claim cancellation makes every
        // restart cleanup generation redundant, including the cancellation
        // token itself, without disturbing maintenance ownership.
        self.resolve_planned_outage_owner_releases(PlannedOutageFenceOwner::Restart);
        self.restart_drain.changed.notify_waiters();
        restart_drain_status(&self.restart_drain, &state, active_sessions)
    }

    /// Clear the durable maintenance row's local timed owner after the target
    /// has proved it is safe to resume. The caller holds the operation gate,
    /// so this cannot race a new local preparation.
    pub async fn cancel_current_maintenance_preparation(
        &self,
        active_sessions: usize,
    ) -> RestartDrainStatus {
        let mut state = self.restart_drain.state.lock().await;
        let maintenance = state
            .token
            .filter(|token| token.owner == PlannedOutageFenceOwner::Maintenance);
        if maintenance.is_some() {
            state.expires_at = None;
            state.expires_at_unix_ms = None;
            state.token = None;
        }
        // The durable maintenance exit is definitive even when the local
        // timer already discarded its exact identity. Resolve every older
        // maintenance cleanup generation while preserving restart ownership.
        self.resolve_planned_outage_owner_releases(PlannedOutageFenceOwner::Maintenance);
        self.restart_drain.changed.notify_waiters();
        restart_drain_status(&self.restart_drain, &state, active_sessions)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn restart_drain_status(&self, active_sessions: usize) -> RestartDrainStatus {
        let mut state = self.restart_drain.state.lock().await;
        expire_restart_drain(&mut state);
        restart_drain_status(&self.restart_drain, &state, active_sessions)
    }

    /// Lock order: admission state -> public session maps -> bounded original
    /// registries/ledger. The callback sends no actor requests and performs no
    /// Store I/O. Admission Drop is atomic and never needs this mutex. When an
    /// admission is in flight, do not await inventory under this lock.
    pub async fn restart_drain_status_with_owned_work<F, Fut>(
        &self,
        observed_public_sessions: usize,
        snapshot: F,
    ) -> (usize, OwnedWorkInventory, RestartDrainStatus)
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = (usize, OwnedWorkInventory)>,
    {
        let mut state = self.restart_drain.state.lock().await;
        expire_restart_drain(&mut state);
        if let Some(reason) = self.restart_drain.native_cleanup_unknown() {
            let mut status =
                restart_drain_status(&self.restart_drain, &state, observed_public_sessions);
            status.drained = false;
            return (
                observed_public_sessions,
                OwnedWorkInventory::Unknown { reason },
                status,
            );
        }
        if self.restart_drain.admissions.load(Ordering::Acquire) != 0 {
            let mut status =
                restart_drain_status(&self.restart_drain, &state, observed_public_sessions);
            status.drained = false;
            return (
                observed_public_sessions,
                OwnedWorkInventory::Unknown {
                    reason: OwnedWorkUnknown::AdmissionsInFlight,
                },
                status,
            );
        }
        // This is a bounded map read, not a wait for physical work to finish.
        let (sessions, inventory) =
            match tokio::time::timeout(Duration::from_millis(100), snapshot()).await {
                Ok(snapshot) => snapshot,
                Err(_) => (
                    observed_public_sessions,
                    OwnedWorkInventory::Unknown {
                        reason: OwnedWorkUnknown::InventoryBusy,
                    },
                ),
            };
        // A timed fence may expire during sampling; an expired fence can never
        // yield reboot commands from an earlier empty snapshot.
        expire_restart_drain(&mut state);
        let inventory = self
            .restart_drain
            .native_cleanup_unknown()
            .map(|reason| OwnedWorkInventory::Unknown { reason })
            .unwrap_or(inventory);
        let mut status = restart_drain_status(&self.restart_drain, &state, sessions);
        status.drained &= inventory.is_empty();
        (sessions, inventory, status)
    }

    pub fn http_policy(&self, path: &str) -> Option<ServingHttpPolicy> {
        match path {
            "/healthz" => Some(ServingHttpPolicy {
                status: 200,
                content_type: "text/plain",
                body: "ok\n",
                retry_after: false,
                code: None,
            }),
            "/readyz" if self.is_ready() => Some(ServingHttpPolicy {
                status: 200,
                content_type: "text/plain",
                body: "ready\n",
                retry_after: false,
                code: None,
            }),
            "/readyz" => Some(ServingHttpPolicy {
                status: 503,
                content_type: "text/plain",
                body: "quorum unavailable\n",
                retry_after: false,
                code: None,
            }),
            path if Self::requires_authority(path) && !self.is_ready() => Some(ServingHttpPolicy {
                status: 503,
                content_type: "application/json",
                body: SERVING_FENCED_JSON,
                retry_after: true,
                code: Some("serving_fenced"),
            }),
            _ => None,
        }
    }

    #[cfg(any(feature = "cluster", test))]
    async fn publish(&self, desired: bool) {
        if self.word.load().ready == desired {
            return;
        }
        // Announce authority loss before waiting for an EOF commit that
        // already owns the transition read side. New admissions fail closed
        // immediately, while the write lock still serializes the generation
        // change after every commit admitted before the loss was observed.
        // Count rather than boolean so overlapping publishers cannot clear
        // another publisher's pending fence.
        let _pending_loss = (self.word.load().ready && !desired)
            .then(|| PendingLossTransition::new(Arc::clone(&self.loss_transitions_pending)));
        #[cfg(target_os = "linux")]
        if _pending_loss.is_some() {
            self.trial_loss.notify_waiters();
        }
        let _transition = self.transition.write().await;
        // One store: `ready` and the bumped generation become visible
        // together (`ServingAuthority::outage_baseline` relies on it).
        let Some(published) = self.word.publish(desired) else {
            return;
        };
        self.state.send_replace(ServingState {
            ready: published.ready,
            loss_generation: published.loss_generation,
        });
    }
}

/// What the poll should do with the proof it is holding.
#[cfg(any(feature = "cluster", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Retain {
    /// Capture the eligible proof this node is serving under now, replacing
    /// whatever was held. A new eligible proof is always preferred.
    FromCurrentProof,
    /// Nothing is being served under it, so nothing may later be.
    Clear,
    /// Serving is continuing on it; leave its original deadline alone.
    Unchanged,
}

#[cfg(any(feature = "cluster", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AuthorityOutcome {
    ready: bool,
    retain: Retain,
}

/// The whole serving decision, with the state reads factored out.
///
/// Separated so the four rules that matter can be stated and tested directly
/// rather than inferred from a poller that also owns a snapshot, a mutex, a
/// watch channel and a generation counter. The rules:
///
/// 1. an unmanaged backend is always ready and holds no proof;
/// 2. a currently eligible node is ready, and captures that proof;
/// 3. a node that is *already serving* and has lost current eligibility may
///    continue on the proof it holds, for as long as that proof is valid on
///    its own original terms;
/// 4. a node that is **not** already serving may never become ready on a
///    proof it retained. A fenced node may become ready again by having
///    applied a still-live, quorum-confirmed index of the current generation
///    (rule 2, through `authority_is_current`). No lease is extended.
///    Eligibility is deliberately widened from "applied the newest
///    confirmation" to "applied any live confirmation"
///    (`docs/cluster/PLAYBACK-QUORUM-GAPS-RCA.md` §4.1).
///
/// Rule 4 is the one that keeps retention a continuation rather than a
/// second route to authority. Once a loss is published the generation has
/// bumped and every admission made under it refuses itself (existing sessions
/// only survive a loss that a fresh proof ends within their grace), so
/// returning on a retained proof would resume service on grounds this node
/// had already declared insufficient. Recovery is a live confirmation's job,
/// and only a live confirmation's.
#[cfg(any(feature = "cluster", test))]
fn decide_authority(
    unmanaged: bool,
    authority_is_current: bool,
    previously_ready: bool,
    retained_still_valid: impl FnOnce() -> bool,
) -> AuthorityOutcome {
    if authority_is_current {
        return AuthorityOutcome {
            ready: true,
            retain: Retain::FromCurrentProof,
        };
    }
    if previously_ready && retained_still_valid() {
        return AuthorityOutcome {
            ready: true,
            retain: Retain::Unchanged,
        };
    }
    AuthorityOutcome {
        // An unmanaged backend has no quorum to lose and no proof to hold.
        ready: unmanaged,
        retain: Retain::Clear,
    }
}

#[cfg(feature = "cluster")]
impl ServingFence {
    /// Whether serving may continue on the proof this node already held.
    ///
    /// A fallback, reached only when the current snapshot is not eligible, and
    /// only after that snapshot has been given its chance — a new eligible
    /// proof is always preferred and always replaces the retained one.
    ///
    /// The retained proof keeps its *original* deadline. Nothing here rewrites
    /// it: a catch-up does not restamp it, the newer watermark that caused
    /// this path does not extend it, and a sampling error does not refresh it.
    /// So the window is strictly no longer than the one this node already had,
    /// and strictly shorter than the newer proof's, which means an isolated
    /// node still loses authority at exactly the instant it does today. What
    /// changes is only this: a node that is *in* the quorum, holding a live
    /// proof, no longer loses serving the moment a newer committed index
    /// arrives ahead of its local apply — which is a self-inflicted outage on
    /// a node nothing is actually wrong with.
    ///
    /// Every other reason to drop it is still a hard drop, checked against
    /// live state on each poll rather than trusted from capture time: the
    /// original expiry, an explicit invalidation, a term or leader or epoch
    /// that no longer matches the generation the proof was issued in, a stale
    /// local sample, a lost leader, a regressed committed index.
    fn continues_on_the_retained_proof(&self, metrics: &PassiveRaftMetrics) -> bool {
        let mut retained = self.retained_proof.lock().unwrap_or_else(|poisoned| {
            // A poisoned lock is a panic somewhere in this poller. Fail closed
            // rather than serve on a proof whose provenance is now in doubt.
            poisoned.into_inner()
        });
        let Some(proof) = *retained else {
            return false;
        };
        if metrics.serving_proof_remains_valid(&proof) {
            return true;
        }
        // Cleared on the way out, so a proof that has died cannot be revived
        // by anything that happens later.
        *retained = None;
        false
    }

    fn retain(&self, proof: Option<ServingProof>) {
        *self
            .retained_proof
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = proof;
    }

    async fn refresh(&self, metrics: &PassiveRaftMetrics) {
        let snapshot = metrics.snapshot();
        // On a locally bound node, any live confirmation of the current
        // generation that this node has applied is current authority, not
        // only the newest one at zero lag (rule 4, amended). Read once, so
        // the proof captured below is the one that made this poll ready.
        let applied_proof = snapshot
            .watermark_requires_local_binding
            .then(|| metrics.eligible_serving_proof())
            .flatten();
        let authority_is_current = applied_proof.is_some()
            || (snapshot.watermark_valid
                && snapshot.watermark.is_some_and(|watermark| {
                    if snapshot.watermark_requires_local_binding {
                        snapshot.local_source && watermark.apply_lag_entries == Some(0)
                    } else {
                        !snapshot.local_source && watermark.apply_lag_entries.is_none()
                    }
                }));
        let previous = self.is_ready();
        let outcome = decide_authority(
            !self.is_quorum_managed(),
            authority_is_current,
            previous,
            // Evaluated lazily: the retained proof is only consulted on the
            // one branch that may use it, so an eligible snapshot never pays
            // for it and a lost node never resurrects one by reading it.
            || self.continues_on_the_retained_proof(metrics),
        );
        match outcome.retain {
            Retain::FromCurrentProof => {
                self.retain(applied_proof.or_else(|| metrics.eligible_serving_proof()))
            }
            Retain::Clear => self.retain(None),
            Retain::Unchanged => {}
        }
        let desired = outcome.ready;
        // Capture at the loss boundary, before media teardown can await. A later
        // sampler timeout joins by sequence and cannot renew this generation.
        if previous && !desired {
            tracing::warn!(target: "plurxd::serving_fence", attempt = ?metrics.quorum_attempt(),
                proof = ?metrics.snapshot(),
                loss_generation = self.authority().state().loss_generation.saturating_add(1),
                "serving authority expiring; in-flight quorum evidence");
        }
        self.publish(desired).await;
        if previous != desired {
            if desired {
                tracing::info!(
                    target: "plurxd::serving_fence",
                    "serving authority recovered from a fresh quorum watermark"
                );
            } else {
                tracing::warn!(
                    target: "plurxd::serving_fence",
                    "serving authority expired; mutable media is self-fenced"
                );
            }
        }
    }
}

impl ServingFence {
    /// Hold the planned-outage state so every `accepting_new_media` read
    /// waits behind it: a deterministic slow admission read for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn hold_planned_outage_reads_for_test(&self) -> impl Sized + '_ {
        self.restart_drain.state.lock().await
    }

    #[cfg(any(test, all(feature = "test-support", feature = "cluster")))]
    pub async fn validation_set_ready(&self, ready: bool) {
        self.quorum_managed.store(true, Ordering::Release);
        self.publish(ready).await;
    }

    #[cfg(feature = "cluster")]
    pub fn monitor_wake_observation(&self) -> MonitorWakeObservation {
        self.monitor_wake
            .lock()
            .map(|value| value.clone())
            .unwrap_or_default()
    }

    pub async fn monitor_loop(self, shutdown: tokio_util::sync::CancellationToken) {
        loop {
            #[cfg(feature = "cluster")]
            if let Some(metrics) = &self.metrics {
                self.refresh(metrics).await;
            }
            let sleep = tokio::time::sleep(SERVING_FENCE_POLL);
            let deadline = sleep.deadline();
            tokio::pin!(sleep);
            tokio::select! {
                () = shutdown.cancelled() => break,
                () = &mut sleep => {
                    let late = tokio::time::Instant::now().saturating_duration_since(deadline);
                    if let Ok(mut observation) = self.monitor_wake.lock() { observation.record(late); }
                }
            }
        }
    }
}

fn expire_restart_drain(state: &mut RestartDrainState) {
    if !state.is_final()
        && state.expires_at.is_some_and(|expires_at| {
            expires_at <= tokio::time::Instant::now()
                || state
                    .expires_at_unix_ms
                    .is_some_and(|expires_at_unix_ms| expires_at_unix_ms <= unix_ms())
        })
    {
        state.expires_at = None;
        state.expires_at_unix_ms = None;
        state.token = None;
    }
}

fn restart_drain_status(
    drain: &RestartDrain,
    state: &RestartDrainState,
    active_sessions: usize,
) -> RestartDrainStatus {
    let admissions_in_flight = drain.admissions.load(Ordering::Acquire);
    RestartDrainStatus {
        new_admissions_blocked: state.is_final()
            || state.expires_at.is_some()
            || !drain
                .unresolved_releases
                .lock()
                .expect("planned-outage release set")
                .is_empty(),
        admissions_in_flight,
        expires_at_unix_ms: state.expires_at_unix_ms,
        drained: active_sessions == 0
            && admissions_in_flight == 0
            && drain.native_cleanup_unknown().is_none(),
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .unwrap_or_default()
}

#[cfg(any(feature = "cluster", test))]
struct PendingLossTransition {
    pending: Arc<AtomicU64>,
}

#[cfg(any(feature = "cluster", test))]
impl PendingLossTransition {
    fn new(pending: Arc<AtomicU64>) -> Self {
        pending.fetch_add(1, Ordering::AcqRel);
        Self { pending }
    }
}

#[cfg(any(feature = "cluster", test))]
impl Drop for PendingLossTransition {
    fn drop(&mut self) {
        self.pending.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn original_cleanup_unknown_survives_guard_drop_and_outage_cancel() {
        use plurx_core::process::bounded::OriginalWorkUncertainty;
        let fence = ServingFence::local();
        fence.validation_set_ready(true).await;
        let admission = fence
            .try_restart_admission()
            .await
            .expect("original admission");
        for reason in [
            OriginalWorkUncertainty::CollectorDropped,
            OriginalWorkUncertainty::LeaderReapFailed,
            OriginalWorkUncertainty::PipeDrainFailed,
            OriginalWorkUncertainty::RuntimeUnavailable,
        ] {
            admission.retain_native_cleanup_uncertainty(reason);
        }
        drop(admission);
        let token = fence
            .begin_restart_preparation_until(unix_ms() + 60_000)
            .await
            .expect("outage identity");
        assert!(fence.try_restart_admission().await.is_none());
        assert!(fence.authority().try_restart_admission().await.is_none());
        assert!(fence.authority().try_restart_admission_now().is_none());
        assert!(!fence.accepting_new_media().await);
        fence.cancel_planned_outage_preparation(token, 0).await;
        let (_, inventory, status) = fence
            .restart_drain_status_with_owned_work(0, || async {
                panic!("a counter/DTO snapshot cannot resolve original cleanup uncertainty")
            })
            .await;
        assert_eq!(
            inventory,
            OwnedWorkInventory::Unknown {
                reason: OwnedWorkUnknown::NativeCleanupUncertain {
                    collector_dropped: true,
                    leader_reap_failed: true,
                    pipe_drain_failed: true,
                    runtime_unavailable: true,
                }
            }
        );
        assert_eq!(
            status.admissions_in_flight, 0,
            "report actual count, not a sentinel"
        );
        assert!(!status.drained);
        assert!(!status.new_admissions_blocked);
        assert!(fence.accepting_new_media().await);
        let authority = fence.authority();
        assert!(authority.accepting_new_media().await);
        let unrelated = fence
            .try_restart_admission()
            .await
            .expect("an open phase admits unrelated work");
        let shared = authority
            .try_restart_admission()
            .await
            .expect("shared authority uses the same open phase");
        let immediate = authority
            .try_restart_admission_now()
            .expect("synchronous admission uses the same open phase");
        assert_eq!(fence.restart_drain_status(0).await.admissions_in_flight, 3);
        drop((unrelated, shared, immediate));
        let (_, retained, after) = fence
            .restart_drain_status_with_owned_work(0, || async {
                panic!("later successful work cannot clear original native uncertainty")
            })
            .await;
        assert_eq!(retained, inventory);
        assert_eq!(after.admissions_in_flight, 0);
        assert!(!after.drained);
        assert!(!after.new_admissions_blocked);
        fence.validation_set_ready(false).await;
        assert!(!fence.accepting_new_media().await);
        assert!(!authority.accepting_new_media().await);
    }

    #[tokio::test(start_paused = true)]
    async fn native_uncertainty_preserves_unresolved_outage_admission_fence() {
        let fence = ServingFence::local();
        fence.validation_set_ready(true).await;
        let admission = fence
            .try_restart_admission()
            .await
            .expect("original admission");
        admission.retain_native_cleanup_uncertainty(
            plurx_core::process::bounded::OriginalWorkUncertainty::CollectorDropped,
        );
        drop(admission);
        let token = fence
            .begin_maintenance_preparation_until(unix_ms() + 60_000)
            .await
            .expect("original maintenance fence");
        fence.retain_planned_outage_preparation_until_cancelled(token);
        tokio::time::advance(Duration::from_secs(61)).await;
        let authority = fence.authority();
        assert!(fence.restart_drain_status(0).await.new_admissions_blocked);
        assert!(fence.try_restart_admission().await.is_none());
        assert!(authority.try_restart_admission().await.is_none());
        assert!(authority.try_restart_admission_now().is_none());
        assert!(!authority.accepting_new_media().await);
        fence.resolve_planned_outage_release(token);
        let unrelated = authority
            .try_restart_admission_now()
            .expect("confirmed outage release reopens unrelated admission");
        drop(unrelated);
        let (_, inventory, status) = fence
            .restart_drain_status_with_owned_work(0, || async {
                panic!("outage release is not native-close evidence")
            })
            .await;
        assert!(matches!(
            inventory,
            OwnedWorkInventory::Unknown {
                reason: OwnedWorkUnknown::NativeCleanupUncertain {
                    collector_dropped: true,
                    ..
                }
            }
        ));
        assert_eq!(status.admissions_in_flight, 0);
        assert!(!status.new_admissions_blocked);
        assert!(!status.drained);
        assert!(fence.accepting_new_media().await);
    }

    #[tokio::test]
    async fn shared_authority_observes_and_guards_the_same_original_outage() {
        let fence = ServingFence::local();
        fence.validation_set_ready(true).await;
        let authority = fence.authority();
        assert!(authority.accepting_new_media().await);
        let token = fence
            .begin_restart_preparation_until(unix_ms() + 60_000)
            .await
            .expect("original outage");
        assert_eq!(authority.current_planned_outage().await, Some(token));
        assert!(authority.planned_outage_is_current(token).await);
        assert!(!authority.accepting_new_media().await);
        let original_guard = authority
            .try_planned_outage_operation_guard()
            .expect("original operation mutex");
        assert!(fence.try_planned_outage_operation_guard().is_err());
        drop(original_guard);
        assert!(fence.try_planned_outage_operation_guard().is_ok());
        fence.cancel_planned_outage_preparation(token, 0).await;
        assert_eq!(authority.current_planned_outage().await, None);
        assert!(!authority.planned_outage_is_current(token).await);
        assert!(authority.accepting_new_media().await);
    }

    #[tokio::test]
    async fn original_work_snapshot_follows_zero_admissions_and_blocks_on_unknown() {
        let fence = ServingFence::local();
        let admission = fence
            .try_restart_admission()
            .await
            .expect("original admission");
        fence
            .begin_restart_preparation_until(unix_ms() + 60_000)
            .await
            .expect("fence");
        let (_, inventory, status) = fence
            .restart_drain_status_with_owned_work(0, || async {
                panic!("inventory must not be polled before original admission settles")
            })
            .await;
        assert_eq!(
            inventory,
            OwnedWorkInventory::Unknown {
                reason: OwnedWorkUnknown::AdmissionsInFlight
            }
        );
        assert!(!status.drained);
        // Model publication by the original admitted task before dropping its
        // guard. This is an admission-order test, not a native close witness.
        let original_owner = OwnedWorkCounts {
            planning_metadata_roles: 1,
            ..OwnedWorkCounts::default()
        };
        drop(admission);
        let (_, _, status) = fence
            .restart_drain_status_with_owned_work(0, || async {
                (
                    0,
                    OwnedWorkInventory::Known {
                        counts: original_owner,
                    },
                )
            })
            .await;
        assert!(!status.drained);
        let (_, _, status) = fence
            .restart_drain_status_with_owned_work(0, || async {
                (
                    0,
                    OwnedWorkInventory::Unknown {
                        reason: OwnedWorkUnknown::ResourceLedgerUnavailable,
                    },
                )
            })
            .await;
        assert!(!status.drained);
        let (_, _, status) = fence
            .restart_drain_status_with_owned_work(0, || async {
                (
                    0,
                    OwnedWorkInventory::Known {
                        counts: OwnedWorkCounts::default(),
                    },
                )
            })
            .await;
        assert!(status.drained);
    }

    #[tokio::test]
    async fn inventory_sampling_holds_the_original_admission_mutex() {
        let fence = ServingFence::local();
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let sampling = {
            let fence = fence.clone();
            tokio::spawn(async move {
                fence
                    .restart_drain_status_with_owned_work(0, || async {
                        entered_tx.send(()).expect("sampling began");
                        release_rx.await.expect("sampling released");
                        (
                            0,
                            OwnedWorkInventory::Known {
                                counts: OwnedWorkCounts::default(),
                            },
                        )
                    })
                    .await
            })
        };
        entered_rx.await.expect("inventory entered");
        assert!(fence.authority().try_restart_admission_now().is_none());
        release_tx.send(()).expect("release snapshot");
        sampling.await.expect("snapshot joined");
        assert!(fence.authority().try_restart_admission_now().is_some());
    }

    #[cfg(feature = "cluster")]
    #[tokio::test(start_paused = true)]
    async fn monitor_wake_lateness_is_observed_without_changing_standalone_authority() {
        let fence = ServingFence::local();
        let fresh = ServingFence::local();
        assert_ne!(
            fence.monitor_wake_observation().instance,
            fresh.monitor_wake_observation().instance
        );
        let stop = tokio_util::sync::CancellationToken::new();
        let task = tokio::spawn(fence.clone().monitor_loop(stop.clone()));
        tokio::task::yield_now().await;
        tokio::time::advance(SERVING_FENCE_POLL + Duration::from_millis(100)).await;
        tokio::task::yield_now().await;
        let observation = fence.monitor_wake_observation();
        assert!(observation.samples >= 1);
        assert!(observation.maximum >= Duration::from_millis(100));
        assert!(fence.is_ready());
        assert_eq!(fresh.monitor_wake_observation().samples, 0);
        stop.cancel();
        task.await.expect("stopped monitor");
    }

    fn span_fence() -> (
        tokio::sync::watch::Sender<ServingState>,
        tokio::sync::watch::Receiver<ServingState>,
    ) {
        tokio::sync::watch::channel(ServingState {
            ready: true,
            loss_generation: 0,
        })
    }

    /// An unknown proof is held for the session grace, not ended at once,
    /// and the first definite answer ends the span.
    #[tokio::test(start_paused = true)]
    async fn an_unknown_span_holds_for_the_grace_and_ends_on_a_definite_answer() {
        let (_fence, mut serving) = span_fence();
        let mut span = UnknownSpan::default();
        let mut answers = vec![None, None, Some(7_u8)].into_iter();
        let started = tokio::time::Instant::now();
        let outcome = span
            .resolve(
                &mut serving,
                started,
                Duration::from_secs(1),
                || std::future::ready(answers.next().flatten()),
                Option::is_none,
            )
            .await;
        assert_eq!(outcome, SpanOutcome::Known(Some(7)));
        assert!(started.elapsed() < SERVING_FENCE_SESSION_GRACE);

        // A proof that never becomes known expires at the grace.
        let mut span = UnknownSpan::default();
        let started = tokio::time::Instant::now();
        let outcome = span
            .resolve(
                &mut serving,
                started,
                Duration::from_secs(1),
                || std::future::ready(None::<u8>),
                Option::is_none,
            )
            .await;
        assert_eq!(outcome, SpanOutcome::Expired);
        assert!(started.elapsed() >= SERVING_FENCE_SESSION_GRACE);
    }

    /// A definite answer read while the loss generation moved is not
    /// believed: the read may straddle a loss of authority.
    #[tokio::test(start_paused = true)]
    async fn an_answer_read_across_a_loss_generation_change_is_discarded() {
        let (fence, mut serving) = span_fence();
        let mut span = UnknownSpan::default();
        let mut reads = 0_u32;
        let outcome = span
            .resolve(
                &mut serving,
                tokio::time::Instant::now(),
                Duration::from_secs(1),
                || {
                    reads += 1;
                    if reads == 1 {
                        fence.send_modify(|state| state.loss_generation += 1);
                    }
                    std::future::ready(Some(reads))
                },
                Option::is_none,
            )
            .await;
        assert_eq!(
            outcome,
            SpanOutcome::Known(Some(2)),
            "the straddling answer was used"
        );
    }

    /// Unknown spans and published losses spend one budget: a node whose
    /// proof keeps flapping cannot keep work alive past one grace.
    #[tokio::test(start_paused = true)]
    async fn flapping_unknown_spans_share_one_outage_budget() {
        let (_fence, mut serving) = span_fence();
        let mut span = UnknownSpan::default();
        let mut answers = vec![None, None, None, Some(1_u8)].into_iter();
        let first = span
            .resolve(
                &mut serving,
                tokio::time::Instant::now(),
                Duration::from_secs(1),
                || std::future::ready(answers.next().flatten()),
                Option::is_none,
            )
            .await;
        assert_eq!(first, SpanOutcome::Known(Some(1)));
        // A second span right after the first recovery has only what is left.
        let started = tokio::time::Instant::now();
        let second = span
            .resolve(
                &mut serving,
                started,
                Duration::from_secs(1),
                || std::future::ready(None::<u8>),
                Option::is_none,
            )
            .await;
        assert_eq!(second, SpanOutcome::Expired);
        assert!(
            started.elapsed() < SERVING_FENCE_SESSION_GRACE,
            "a fresh budget was granted"
        );
    }

    /// 2026-12-31, "Avatar: Fire and Ash": a jump reached the one node that may
    /// play the film 34 ms before its half-second fence ended, and was refused
    /// for good. Work only this node can do is taken once the authority is
    /// back, never before, and a node that stays away or goes away says no.
    #[tokio::test(start_paused = true)]
    async fn work_for_this_node_alone_waits_out_a_brief_loss_and_nothing_else() {
        let fence = ServingFence::local();
        fence.validation_set_ready(true).await;
        let started = tokio::time::Instant::now();
        let deadline = started + SERVING_FENCE_SESSION_GRACE;
        assert!(fence.accepting_new_media_before(deadline).await);
        assert_eq!(started.elapsed(), Duration::ZERO, "no wait while ready");

        fence.validation_set_ready(false).await;
        {
            let mut waiting = std::pin::pin!(fence.accepting_new_media_before(deadline));
            tokio::select! {
                biased;
                _ = &mut waiting => panic!("nothing is admitted while the authority is gone"),
                () = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
            fence.validation_set_ready(true).await;
            assert!(waiting.as_mut().await);
            assert_eq!(started.elapsed(), Duration::from_millis(500));
        }

        fence.validation_set_ready(false).await;
        assert!(!fence.accepting_new_media_before(deadline).await);
        assert_eq!(started.elapsed(), SERVING_FENCE_SESSION_GRACE);

        // Preparing for a restart is not a loss to wait out.
        let _token = fence
            .begin_restart_preparation_until(unix_ms() + 60_000)
            .await
            .expect("restart preparation");
        let later = tokio::time::Instant::now();
        assert!(
            !fence
                .accepting_new_media_before(later + SERVING_FENCE_SESSION_GRACE)
                .await
        );
        assert_eq!(later.elapsed(), Duration::ZERO);
    }

    /// M2: in the pending-loss window `.admit()` already refuses while the
    /// generation has not moved, so the previous outage's `Recovered` is
    /// still the resolution on the channel. A waiter there must not take it
    /// for this outage's: the baseline it waits after is the generation it
    /// last held, and only a newer, non-pending resolution answers it.
    #[tokio::test(start_paused = true)]
    async fn a_stale_recovered_from_the_previous_loss_does_not_answer_this_one() {
        let fence = ServingFence::local();
        fence.validation_set_ready(false).await;
        fence.validation_set_ready(true).await;
        let authority = fence.authority();
        assert_eq!(authority.state().loss_generation, 1);
        assert_eq!(authority.outage_baseline(), None, "authority is held");

        // The second loss is announced but not yet published.
        let pending = PendingLossTransition::new(Arc::clone(&fence.loss_transitions_pending));
        assert_eq!(authority.admit(), None, "admission already refuses");
        assert_eq!(
            authority.state().loss_generation,
            1,
            "the generation has not moved"
        );
        let baseline = authority.outage_baseline().expect("refusing");
        assert_eq!(baseline, 1);

        let (resolutions, mut receiver) = tokio::sync::watch::channel(OutageResolution {
            loss_generation: 1,
            state: OutageState::Recovered,
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        assert_eq!(
            wait_for_outage_resolution(&mut receiver, baseline, deadline).await,
            OutageWait::TimedOut,
            "the previous outage's Recovered must not consume this wait"
        );

        // Once published, the baseline is still the generation last held.
        drop(pending);
        fence.validation_set_ready(false).await;
        assert_eq!(authority.state().loss_generation, 2);
        assert_eq!(authority.outage_baseline(), Some(1));
        let mut receiver = resolutions.subscribe();
        resolutions.send_replace(OutageResolution {
            loss_generation: 2,
            state: OutageState::Pending {
                expires_at: tokio::time::Instant::now() + Duration::from_secs(5),
            },
        });
        let waiter = tokio::spawn(async move {
            wait_for_outage_resolution(
                &mut receiver,
                1,
                tokio::time::Instant::now() + Duration::from_secs(10),
            )
            .await
        });
        tokio::task::yield_now().await;
        resolutions.send_replace(OutageResolution {
            loss_generation: 2,
            state: OutageState::Recovered,
        });
        assert_eq!(waiter.await.expect("waiter"), OutageWait::Recovered);
    }

    /// M2: the deadline published for an outage is the one `resolve_loss_from`
    /// enforces, budget carry-over and fresh budget alike.
    #[tokio::test(start_paused = true)]
    async fn the_published_outage_deadline_is_the_enforced_one() {
        let fence = ServingFence::local();
        let mut serving = fence.subscribe();
        let mut grace = SessionGrace::default();
        fence.validation_set_ready(false).await;
        let lost_at = tokio::time::Instant::now();
        assert_eq!(
            grace.deadline_for_loss(lost_at),
            lost_at + SERVING_FENCE_SESSION_GRACE
        );
        let recovery = tokio::spawn({
            let fence = fence.clone();
            async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                fence.validation_set_ready(true).await;
            }
        });
        assert!(matches!(
            grace.resolve_loss_from(&mut serving, lost_at).await,
            LossOutcome::Recovered { .. }
        ));
        recovery.await.expect("recovery");

        // Inside a grace of the recovery: the budget carries over.
        tokio::time::advance(Duration::from_secs(1)).await;
        fence.validation_set_ready(false).await;
        let lost_at = tokio::time::Instant::now();
        let published = grace.deadline_for_loss(lost_at);
        assert_eq!(published, lost_at + Duration::from_secs(3));
        assert_eq!(
            grace.resolve_loss_from(&mut serving, lost_at).await,
            LossOutcome::Expired
        );
        assert_eq!(tokio::time::Instant::now(), published);
    }

    /// Continuity sustains an authority this node has; it never restores one
    /// it has lost, and it never runs on a node that is not managed.
    ///
    /// The proof's own validity is `plurx-core`'s question and is tested there
    /// against real published state and a controllable clock. What is tested
    /// here is the part that lives in this file: which of the four situations
    /// the poller can be in are allowed to consult a retained proof at all.
    ///
    /// The fourth is the one worth being explicit about. Once a loss has been
    /// published the generation has bumped and every admitted session has been
    /// torn down, so returning on a retained proof would resume service on
    /// grounds this node had already declared insufficient — quietly, with no
    /// fresh quorum evidence, and with the sessions that were fenced for it
    /// already gone. Recovery is a fresh proof's job, and only a fresh one's.
    #[test]
    fn a_retained_proof_sustains_serving_authority_and_never_restores_it() {
        let retained_is_valid = || true;
        let retained_is_gone = || false;

        // A node serving on a current proof keeps it, and captures it.
        assert_eq!(
            decide_authority(false, true, true, retained_is_gone),
            AuthorityOutcome {
                ready: true,
                retain: Retain::FromCurrentProof,
            },
            "a new eligible proof is always preferred over whatever was held"
        );

        // The case the change exists for: still serving, no longer currently
        // eligible, and the proof it holds has not expired.
        assert_eq!(
            decide_authority(false, false, true, retained_is_valid),
            AuthorityOutcome {
                ready: true,
                retain: Retain::Unchanged,
            },
            "serving continues on the proof it already had, on that proof's terms"
        );

        // Same node, expired or invalidated proof.
        assert_eq!(
            decide_authority(false, false, true, retained_is_gone),
            AuthorityOutcome {
                ready: false,
                retain: Retain::Clear,
            },
            "and stops the moment that proof stops being valid"
        );

        // Already fenced. A retained proof cannot bring it back, however valid
        // the proof still looks.
        assert_eq!(
            decide_authority(false, false, false, retained_is_valid),
            AuthorityOutcome {
                ready: false,
                retain: Retain::Clear,
            },
            "a fenced node does not un-fence itself on a proof it kept"
        );

        // An unmanaged backend has no quorum to lose and holds nothing.
        assert_eq!(
            decide_authority(true, false, false, retained_is_gone),
            AuthorityOutcome {
                ready: true,
                retain: Retain::Clear,
            }
        );
    }

    /// The retained proof is consulted only where it may be used.
    ///
    /// Not an optimisation. A currently eligible node must not read it, so
    /// nothing can make eligibility depend on a stale record; and a fenced
    /// node must not read it, so there is no path on which a lost node
    /// evaluates its own resurrection.
    #[test]
    fn only_a_serving_node_that_lost_eligibility_consults_its_retained_proof() {
        let consulted = std::cell::Cell::new(0);
        let consult = || {
            consulted.set(consulted.get() + 1);
            true
        };

        decide_authority(false, true, true, consult);
        assert_eq!(consulted.get(), 0, "an eligible node does not look");
        decide_authority(true, false, false, consult);
        assert_eq!(consulted.get(), 0, "an unmanaged backend does not look");
        decide_authority(false, false, false, consult);
        assert_eq!(
            consulted.get(),
            0,
            "a node that is already fenced does not look"
        );
        decide_authority(false, false, true, consult);
        assert_eq!(consulted.get(), 1, "and the one case that may use it, does");
    }

    /// Every create spelling that admits session work counts against
    /// restart drain; reads and controls of existing sessions do not.
    #[test]
    fn continuous_family_creates_count_as_new_media_admissions() {
        for (method, path) in [
            ("POST", "/api/v1/files/8/hls/sessions"),
            ("POST", "/api/v1/files/8/hls/continuous-sessions"),
        ] {
            assert!(
                ServingFence::starts_mutable_media(method, path),
                "{method} {path}"
            );
        }
        for (method, path) in [
            ("POST", "/api/v1/files/8/hls/continuous-candidates"),
            ("POST", "/api/v1/hls/session-8/quality-schedule"),
            ("POST", "/api/v1/hls/session-8/quality-control"),
            ("GET", "/api/v1/hls/session-8/quality-family"),
        ] {
            assert!(
                !ServingFence::starts_mutable_media(method, path),
                "{method} {path}"
            );
        }
    }

    #[test]
    fn sqlite_is_ready_without_a_quorum_sampler() {
        let fence = ServingFence::local();
        assert!(fence.is_ready());
        assert!(!fence.is_quorum_managed());
    }

    #[tokio::test]
    async fn loss_generation_survives_a_coalesced_recovery() {
        let fence = ServingFence::local();
        let mut state = fence.subscribe();
        let admitted = state.borrow_and_update().loss_generation;
        fence.validation_set_ready(false).await;
        fence.validation_set_ready(true).await;

        let recovered = *state.borrow_and_update();
        assert!(recovered.ready);
        assert!(recovered.authority_lost_since(admitted));
    }

    #[tokio::test]
    async fn authority_state_is_retained_before_the_first_subscriber() {
        let fence = ServingFence::local();
        fence.validation_set_ready(false).await;
        fence.validation_set_ready(true).await;

        let state = *fence.subscribe().borrow();
        assert!(state.ready);
        assert_eq!(state.loss_generation, 1);
        assert!(state.authority_lost_since(0));
    }

    #[tokio::test]
    async fn restart_drain_linearizes_against_in_flight_admission() {
        let fence = ServingFence::local();
        let admission = fence
            .try_restart_admission()
            .await
            .expect("admit before preparation");
        let token = fence
            .begin_restart_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .expect("restart fence token");
        let preparing = fence.restart_drain_status(0).await;
        assert!(preparing.new_admissions_blocked);
        assert_eq!(preparing.admissions_in_flight, 1);
        assert!(!preparing.drained);
        assert!(fence.try_restart_admission().await.is_none());

        let waiting = {
            let fence = fence.clone();
            tokio::spawn(async move {
                fence
                    .wait_for_restart_admissions_until(
                        token,
                        &tokio_util::sync::CancellationToken::new(),
                    )
                    .await
            })
        };
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        drop(admission);
        assert!(waiting.await.expect("admission settlement waiter"));
        let drained = fence.restart_drain_status(0).await;
        assert!(drained.drained);
        assert_eq!(drained.admissions_in_flight, 0);
    }

    /// Planned relocation observes the exact timed owner and generation. A
    /// cancellation clears that identity immediately, so a successor prepared
    /// for an older drain cannot commit under a later one.
    #[tokio::test]
    async fn planned_outage_identity_is_exact_and_controls_new_placement() {
        let fence = ServingFence::local();
        assert!(fence.accepting_new_media().await);

        let first = fence
            .begin_restart_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .expect("restart fence token");
        assert_eq!(first.identity(), "restart:1");
        assert_eq!(fence.current_planned_outage().await, Some(first));
        assert!(fence.planned_outage_is_current(first).await);
        assert!(!fence.accepting_new_media().await);

        fence.cancel_planned_outage_preparation(first, 0).await;
        assert!(fence.current_planned_outage().await.is_none());
        assert!(!fence.planned_outage_is_current(first).await);
        assert!(fence.accepting_new_media().await);

        let second = fence
            .begin_maintenance_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .expect("maintenance fence token");
        assert_eq!(second.identity(), "maintenance:2");
        assert_ne!(first, second);
    }

    #[tokio::test(start_paused = true)]
    async fn stuck_restart_admission_cannot_outlive_the_exact_fence() {
        let fence = ServingFence::local();
        let admission = fence
            .try_restart_admission()
            .await
            .expect("admit before preparation");
        let token = fence
            .begin_restart_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .expect("restart fence token");
        let operation_guard = fence
            .try_planned_outage_operation_guard()
            .expect("first operation owns the lane");
        assert!(
            fence.try_planned_outage_operation_guard().is_err(),
            "a concurrent planned-outage request must fail fast"
        );
        let waiting = {
            let fence = fence.clone();
            tokio::spawn(async move {
                let _operation_guard = operation_guard;
                fence
                    .wait_for_restart_admissions_until(
                        token,
                        &tokio_util::sync::CancellationToken::new(),
                    )
                    .await
            })
        };

        tokio::time::advance(Duration::from_secs(60)).await;
        assert!(
            !waiting.await.expect("bounded admission settlement waiter"),
            "the exact fence deadline must end a drain even while an admission is stuck"
        );
        assert!(
            fence.try_planned_outage_operation_guard().is_ok(),
            "the expired drain cannot retain the serialized operation lane"
        );
        drop(admission);
    }

    #[tokio::test(start_paused = true)]
    async fn restart_drain_expires_and_accepts_new_work_again() {
        let fence = ServingFence::local();
        assert!(fence
            .begin_restart_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .is_some());
        assert!(fence.try_restart_admission().await.is_none());
        tokio::time::advance(Duration::from_secs(61)).await;
        assert!(fence.try_restart_admission().await.is_some());
        assert!(!fence.restart_drain_status(0).await.new_admissions_blocked);
    }

    #[tokio::test]
    async fn restart_drain_advertises_exactly_the_replicated_bound() {
        let fence = ServingFence::local();
        let replicated_expiry = unix_ms().saturating_add(60_000);
        assert!(fence
            .begin_restart_preparation_until(replicated_expiry)
            .await
            .is_some());
        let status = fence.restart_drain_status(0).await;
        assert_eq!(status.expires_at_unix_ms, Some(replicated_expiry));
        assert!(fence
            .begin_restart_preparation_until(unix_ms())
            .await
            .is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_stopping_process_stays_fenced_past_every_timer_and_cancellation() {
        for prepared_first in [false, true] {
            let fence = ServingFence::local();
            let mut prepared = None;
            if prepared_first {
                prepared = fence
                    .begin_restart_preparation_until(unix_ms().saturating_add(60_000))
                    .await;
                assert!(prepared.is_some(), "restart fence token");
            }
            fence.fence_until_exit().await;
            tokio::time::advance(Duration::from_secs(3_600)).await;
            if let Some(token) = prepared {
                fence.cancel_planned_outage_preparation(token, 0).await;
            }
            let cancellation = fence.retain_restart_cancellation();
            fence
                .cancel_current_restart_preparation(cancellation, 0)
                .await;
            assert!(fence.restart_drain_status(0).await.new_admissions_blocked);
            assert!(fence.try_restart_admission().await.is_none());
            assert!(!fence.accepting_new_media().await);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn unresolved_exact_release_keeps_admissions_fenced_past_the_lease_deadline() {
        let fence = ServingFence::local();
        let token = fence
            .begin_restart_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .expect("restart fence token");
        fence.retain_planned_outage_preparation_until_cancelled(token);

        tokio::time::advance(Duration::from_secs(61)).await;
        assert!(fence.restart_drain_status(0).await.new_admissions_blocked);
        assert!(fence.try_restart_admission().await.is_none());
        assert!(fence
            .begin_restart_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .is_none());

        fence.cancel_planned_outage_preparation(token, 0).await;
        assert!(fence.try_restart_admission().await.is_some());
    }

    #[tokio::test]
    async fn restart_cancellation_cannot_clear_a_maintenance_owned_fence() {
        let fence = ServingFence::local();
        let maintenance = fence
            .begin_maintenance_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .expect("maintenance token");

        let cancellation = fence.retain_restart_cancellation();
        let status = fence
            .cancel_current_restart_preparation(cancellation, 0)
            .await;
        assert!(status.new_admissions_blocked);
        assert!(fence.try_restart_admission().await.is_none());

        fence.retain_planned_outage_preparation_until_cancelled(maintenance);
        let second_cancellation = fence.retain_restart_cancellation();
        let status = fence
            .cancel_current_restart_preparation(second_cancellation, 0)
            .await;
        assert!(status.new_admissions_blocked);
        assert!(fence.try_restart_admission().await.is_none());

        let status = fence
            .cancel_planned_outage_preparation(maintenance, 0)
            .await;
        assert!(!status.new_admissions_blocked);
        assert!(fence.try_restart_admission().await.is_some());
    }

    #[tokio::test]
    async fn confirmed_current_restart_cancel_resolves_a_preexisting_exact_latch() {
        let fence = ServingFence::local();
        let restart = fence
            .begin_restart_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .expect("restart token");
        fence.retain_planned_outage_preparation_until_cancelled(restart);
        let cancellation = fence.retain_restart_cancellation();

        let status = fence
            .cancel_current_restart_preparation(cancellation, 0)
            .await;

        assert!(!status.new_admissions_blocked);
        assert!(fence.try_restart_admission().await.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn confirmed_current_restart_cancel_resolves_an_expired_exact_latch() {
        let fence = ServingFence::local();
        let restart = fence
            .begin_restart_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .expect("restart token");
        fence.retain_planned_outage_preparation_until_cancelled(restart);

        tokio::time::advance(Duration::from_secs(61)).await;
        assert!(fence.restart_drain_status(0).await.new_admissions_blocked);
        let cancellation = fence.retain_restart_cancellation();
        let status = fence
            .cancel_current_restart_preparation(cancellation, 0)
            .await;

        assert!(!status.new_admissions_blocked);
        assert!(fence.try_restart_admission().await.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn confirmed_maintenance_exit_resolves_an_expired_exact_latch() {
        let fence = ServingFence::local();
        let maintenance = fence
            .begin_maintenance_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .expect("maintenance token");
        fence.retain_planned_outage_preparation_until_cancelled(maintenance);

        tokio::time::advance(Duration::from_secs(61)).await;
        assert!(fence.restart_drain_status(0).await.new_admissions_blocked);
        let status = fence.cancel_current_maintenance_preparation(0).await;

        assert!(!status.new_admissions_blocked);
        assert!(fence.try_restart_admission().await.is_some());
    }

    #[tokio::test]
    async fn confirmed_maintenance_exit_preserves_a_restart_owned_latch() {
        let fence = ServingFence::local();
        let restart = fence
            .begin_restart_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .expect("restart token");
        fence.retain_planned_outage_preparation_until_cancelled(restart);

        let status = fence.cancel_current_maintenance_preparation(0).await;

        assert!(status.new_admissions_blocked);
        assert!(fence.try_restart_admission().await.is_none());
        fence.cancel_planned_outage_preparation(restart, 0).await;
        assert!(fence.try_restart_admission().await.is_some());
    }

    #[tokio::test]
    async fn delayed_same_owner_cleanup_cannot_clear_a_successor_generation() {
        let fence = ServingFence::local();
        let first = fence
            .begin_restart_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .expect("first restart token");
        fence.retain_planned_outage_preparation_until_cancelled(first);
        fence.cancel_planned_outage_preparation(first, 0).await;

        let successor = fence
            .begin_restart_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .expect("successor restart token");
        fence.cancel_planned_outage_preparation(first, 0).await;

        assert!(fence.restart_drain_status(0).await.new_admissions_blocked);
        assert!(fence.try_restart_admission().await.is_none());
        fence.cancel_planned_outage_preparation(successor, 0).await;
        assert!(fence.try_restart_admission().await.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn overlapping_cleanup_tokens_are_resolved_independently() {
        let fence = ServingFence::local();
        let maintenance = fence
            .begin_maintenance_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .expect("maintenance token");
        fence.retain_planned_outage_preparation_until_cancelled(maintenance);
        let restart_cancellation = fence.retain_restart_cancellation();

        fence
            .cancel_current_restart_preparation(restart_cancellation, 0)
            .await;
        tokio::time::advance(Duration::from_secs(61)).await;

        assert!(
            fence.restart_drain_status(0).await.new_admissions_blocked,
            "resolving restart cleanup must retain the maintenance ambiguity"
        );
        fence.resolve_planned_outage_release(maintenance);
        assert!(fence.try_restart_admission().await.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn confirmed_release_resolves_latch_but_preserves_timed_fence() {
        let fence = ServingFence::local();
        let maintenance = fence
            .begin_maintenance_preparation_until(unix_ms().saturating_add(60_000))
            .await
            .expect("maintenance token");
        fence.retain_planned_outage_preparation_until_cancelled(maintenance);
        fence.resolve_planned_outage_release(maintenance);

        assert!(fence.restart_drain_status(0).await.new_admissions_blocked);
        tokio::time::advance(Duration::from_secs(61)).await;
        assert!(fence.try_restart_admission().await.is_some());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn distributed_trial_observes_pending_serving_loss_before_commit_guard_releases() {
        let fence = ServingFence::local();
        let authority = fence.authority();
        let generation = authority.admit().expect("initial serving generation");
        let trial = authority
            .trial_generation(generation)
            .expect("original trial serving proof");
        let commit = authority
            .commit_guard_before(
                generation,
                std::time::Instant::now() + Duration::from_secs(1),
            )
            .await
            .expect("in-flight commit guard");
        let lost = trial.lost();
        tokio::pin!(lost);
        assert!(futures_util::poll!(&mut lost).is_pending());

        let publisher = fence.clone();
        let loss = tokio::spawn(async move { publisher.validation_set_ready(false).await });
        tokio::time::timeout(Duration::from_secs(1), &mut lost)
            .await
            .expect("wake the original trial while loss is pending");
        assert!(!trial.is_current());
        assert!(
            !loss.is_finished(),
            "loss publication still waits for the commit"
        );

        drop(commit);
        loss.await.expect("publish original loss");
        fence.validation_set_ready(true).await;
        assert!(authority.admit().is_some());
        assert!(
            !trial.is_current(),
            "recovery cannot reauthorize the old trial"
        );
    }

    #[tokio::test]
    async fn pending_loss_blocks_new_admission_before_existing_commit_finishes() {
        let fence = ServingFence::local();
        let authority = fence.authority();
        let admitted = authority.admit().expect("initial authority");
        let commit = authority
            .commit_guard_before(admitted, std::time::Instant::now() + Duration::from_secs(1))
            .await
            .expect("commit guard");

        let publisher = fence.clone();
        let loss = tokio::spawn(async move { publisher.validation_set_ready(false).await });
        for _ in 0..100 {
            if !fence.is_ready() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(!fence.is_ready());
        assert!(authority.admit().is_none());
        assert!(!authority.is_current(admitted));

        drop(commit);
        loss.await.expect("loss publisher");
        assert_eq!(fence.authority().state().loss_generation, 1);
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod desktop_shutdown_tests {
    use super::*;

    /// Far enough ahead that a runner stall cannot reach it on the wall clock.
    /// The two expiry tests pause Tokio's clock and step over it.
    const PREPARATION: Duration = Duration::from_secs(60 * 60);

    fn preparation_deadline() -> u64 {
        unix_ms() + PREPARATION.as_secs() * 1000
    }

    #[tokio::test(start_paused = true)]
    async fn desktop_commit_is_nonexpiring_and_cancellation_cannot_reopen_it() {
        let fence = ServingFence::local();
        let token = fence
            .begin_desktop_preparation_until(preparation_deadline())
            .await
            .expect("desktop fence fixture admission");
        assert!(fence.commit_desktop_shutdown(token, 0).await);
        // The original bounded preparation is now owned by daemon shutdown.
        tokio::time::advance(PREPARATION * 2).await;
        fence.cancel_planned_outage_preparation(token, 0).await;
        let cancellation = fence.retain_restart_cancellation();
        fence
            .cancel_current_restart_preparation(cancellation, 0)
            .await;
        fence.cancel_current_maintenance_preparation(0).await;
        let status = fence.restart_drain_status(0).await;
        assert!(status.new_admissions_blocked);
        assert_eq!(status.expires_at_unix_ms, None);
        assert!(fence.try_restart_admission().await.is_none());
        assert!(fence.authority().try_restart_admission().await.is_none());
        assert_eq!(fence.current_planned_outage().await, Some(token));
        assert!(fence
            .begin_restart_preparation_until(preparation_deadline())
            .await
            .is_none());
    }

    #[tokio::test]
    async fn native_uncertainty_blocks_desktop_commit_but_not_open_intake() {
        let fence = ServingFence::local();
        fence.validation_set_ready(true).await;
        let admission = fence
            .try_restart_admission()
            .await
            .expect("original admission");
        admission.retain_native_cleanup_uncertainty(
            plurx_core::process::bounded::OriginalWorkUncertainty::LeaderReapFailed,
        );
        drop(admission);
        let unrelated = fence
            .try_desktop_http_admission()
            .await
            .expect("open desktop HTTP intake is unrelated to original uncertainty");
        drop(unrelated);
        let token = fence
            .begin_desktop_preparation_until(unix_ms() + 60_000)
            .await
            .expect("original desktop preparation");
        assert!(fence.try_desktop_http_admission().await.is_none());
        assert!(fence.try_restart_admission().await.is_none());
        assert!(fence.authority().try_restart_admission().await.is_none());
        assert!(fence.authority().try_restart_admission_now().is_none());
        assert_eq!(fence.restart_drain_status(0).await.admissions_in_flight, 0);
        assert!(!fence.commit_desktop_shutdown(token, 0).await);
        fence.cancel_planned_outage_preparation(token, 0).await;
        let (_, inventory, status) = fence
            .restart_drain_status_with_owned_work(0, || async {
                panic!("cancelled shutdown cannot certify native cleanup")
            })
            .await;
        assert!(matches!(
            inventory,
            OwnedWorkInventory::Unknown {
                reason: OwnedWorkUnknown::NativeCleanupUncertain {
                    leader_reap_failed: true,
                    ..
                }
            }
        ));
        assert!(!status.drained);
        assert!(!status.new_admissions_blocked);
        assert!(fence.accepting_new_media().await);
    }

    #[tokio::test]
    async fn desktop_commit_refuses_an_intervening_local_authority_loss() {
        let fence = ServingFence::local();
        let token = fence
            .begin_desktop_preparation_until(unix_ms() + 10_000)
            .await
            .expect("desktop token");
        fence.validation_set_ready(false).await;
        assert!(!fence.commit_desktop_shutdown(token, 0).await);
        assert!(fence.restart_drain_status(0).await.new_admissions_blocked);
    }

    #[tokio::test]
    async fn direct_read_and_background_recording_admission_races_block_commit() {
        let fence = ServingFence::local();
        let read = fence
            .try_restart_admission()
            .await
            .expect("desktop fence fixture admission");
        let recording = fence
            .authority()
            .try_restart_admission()
            .await
            .expect("desktop fence fixture admission");
        let token = fence
            .begin_desktop_preparation_until(unix_ms() + 10_000)
            .await
            .expect("desktop fence fixture admission");
        assert!(!fence.commit_desktop_shutdown(token, 0).await);
        assert!(fence.authority().try_restart_admission().await.is_none());
        drop(read);
        assert!(!fence.commit_desktop_shutdown(token, 0).await);
        drop(recording);
        assert!(!fence.commit_desktop_shutdown(token, 1).await);
        assert!(fence.commit_desktop_shutdown(token, 0).await);
    }

    #[tokio::test(start_paused = true)]
    async fn abandoned_preparation_expires_but_delayed_commit_never_succeeds() {
        let fence = ServingFence::local();
        let token = fence
            .begin_desktop_preparation_until(preparation_deadline())
            .await
            .expect("desktop fence fixture admission");
        tokio::time::advance(PREPARATION * 2).await;
        assert!(!fence.commit_desktop_shutdown(token, 0).await);
        assert!(fence.try_restart_admission().await.is_some());
        let successor = fence
            .begin_desktop_preparation_until(preparation_deadline())
            .await
            .expect("desktop fence fixture admission");
        fence.cancel_planned_outage_preparation(token, 0).await;
        assert!(fence.try_restart_admission().await.is_none());
        assert!(fence.commit_desktop_shutdown(successor, 0).await);
    }
}
