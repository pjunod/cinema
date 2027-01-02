use super::*;

/// Detached preparation candidates in flight, bounding production fan-out.
///
/// The gate is *this selection differs from the last accepted one*, so a
/// client alternating between two selections trips it on every exchange —
/// four a second, against the server's own 250 ms floor. That is adversarial
/// rather than likely, but a detached task per exchange per client with a
/// store read inside it is not a shape to leave unbounded. Over the cap the
/// candidate fails safe and no successor is staged; the accepted exchange is
/// already complete and remains valid.
static PREPARATION_CANDIDATES_IN_FLIGHT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
/// Enough for every node in the fleet to evaluate several clients at once,
/// and far below the point where detached Store work becomes competing load.
const MAX_PREPARATION_CANDIDATES: usize = 32;

/// One process-local owner for every reserved but uncommitted successor.
///
/// The durable row remains the authority. This registry supplies the missing
/// cancellation edge: settings disable, incumbent wait, the fixed deadline,
/// and a planned-outage cancellation all name the same exact reservation and
/// only one of them can take cleanup ownership.
// No serde/public constructor: only the manager's sealed local reader can
// produce this capability. Bootstrap is derived from the validated recipes.
#[derive(Clone)]
struct CachedRecoveryOwner {
    owner: crate::vodserve::ResponseOwner,
    bootstrap: bool,
}

/// Private, bounded authority from an actually accepted incumbent wait.
#[derive(Clone)]
struct CachedAcceptedWait {
    route: MediaSessionRoute,
    request: crate::playback_control::ControlRequestV1,
    deadline_unix_ms: i64,
    fence: crate::playback_control::AcceptedControlFence,
}

#[derive(Clone)]
pub(super) struct ActivePreparedSuccessor {
    state: AppState,
    executor: crate::playback_control::PreparationExecutor,
    pub(super) preparation: plurx_core::domain::MediaSessionPreparation,
    pub(super) purpose: PreparationPurpose,
    pub(super) deferred_fel: bool,
    pub(super) verified_fel_upgrade: bool,
    /// Staged by a processed upgrade, whose viewer is shown how it ends.
    pub(super) processed_upgrade: bool,
    pub(super) owner_epoch: i64,
    // Issued only after local retained-output seal and successful prime.
    cached_recovery_owner: Option<CachedRecoveryOwner>,
    cached_accepted_wait: Option<CachedAcceptedWait>,
    planning_registration: Option<Arc<std::sync::atomic::AtomicBool>>,
    quality_intent: Option<QualityIntentIdentity>,
    cancelled: tokio_util::sync::CancellationToken,
}

fn active_prepared_successors(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, ActivePreparedSuccessor>> {
    static ACTIVE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, ActivePreparedSuccessor>>,
    > = std::sync::OnceLock::new();
    ACTIVE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn prepared_handoff_transition() -> Arc<tokio::sync::RwLock<()>> {
    static TRANSITION: std::sync::OnceLock<Arc<tokio::sync::RwLock<()>>> =
        std::sync::OnceLock::new();
    Arc::clone(TRANSITION.get_or_init(|| Arc::new(tokio::sync::RwLock::new(()))))
}

pub(in crate::http) async fn prepared_handoff_write_guard() -> tokio::sync::OwnedRwLockWriteGuard<()>
{
    prepared_handoff_transition().write_owned().await
}

/// Every playback whose ask is currently being turned into a successor, from
/// the moment the exchange spawns the candidate until that task exits by any
/// path — refused, unplannable, disabled, cancelled, or registered as an
/// `ActivePreparedSuccessor`, at which point the registry above takes over.
///
/// This exists because the work between the dispatch exchange and registration
/// is otherwise invisible. `process_preparation_candidate` reads a setting, a
/// source row, and runs `plan_preparation_candidate` — several Store awaits —
/// before anything is registered. An exchange landing inside that window has
/// neither a new dispatch nor a registry entry, and a server that answered
/// `none` there would be telling a client that is doing exactly the right
/// thing to stop waiting and reopen, which is the reopen this whole milestone
/// exists to retire.
///
/// Keyed by playback id, because that is the identity that survives the
/// session change a directed quality ask produces. The value carries the
/// desired digest the candidate is for, so a superseding ask is visible as
/// "pending, but for a different ask"; a `claim` that only this task's guard
/// matches, so a guard dropping late cannot evict a *newer* candidate's entry;
/// and a cancelled flag, because removal is the wrong signal — the task must
/// still run its own teardown, and the entry must keep naming the playback
/// until it does.
struct PendingPreparationCandidate {
    claim: u64,
    registered: Arc<std::sync::atomic::AtomicBool>,
    desired_digest: String,
    quality_intent: Option<QualityIntentIdentity>,
    cancelled: tokio_util::sync::CancellationToken,
}

fn pending_preparation_candidates(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, PendingPreparationCandidate>> {
    static PENDING: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, PendingPreparationCandidate>>,
    > = std::sync::OnceLock::new();
    PENDING.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

static NEXT_PENDING_CANDIDATE_CLAIM: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

/// RAII: a destructor rather than a call at each `return`, because
/// `process_preparation_candidate` already has nine early exits and will grow
/// more. A guard also covers the two returns no `return` statement can —
/// a panic inside the detached task, and a runtime shutdown that drops it.
pub(super) struct PendingCandidateGuard {
    playback_id: String,
    claim: u64,
    quality_intent: Option<QualityIntentIdentity>,
    registered: Arc<std::sync::atomic::AtomicBool>,
    settlement: Option<(AppState, String, i64)>,
    cancelled: tokio_util::sync::CancellationToken,
}

impl PendingCandidateGuard {
    /// Claim the slot for `playback_id`. A newer ask deliberately overwrites an
    /// older one: there is one preparation slot per playback, so the older
    /// candidate is already doomed, and leaving its digest installed would make
    /// the emit rule answer `staging` about work nobody asked for any more.
    #[cfg(test)]
    pub(super) fn begin(playback_id: &str, desired_digest: &str) -> Self {
        Self::begin_owned(playback_id, desired_digest, None)
    }

    pub(super) fn begin_control(
        state: &AppState,
        route: &MediaSessionRoute,
        request: &crate::playback_control::ControlRequestV1,
    ) -> Self {
        let mut pending = Self::begin_owned(
            &route.playback_id,
            &request.selection.desired().digest(),
            QualityIntentIdentity::from_control(request),
        );
        pending.settlement = Some((
            state.clone(),
            route.owner_node_id.clone(),
            route.owner_epoch,
        ));
        pending
    }

    fn begin_owned(
        playback_id: &str,
        desired_digest: &str,
        quality_intent: Option<QualityIntentIdentity>,
    ) -> Self {
        let claim = NEXT_PENDING_CANDIDATE_CLAIM.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let cancelled = tokio_util::sync::CancellationToken::new();
        let registered = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let previous = pending_preparation_candidates()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                playback_id.to_owned(),
                PendingPreparationCandidate {
                    claim,
                    registered: Arc::clone(&registered),
                    desired_digest: desired_digest.to_owned(),
                    quality_intent: quality_intent.clone(),
                    cancelled: cancelled.clone(),
                },
            );
        if let Some(previous) = previous {
            previous.cancelled.cancel();
        }
        Self {
            playback_id: playback_id.to_owned(),
            claim,
            quality_intent,
            registered,
            settlement: None,
            cancelled,
        }
    }

    /// Set once the successor this candidate planned is registered; see
    /// [`AcceptedAsk::planning_registration`].
    pub(super) fn registration(&self) -> Arc<std::sync::atomic::AtomicBool> {
        Arc::clone(&self.registered)
    }

    pub(super) fn cancellation_token(&self) -> tokio_util::sync::CancellationToken {
        self.cancelled.clone()
    }

    /// Whether this candidate has been superseded since it was spawned.
    ///
    /// A guard whose entry is no longer its own reads as cancelled too: the
    /// slot belongs to a newer ask, so continuing to build this one would
    /// spend an admission slot on a selection the viewer has already left.
    pub(super) fn cancelled(&self) -> bool {
        pending_preparation_candidates()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&self.playback_id)
            .is_none_or(|pending| pending.claim != self.claim || pending.cancelled.is_cancelled())
    }
}

impl Drop for PendingCandidateGuard {
    fn drop(&mut self) {
        if self.cancelled.is_cancelled()
            && !self.registered.load(std::sync::atomic::Ordering::Acquire)
        {
            if let (Some(identity), Some((state, owner, epoch))) =
                (self.quality_intent.clone(), self.settlement.clone())
            {
                if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                    runtime.spawn(async move {
                        let key = quality_cancellation_receipt_key(&identity);
                        // Planning exited before registration. Durable admission
                        // also checks this receipt, so late Store work cannot prime.
                        // Best effort: an unsettled receipt still fences the
                        // successor; settling only lets the client observe it.
                        crate::store_result::observe(
                            crate::store_result::Operation::SettleQualityCancellation,
                            crate::store_result::Discard::BestEffort,
                            state
                                .store
                                .settle_quality_cancellation(&key, &owner, epoch, unix_ms())
                                .await,
                        );
                    });
                }
            }
        }
        let mut pending = pending_preparation_candidates()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending
            .get(&self.playback_id)
            .is_some_and(|entry| entry.claim == self.claim)
        {
            pending.remove(&self.playback_id);
        }
    }
}

/// The ask a processed upgrade claims the playback's pending slot under. No
/// exchange's desired digest ever equals it, so an upgrade never makes the
/// emit rule answer `staging` about work the viewer did not ask for.
pub(super) const PROCESSED_UPGRADE_ASK: &str = "processed-upgrade";

/// Claim the playback's one pending-candidate slot for a processed upgrade,
/// only if nothing holds it: a viewer's own change in flight, or a successor
/// already registered for the playback, keeps it. Checked and claimed under
/// the one lock, so an upgrade never cancels a viewer's ask; a viewer's ask
/// arriving later overwrites (and so cancels) the upgrade's claim, exactly as
/// it would an older ask of its own.
///
/// The claim's token is a child of `run`, the upgrade's own cancellation: a
/// release or a newer session for the playback cancels the run, and with it
/// this claim, which is the token the trial races and the staged successor
/// registers under. Cancellation therefore reaches every phase through the
/// phase's own exit path, and the upgrade's future is never dropped while
/// staging holds a half-registered successor.
/// Whether the playback's one pending-candidate slot is held: by a viewer's
/// own change in flight or by a registered successor. A processed upgrade
/// waits rather than being spent against a held slot.
pub(super) fn preparation_slot_held(playback_id: &str) -> bool {
    active_prepared_successors()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values()
        .any(|active| active.preparation.playback_id == playback_id)
        || pending_preparation_candidates()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(playback_id)
            .is_some_and(|entry| !entry.cancelled.is_cancelled())
}

pub(super) fn begin_processed_upgrade(
    playback_id: &str,
    run: &tokio_util::sync::CancellationToken,
) -> Option<PendingCandidateGuard> {
    let successor_registered = active_prepared_successors()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values()
        .any(|active| active.preparation.playback_id == playback_id);
    if successor_registered {
        return None;
    }
    let claim = NEXT_PENDING_CANDIDATE_CLAIM.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let cancelled = run.child_token();
    let registered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let mut pending = pending_preparation_candidates()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if run.is_cancelled()
            || pending
                .get(playback_id)
                .is_some_and(|entry| !entry.cancelled.is_cancelled())
        {
            return None;
        }
        pending.insert(
            playback_id.to_owned(),
            PendingPreparationCandidate {
                claim,
                registered: Arc::clone(&registered),
                desired_digest: PROCESSED_UPGRADE_ASK.to_owned(),
                quality_intent: None,
                cancelled: cancelled.clone(),
            },
        );
    }
    Some(PendingCandidateGuard {
        playback_id: playback_id.to_owned(),
        claim,
        quality_intent: None,
        registered,
        settlement: None,
        cancelled,
    })
}

/// The desired digest a pending candidate is being built for, if one is.
pub(super) fn pending_candidate_for_playback(playback_id: &str) -> Option<String> {
    pending_preparation_candidates()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(playback_id)
        .filter(|pending| !pending.cancelled.is_cancelled())
        .map(|pending| pending.desired_digest.clone())
}

/// Mark a pending candidate superseded. The task observes this at its next
/// await boundary and exits through its own accounting; the entry stays until
/// its guard drops, so nothing can observe a gap in which neither this map nor
/// the active registry names the playback.
fn cancel_pending_candidate(playback_id: &str) {
    if let Some(pending) = pending_preparation_candidates()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut(playback_id)
    {
        pending.cancelled.cancel();
    }
}

/// Whether the pending candidate for this playback has been superseded, from
/// the point of view of a task building `desired_digest`.
///
/// Read once more immediately after registration: that is the one window the
/// guard's own checks cannot cover, because between a task's last await and
/// its `register_active_preparation` there is no suspension point at which it
/// could have noticed.
///
/// **Two ways to be superseded, and the flag is only one of them.** The other
/// is the ordinary one: a second quality tap on the same session activates
/// nothing, so `cancel_preparations_for_superseded_predecessor` never runs and
/// no flag is ever set — the next exchange simply dispatches again and
/// `PendingCandidateGuard::begin` *overwrites* the entry, with `cancelled`
/// false, for a different ask. A reader that looked only at the flag would let
/// that task register, arm its watch, reserve and prime a full encoder for a
/// selection the viewer had already left, and would leave two entries naming
/// one playback. This is the same "the slot is no longer mine" test
/// `PendingCandidateGuard::cancelled` makes, expressed against the digest
/// rather than the claim, because the caller here holds a `preparation` rather
/// than the guard.
///
/// An *absent* entry is not superseded: the test-only staging paths run with no
/// guard at all, and a task whose guard has already dropped has nothing left to
/// supersede. `None` for `desired_digest` is the staging path with no observed
/// selection — no evidence either way, so only the flag counts.
pub(super) fn pending_candidate_superseded(
    playback_id: &str,
    desired_digest: Option<&str>,
) -> bool {
    pending_preparation_candidates()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(playback_id)
        .is_some_and(|pending| {
            pending.cancelled.is_cancelled()
                || desired_digest.is_some_and(|asked| pending.desired_digest != asked)
        })
}

/// Whether a successor is registered and priming **for this ask**.
///
/// The digest comparison is the same one the pending-marker clause makes, and
/// for the same reason. Without it one leftover entry — a stale ask the viewer
/// left, a planned relocation, a successor whose commit never comes — answers
/// `staging` on every exchange for the rest of the playback, and a client that
/// believes it burns its whole wait and *then* reopens. That is strictly worse
/// than the `none` it would have been told without the entry: the reopen still
/// happens, just several seconds later.
///
/// An executor with no recorded ask matches. Those are the staging paths that
/// ran without an observed selection, and an absent record is no evidence
/// either way — reading it as a mismatch would answer `none` while a real
/// successor primes.
pub(super) fn has_active_preparation_for_ask(playback_id: &str, desired_digest: &str) -> bool {
    active_prepared_successors()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values()
        .any(|active| {
            active.preparation.playback_id == playback_id
                && active
                    .executor
                    .asked()
                    .is_none_or(|asked| asked == desired_digest)
        })
}

fn register_active_preparation(active: ActivePreparedSuccessor) {
    active_prepared_successors()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(active.preparation.incarnation_id.clone(), active);
}

/// Register an `ActivePreparedSuccessor` without standing up a real encoder.
///
/// The stage-only path (`stage_prepared_successor`) deliberately does not
/// register: registration lives inside the prime branch, because cancellation
/// ownership only means anything once a worker exists to cancel. A test that
/// used the stage-only path to stand in for registration would be asserting
/// against an empty registry — the cancel would "succeed" because there was
/// nothing there, which is exactly the vacuous-guard shape this programme's
/// reviews keep finding. This builds the entry the real path builds and inserts
/// it the same way, so the edge under test is the real one.
#[cfg(test)]
pub(super) fn register_test_preparation(
    state: AppState,
    executor: crate::playback_control::PreparationExecutor,
    preparation: plurx_core::domain::MediaSessionPreparation,
    purpose: PreparationPurpose,
) -> tokio_util::sync::CancellationToken {
    let cancelled = tokio_util::sync::CancellationToken::new();
    register_active_preparation(ActivePreparedSuccessor {
        state,
        executor,
        preparation,
        purpose,
        deferred_fel: false,
        verified_fel_upgrade: false,
        processed_upgrade: false,
        owner_epoch: 1,
        cached_recovery_owner: None,
        cached_accepted_wait: None,
        planning_registration: None,
        quality_intent: None,
        cancelled: cancelled.clone(),
    });
    cancelled
}

/// Arm the real foreground watch on a successor registered with
/// [`register_test_preparation`].
#[cfg(test)]
pub(super) fn arm_test_preparation_foreground_watch(staged_incarnation_id: &str) {
    arm_preparation_foreground_watch(
        active_preparation(staged_incarnation_id).expect("a registered test preparation"),
    );
}

/// Mark a registered test preparation as a verified FEL upgrade, the flag
/// `stage_prepared_successor_with_delivery_as` sets for FEL into Profile 8.
#[cfg(test)]
pub(super) fn mark_test_preparation_verified_fel(staged_incarnation_id: &str) {
    if let Some(active) = active_prepared_successors()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut(staged_incarnation_id)
    {
        active.verified_fel_upgrade = true;
    }
}

/// Mark a registered test preparation as a processed upgrade's successor, the
/// flag `stage_prepared_successor_with_delivery_as` sets for every upgrade.
#[cfg(test)]
pub(super) fn mark_test_preparation_processed_upgrade(staged_incarnation_id: &str) {
    if let Some(active) = active_prepared_successors()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut(staged_incarnation_id)
    {
        active.processed_upgrade = true;
    }
}

fn arm_preparation_foreground_watch(active: ActivePreparedSuccessor) {
    tokio::spawn(async move {
        let mut reported_cached_contention = false;
        loop {
            tokio::select! {
                () = active.cancelled.cancelled() => {
                    // A newer planning claim can cancel this token directly.
                    // If cleanup has not already taken the registry entry,
                    // this watcher owns retiring the registered successor.
                    if let Some(active) = take_active_preparation(&active.preparation.incarnation_id) {
                        settle_cancelled_preparation(active, "quality intent cancelled").await;
                    }
                    return;
                },
                () = tokio::time::sleep(Duration::from_millis(25)) => {}
            }
            if active_preparation(&active.preparation.incarnation_id).is_none() {
                return;
            }
            // Only another playback's (or an anonymous) blocked foreground
            // demand may claim this successor's capacity; see
            // `TranscodeManager::foreground_media_waiting`.
            if let Some(claim) = active
                .state
                .transcode
                .foreground_media_waiting(&active.preparation.playback_id)
            {
                // Proof is published after this watcher starts. Decide from
                // the current registered owner, atomically with taking cleanup.
                let (cancelled, contention_notice) = {
                    let mut registered = active_prepared_successors()
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    match registered.get(&active.preparation.incarnation_id) {
                        Some(current) => match cached_accepted_wait_is_current(current) {
                            Some(false) => {
                                (registered.remove(&active.preparation.incarnation_id), None)
                            }
                            Some(true) => (None, None),
                            None => {
                                let notice = (!reported_cached_contention)
                                    .then(|| {
                                        current.cached_accepted_wait.as_ref().map(|wait| {
                                            let now = unix_ms();
                                            (
                                                crate::transcode::session_log_id(
                                                    &current.preparation.session_id,
                                                ),
                                                crate::transcode::session_log_id(
                                                    &current.preparation.incarnation_id,
                                                ),
                                                wait.deadline_unix_ms.saturating_sub(now).max(0),
                                                current
                                                    .preparation
                                                    .deadline_ms
                                                    .saturating_sub(now)
                                                    .max(0),
                                            )
                                        })
                                    })
                                    .flatten();
                                (None, notice)
                            }
                        },
                        None => return,
                    }
                };
                if let Some((
                    successor,
                    preparation,
                    witness_remaining_ms,
                    preparation_remaining_ms,
                )) = contention_notice
                {
                    // One attributable product event per exact watcher, emitted
                    // outside the registry lock, not on each 25 ms busy tick.
                    reported_cached_contention = true;
                    tracing::info!(target: "plurxd::http::hls", context = "auto_prepare", phase = "cached_wait_watch",
                        outcome = "lock_contention_preserved", sample = "first_per_watcher",
                        %successor, %preparation, witness_remaining_ms, preparation_remaining_ms,
                        "Cached recovery preserves existing wait witness under lock contention");
                }
                if let Some(active) = cancelled {
                    crate::playback_control::record_preparation_foreground_claim(&claim);
                    tracing::info!(target: "plurxd::http::hls", context = "auto_prepare",
                        phase = "foreground_watch", outcome = "foreground_claimed",
                        successor = %crate::transcode::session_log_id(&active.preparation.session_id),
                        preparation = %crate::transcode::session_log_id(&active.preparation.incarnation_id),
                        playback = %crate::transcode::session_log_id(&active.preparation.playback_id),
                        claim_purpose = claim.purpose, claim_owner = %claim.owner.log_label(),
                        "Blocked foreground demand claimed prepared successor capacity");
                    settle_cancelled_preparation(
                        active,
                        "foreground playback claimed prepared capacity",
                    )
                    .await;
                    return;
                }
            }
        }
    });
}

pub(super) fn active_preparation(staged_incarnation_id: &str) -> Option<ActivePreparedSuccessor> {
    active_prepared_successors()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(staged_incarnation_id)
        .cloned()
}

/// Whether a processed upgrade's successor for `predecessor` is registered.
pub(super) fn upgrade_successor_registered(predecessor: &str) -> bool {
    active_prepared_successors()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values()
        .any(|active| {
            active.processed_upgrade
                && active.preparation.expected_predecessor_incarnation_id == predecessor
        })
}

impl ActivePreparedSuccessor {
    /// The actor must independently complete Prime and activate this slot
    /// before it can announce the peer or accept a viewer commit.
    pub(super) fn matches_deferred_fel_stage(&self, route: &MediaSessionRoute) -> bool {
        self.deferred_fel && self.matches_staged_route(route)
    }

    pub(super) fn matches_verified_fel_upgrade(&self, route: &MediaSessionRoute) -> bool {
        self.verified_fel_upgrade && self.matches_staged_route(route)
    }

    fn matches_staged_route(&self, route: &MediaSessionRoute) -> bool {
        let preparation = &self.preparation;
        !self.cancelled.is_cancelled()
            && preparation.deadline_ms > unix_ms()
            && preparation.incarnation_id == route.incarnation_id
            && preparation.session_id == route.session_id
            && preparation.owner_node_id == route.owner_node_id
            && self.owner_epoch == route.owner_epoch
            && preparation.playback_id == route.playback_id
            // A primed successor's capture seals before it is offered, which
            // rewrites both values; the sealed row is still this stage's own.
            && plurx_core::store::PreparedOutputSeal::reserved_json_matches(preparation, route)
    }
}

pub(super) fn take_active_preparation(
    staged_incarnation_id: &str,
) -> Option<ActivePreparedSuccessor> {
    active_prepared_successors()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(staged_incarnation_id)
}

fn take_active_preparations_for_playback(playback_id: &str) -> Vec<ActivePreparedSuccessor> {
    take_active_preparations_where(|successor| successor.preparation.playback_id == playback_id)
}

/// Remove, under one registry lock, every staged successor `matches` names.
fn take_active_preparations_where(
    matches: impl Fn(&ActivePreparedSuccessor) -> bool,
) -> Vec<ActivePreparedSuccessor> {
    let mut active = active_prepared_successors()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let incarnation_ids = active
        .iter()
        .filter(|(_, successor)| matches(successor))
        .map(|(incarnation_id, _)| incarnation_id.clone())
        .collect::<Vec<_>>();
    incarnation_ids
        .into_iter()
        .filter_map(|incarnation_id| active.remove(&incarnation_id))
        .collect()
}

pub(super) async fn settle_cancelled_preparation(
    active: ActivePreparedSuccessor,
    reason: &'static str,
) {
    let _ = take_active_preparation(&active.preparation.incarnation_id);
    if active.processed_upgrade {
        super::processed_upgrade::report_withdrawn_successor(
            &active.preparation.expected_predecessor_incarnation_id,
            reason,
        );
    }
    crate::playback_control::record_preparation_cancelled(reason);
    active.cancelled.cancel();
    active.state.link_receipts.retire_staged(
        &active.preparation.session_id,
        &active.preparation.incarnation_id,
    );
    let deadline = tokio::time::Instant::now() + PREPARATION_SETTLEMENT_RETRY_BUDGET;
    let mut delay = PREPARATION_SETTLEMENT_RETRY_MIN;
    let durable_settled = loop {
        let now_ms = unix_ms();
        let settled = match active
            .executor
            .abort(&active.preparation.incarnation_id, now_ms)
            .await
        {
            Ok(true) => true,
            Ok(false) => active
                .executor
                .discard_reserved(&active.preparation.incarnation_id, now_ms)
                .await
                .is_ok_and(|discarded| discarded),
            Err(_) => false,
        };
        if settled || tokio::time::Instant::now() >= deadline {
            break settled;
        }
        tokio::time::sleep(delay).await;
        delay = delay
            .saturating_mul(2)
            .min(PREPARATION_SETTLEMENT_RETRY_MAX);
    };
    let retired = retire_prepared_worker(
        &active.state,
        &active.preparation.owner_node_id,
        &active.preparation.incarnation_id,
        &active.preparation.session_id,
        active.owner_epoch,
        reason,
        active.deferred_fel,
    )
    .await;
    if durable_settled && retired {
        if let Some(identity) = active.quality_intent.as_ref() {
            let key = quality_cancellation_receipt_key(identity);
            // Best effort: the durable cancellation already fences the
            // successor; settling only lets the client observe `cancelled`.
            crate::store_result::observe(
                crate::store_result::Operation::SettleQualityCancellation,
                crate::store_result::Discard::BestEffort,
                active
                    .state
                    .store
                    .settle_quality_cancellation(
                        &key,
                        &active.preparation.expected_predecessor_owner_node_id,
                        active.preparation.expected_predecessor_owner_epoch,
                        unix_ms(),
                    )
                    .await,
            );
        }
    }
}

/// The incumbent a staged successor was prepared to replace has ended. That
/// successor can never commit, so free its worker, reconstruction slot and
/// durable row now rather than at its deadline. A committed successor already
/// left the registry when it committed, so it is never found here; the same
/// registry transfer keeps an in-flight commit or abort the owner of its entry.
pub(super) fn cancel_preparations_for_released_incumbent(incumbent_incarnation_id: &str) {
    let orphaned = take_active_preparations_where(|successor| {
        successor.preparation.expected_predecessor_incarnation_id == incumbent_incarnation_id
    });
    for successor in orphaned {
        tracing::info!(
            target: "plurxd::http::hls",
            successor = %crate::transcode::session_log_id(&successor.preparation.session_id),
            "prepared successor retired: the session it was staged to replace was released"
        );
        spawn_cancelled_preparation(successor, "incumbent released before commit");
    }
}

fn spawn_cancelled_preparation(active: ActivePreparedSuccessor, reason: &'static str) {
    active.cancelled.cancel();
    // A successor that will never present has no upgrade to wait for.
    super::processed_upgrade::cancel_for_session(&active.preparation.session_id);
    tokio::spawn(settle_cancelled_preparation(active, reason));
}

pub(super) fn quality_preparation_identity(playback_id: &str) -> Option<QualityIntentIdentity> {
    if let Some(identity) = pending_preparation_candidates()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(playback_id)
        .and_then(|pending| pending.quality_intent.clone())
    {
        return Some(identity);
    }
    active_prepared_successors()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values()
        .find(|active| active.preparation.playback_id == playback_id)
        .and_then(|active| active.quality_intent.clone())
}

pub(super) fn cancel_quality_preparation(
    playback_id: &str,
    identity: &QualityIntentIdentity,
) -> bool {
    let pending_found = {
        let pending = pending_preparation_candidates()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pending
            .get(playback_id)
            .filter(|candidate| candidate.quality_intent.as_ref() == Some(identity))
            .is_some_and(|candidate| {
                candidate.cancelled.cancel();
                true
            })
    };
    let matches = {
        let mut active = active_prepared_successors()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ids = active
            .iter()
            .filter(|(_, candidate)| {
                candidate.preparation.playback_id == playback_id
                    && candidate.quality_intent.as_ref() == Some(identity)
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        ids.into_iter()
            .filter_map(|id| active.remove(&id))
            .collect::<Vec<_>>()
    };
    let found = pending_found || !matches.is_empty();
    for active in matches {
        spawn_cancelled_preparation(active, "quality intent cancelled");
    }
    found
}

fn same_accepted_quality_intent(
    admitted: &QualityIntentIdentity,
    current: &QualityIntentIdentity,
) -> bool {
    admitted.generation == current.generation
        && admitted.control_epoch == current.control_epoch
        && admitted.client_instance_id == current.client_instance_id
        && admitted.lifetime_id == current.lifetime_id
        && admitted.recipe_revision == current.recipe_revision
        && current.accepted_sequence >= admitted.accepted_sequence
}

fn record_cached_recovery_owner_if_registered(
    expected: &ActivePreparedSuccessor,
    owner: (crate::vodserve::ResponseOwner, bool),
) {
    let mut registered = active_prepared_successors()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(current) = registered
        .get_mut(&expected.preparation.incarnation_id)
        .filter(|current| {
            current.preparation.session_id == expected.preparation.session_id
                && current.preparation.principal == expected.preparation.principal
                && current.preparation.playback_id == expected.preparation.playback_id
                && current.preparation.request_fingerprint
                    == expected.preparation.request_fingerprint
                && current.preparation.expected_predecessor_incarnation_id
                    == expected.preparation.expected_predecessor_incarnation_id
                && current.preparation.expected_predecessor_owner_epoch
                    == expected.preparation.expected_predecessor_owner_epoch
                && current.preparation.owner_node_id == expected.preparation.owner_node_id
                && current.preparation.deadline_ms == expected.preparation.deadline_ms
                && current.quality_intent == expected.quality_intent
                && match (
                    &current.planning_registration,
                    &expected.planning_registration,
                ) {
                    (Some(current), Some(expected)) => Arc::ptr_eq(current, expected),
                    (None, None) => true,
                    _ => false,
                }
                && !current.cancelled.is_cancelled()
        })
    {
        current.cached_recovery_owner = Some(CachedRecoveryOwner {
            owner: owner.0,
            bootstrap: owner.1,
        });
    }
}

fn cached_recovery_matches_accepted_wait(
    active: &ActivePreparedSuccessor,
    route: &MediaSessionRoute,
    request: &crate::playback_control::ControlRequestV1,
    deadline_unix_ms: i64,
) -> Option<bool> {
    let now = unix_ms();
    let Some(owner) = active.cached_recovery_owner.as_ref() else {
        return Some(false);
    };
    let Some(identity) = active.quality_intent.as_ref() else {
        return Some(false);
    };
    let Some(current) = QualityIntentIdentity::from_control(request) else {
        return Some(false);
    };
    let Ok(recipe) = serde_json::from_str::<RemoteStartRequest>(&active.preparation.recipe_json)
    else {
        return Some(false);
    };
    let selection_matches = match request.selection.quality {
        crate::playback_control::QualitySelection::Auto { candidate_id: Some(candidate), height } => {
            recipe.candidate_id == Some(candidate)
                && height.is_none_or(|height| matches!(recipe.request.kind,
                    crate::transcode::SessionKind::Transcode { height: expected } if height == expected))
        }
        crate::playback_control::QualitySelection::Auto { candidate_id: None, height: None } => owner.bootstrap,
        _ => false,
    };
    let matches = request.demand == crate::playback_control::PlaybackDemand::Active
        && matches!(
            request.render_state,
            crate::playback_control::RenderState::Waiting
                | crate::playback_control::RenderState::Stalled
        )
        && deadline_unix_ms > now
        && active.preparation.deadline_ms > now
        && !active.cancelled.is_cancelled()
        && matches!(active.purpose, PreparationPurpose::SelectionChange)
        && active.preparation.owner_node_id == active.state.node_id
        && active.preparation.expected_predecessor_incarnation_id == route.incarnation_id
        && active.preparation.expected_predecessor_owner_node_id == route.owner_node_id
        && active.preparation.expected_predecessor_owner_epoch == route.owner_epoch
        && active.preparation.principal == route.principal
        && active.preparation.playback_id == route.playback_id
        && same_accepted_quality_intent(identity, &current)
        && selection_matches;
    if !matches {
        return Some(false);
    }
    active
        .state
        .transcode
        .prepared_cached_recovery_is_live(&active.preparation, &owner.owner)
}

fn cached_accepted_wait_is_current(active: &ActivePreparedSuccessor) -> Option<bool> {
    let Some(wait) = active.cached_accepted_wait.as_ref() else {
        return Some(false);
    };
    if !wait.fence.still_live() {
        return Some(false);
    }
    let reader = cached_recovery_matches_accepted_wait(
        active,
        &wait.route,
        &wait.request,
        wait.deadline_unix_ms,
    );
    // Observe both independent probes: a definite Playing/owner change must
    // still revoke the witness when the reader table happens to be busy.
    let accepted = active.state.transcode.cached_prepared_wait_is_current(
        &wait.route.session_id,
        &active.preparation.incarnation_id,
        &wait.fence,
        wait.request.intent.as_ref(),
    );
    match (reader, accepted) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

pub(super) fn cancel_preparations_for_incumbent_wait(
    playback_id: &str,
    accepted: Option<(
        &MediaSessionRoute,
        &crate::playback_control::ControlRequestV1,
        i64,
    )>,
) {
    let kept_change = accepted
        .and_then(|(_, request, _)| crate::playback_control::change_to_keep_through_wait(request));
    // Decide while entries stay registered. A cached keeper may still share
    // its token with the pending guard until the candidate task returns.
    let cancelled = {
        let mut registered = active_prepared_successors()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let keep = registered
            .iter_mut()
            .filter_map(|(id, active)| {
                if active.preparation.playback_id != playback_id {
                    return None;
                }
                let (route, request, deadline) = accepted?;
                if kept_change.is_some()
                    && active.executor.asked() == kept_change.as_deref()
                    && matches!(active.purpose, PreparationPurpose::SelectionChange)
                    && !active.processed_upgrade
                {
                    return Some((id.clone(), active.planning_registration.clone()));
                }
                let fresh = (route.owner_node_id == active.state.node_id
                    && cached_recovery_matches_accepted_wait(active, route, request, deadline)
                        == Some(true))
                .then(|| {
                    active.state.transcode.cached_prepared_wait_fence(
                        route,
                        &active.preparation.incarnation_id,
                        request,
                    )
                })
                .flatten()
                .flatten();
                if let Some(fence) = fresh {
                    // Only exact current acceptance may renew the witness.
                    active.cached_accepted_wait = Some(CachedAcceptedWait {
                        route: route.clone(),
                        request: request.clone(),
                        deadline_unix_ms: deadline.min(active.preparation.deadline_ms),
                        fence,
                    });
                } else {
                    // Any older HTTP continuation may arrive after a current
                    // owner/intent has published its own accepted wait witness.
                    // Its request is not current authority: retain only the
                    // independently proved bounded witness, without renewal.
                    // Contention preserves only this existing bounded witness; it
                    // cannot mint or renew one. Missing/expired/changed authority refuses;
                    // accepted=None never reaches this branch.
                    if cached_accepted_wait_is_current(active) == Some(false) {
                        return None;
                    }
                }
                Some((id.clone(), active.planning_registration.clone()))
            })
            .collect::<Vec<_>>();
        {
            let mut pending = pending_preparation_candidates()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(candidate) = pending.get_mut(playback_id) {
                let same_keeper = keep.iter().any(|(_, registration)| {
                    registration.as_ref().is_some_and(|registration| {
                        Arc::ptr_eq(registration, &candidate.registered)
                    })
                });
                let kept = kept_change.as_deref() == Some(candidate.desired_digest.as_str());
                if !same_keeper && !kept {
                    candidate.cancelled.cancel();
                }
            }
        }
        let ids = registered
            .iter()
            .filter(|(id, active)| {
                active.preparation.playback_id == playback_id
                    && !keep.iter().any(|(kept, _)| kept == *id)
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        ids.into_iter()
            .filter_map(|id| registered.remove(&id))
            .collect::<Vec<_>>()
    };
    for active in cancelled {
        spawn_cancelled_preparation(active, "incumbent playback needed prepared capacity");
    }
}

/// The client went around the handoff — it created a new session for this
/// playback instead of committing the one being prepared — so the successor
/// has no viewer. Free the worker now rather than at the 330 s deadline, and
/// mark a pending candidate that has not reached the registry yet.
///
/// Two outcomes were being paid for before this existed, both bad: on a node
/// with encoder headroom the orphan encodes for the full deadline for nobody;
/// on a node at its hardware session cap the reopen's own live create tears the
/// successor down as "foreground playback claimed prepared capacity" and counts
/// it as a refusal, which is what the fleet's `staged_total{refused}` has
/// actually been measuring.
///
/// `keep` is the activating route's incarnation id. The one successor that must
/// survive its own predecessor's retirement is the committed one. Commit
/// already removes that registry entry before this can run, so today the guard
/// is never the only thing standing between a committed successor and
/// cancellation — but ordering is not a contract, and the guard is what makes
/// it structural.
pub(super) fn cancel_preparations_for_superseded_predecessor(
    playback_id: &str,
    keep: Option<&str>,
) {
    super::processed_upgrade::cancel_for_playback(playback_id, keep);
    cancel_pending_candidate(playback_id);
    for active in take_active_preparations_for_playback(playback_id) {
        if keep.is_some_and(|keep| keep == active.preparation.incarnation_id) {
            register_active_preparation(active);
            continue;
        }
        spawn_cancelled_preparation(active, "predecessor superseded by a new session");
    }
}

pub(in crate::http) async fn abort_disabled_prepared_handoffs() {
    let active = {
        let mut active = active_prepared_successors()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        active
            .drain()
            .map(|(_, preparation)| preparation)
            .collect::<Vec<_>>()
    };
    for preparation in active {
        settle_cancelled_preparation(preparation, "prepared handoff disabled").await;
    }
}

pub(in crate::http) fn cancel_prepared_handoff_work() {
    let active = {
        let mut active = active_prepared_successors()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        active
            .drain()
            .map(|(_, preparation)| preparation)
            .collect::<Vec<_>>()
    };
    for preparation in active {
        spawn_cancelled_preparation(preparation, "prepared handoff disabled");
    }
}

struct ReservedPreparationGuard {
    active: Option<ActivePreparedSuccessor>,
}

impl ReservedPreparationGuard {
    fn new(active: ActivePreparedSuccessor) -> Self {
        Self {
            active: Some(active),
        }
    }

    fn active(&self) -> &ActivePreparedSuccessor {
        self.active.as_ref().expect("armed preparation guard")
    }

    fn disarm(mut self) -> ActivePreparedSuccessor {
        self.active.take().expect("armed preparation guard")
    }
}

impl Drop for ReservedPreparationGuard {
    fn drop(&mut self) {
        if let Some(active) = self.active.take() {
            let _ = take_active_preparation(&active.preparation.incarnation_id);
            spawn_cancelled_preparation(active, "prepared successor ownership was cancelled");
        }
    }
}

/// How a reservation that did not produce a guard ended.
enum ReservationEnd {
    Refused(PreparationStageRefusal),
    /// The reservation answered `false` because an outside cancellation (a
    /// foreground watch, a newer claim) had already landed: not a refusal.
    Cancelled,
}

async fn reserve_preparation_before(
    active: ActivePreparedSuccessor,
) -> Result<ReservedPreparationGuard, ReservationEnd> {
    let (send, receive) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let result = active.executor.reserve(&active.preparation).await;
        match result {
            Ok(true) => {
                let _ = send.send(Ok(ReservedPreparationGuard::new(active)));
            }
            refused => {
                // Read before the settlement below, which cancels this same
                // token itself and would make every refusal look cancelled.
                let cancelled = matches!(refused, Ok(false)) && active.cancelled.is_cancelled();
                let end = if cancelled {
                    ReservationEnd::Cancelled
                } else if refused.is_err() {
                    ReservationEnd::Refused(PreparationStageRefusal::ReservationError)
                } else {
                    ReservationEnd::Refused(PreparationStageRefusal::ReservationRefused)
                };
                // Keep the original cleanup-before-return ordering. The outer
                // budget covers reservation and this exact owner's settlement.
                settle_cancelled_preparation(active, "prepared successor reservation refused")
                    .await;
                let _ = send.send(Err(end));
            }
        }
    });
    match tokio::time::timeout(PREPARATION_STORE_BUDGET, receive).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(ReservationEnd::Refused(
            PreparationStageRefusal::ReservationTaskClosed,
        )),
        Err(_) => Err(ReservationEnd::Refused(
            PreparationStageRefusal::ReservationSettlementDeadline,
        )),
    }
}

async fn activate_preparation_before(
    guard: ReservedPreparationGuard,
) -> Result<ReservedPreparationGuard, PreparationStageRefusal> {
    let (send, receive) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let active = guard.active();
        let result = active.executor.activate_reserved(&active.preparation).await;
        match result {
            Ok(true) => {
                let _ = send.send(Ok(guard));
            }
            refused => {
                let reason = if refused.is_err() {
                    PreparationStageRefusal::ActivationError
                } else {
                    PreparationStageRefusal::ActivationRefused
                };
                // Publish the observed failure before this guard's own cleanup
                // cancels the child. A closed receiver still drops the same guard.
                let _ = send.send(Err(reason));
                drop(guard);
            }
        }
    });
    match tokio::time::timeout(PREPARATION_STORE_BUDGET, receive).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(PreparationStageRefusal::ActivationTaskClosed),
        Err(_) => Err(PreparationStageRefusal::ActivationDeadline),
    }
}

/// Last delivered selection of each *playback*, so a session that replaces
/// another can be measured against the one it replaced.
///
/// This exists because of what lab6 measured on 2026-09-02: 949 accepted
/// exchanges and one recorded decision. `ControlState::last_selection` sees a
/// selection change only *within* one session, and Apple does not change a
/// selection within a session — `PlayerController.selectQuality` calls
/// `reopen`, whose own comment says the replacement "intentionally removes the
/// older session". So a viewer's quality change arrives as a brand-new session
/// with no predecessor to differ from, and the gate is false by construction.
///
/// The seam M6 is actually about is therefore the replacement, not the
/// exchange — which is the whole point of the milestone: today a quality
/// change tears the session down, and M6 exists so that it does not.
///
/// **Keyed by playback id, not by `previous_session_id`.** That field is set
/// only on a stall reopen — `PlayerController.swift` builds it exclusively
/// from a `StallReopenTicket` — so a viewer's quality change carries none, and
/// a gate that required one alongside "not a stall" could never fire at all.
/// The playback id is what actually survives the replacement: the reopen
/// comment says the two sessions "share a playback ID".
pub(super) static DELIVERED_SELECTIONS: std::sync::Mutex<Option<DeliveredSelections>> =
    std::sync::Mutex::new(None);

/// Bounded FIFO of `playback id -> the session serving it and what it was last
/// delivering`.
///
/// Process-local and best-effort by construction: a replacement served by a
/// different node measures nothing, which understates the count and never
/// misreports one. Bounded because a long-lived node serves unboundedly many
/// sessions; the oldest is dropped, and dropping one costs a measurement.
#[derive(Default)]
pub(super) struct DeliveredSelections {
    pub(super) by_playback: std::collections::HashMap<String, RememberedDelivery>,
    pub(super) order: std::collections::VecDeque<String>,
}

/// What one playback was last seen delivering, and by which session.
#[derive(Clone)]
pub(super) struct RememberedDelivery {
    session: String,
    /// The file the predecessor was serving.
    ///
    /// A playback id outlives the film. Apple's `PlayerController` mints one
    /// per `PlayerView` and autoplay-next is a `stop()`-then-`start()` on the
    /// same controller, so episode N and N+1 share it — and
    /// `EffectiveSelection` carries no file identity, so without this an
    /// episode boundary is indistinguishable from a viewer changing quality.
    /// On a series binge that would be the *dominant* source of replacement
    /// measurements, and a later slice acting on this seam would stage a
    /// "seamless handoff" across a film boundary.
    file_id: i64,
    /// What the viewer had asked for, as distinct from what was delivered.
    ///
    /// The client reopens for its own reasons that are not viewer intent: a
    /// Dolby Vision fallback to the HDR10 base or to a compatibility
    /// transcode, a burn-in retry, a failure retry, an out-of-window seek.
    /// Those change the *delivered* recipe on exactly the two axes whose
    /// counts are the evidence for or against widening `PREPARED_AXIS`, while
    /// the viewer asked for nothing. Only `reopen_reason: Some(Stall)` is
    /// declared on the wire, so the honest discriminator is this: M6 prepares
    /// for a change the client *asked for*, and an unchanged ask is not one.
    asked: crate::playback_control::ClientSelection,
    selection: crate::playback_control::EffectiveSelection,
    grade: crate::playback_control::GradeIntent,
}

/// Enough for every playback a node serves in the window a viewer might change
/// quality in, and small enough to be invisible.
pub(super) const MAX_REMEMBERED_SELECTIONS: usize = 512;

/// Remember what this playback is delivering; answer what it was delivering
/// under the session this one replaced.
///
/// One lock, one pass. Answers `Some` exactly when the playback is already
/// known **and a different session is now serving it** — which is a
/// replacement, and is the only shape a viewer's quality change takes. Later
/// exchanges of the same session re-record and answer `None`, so one change is
/// counted once rather than for the life of the session.
pub(super) fn remember_delivered_selection(
    playback: &str,
    session: &str,
    file_id: i64,
    asked: &crate::playback_control::ClientSelection,
    delivered: &crate::playback_control::EffectiveSelection,
    grade: crate::playback_control::GradeIntent,
) -> Option<(
    crate::playback_control::EffectiveSelection,
    crate::playback_control::GradeIntent,
)> {
    let Ok(mut guard) = DELIVERED_SELECTIONS.lock() else {
        // A poisoned lock costs measurements, never an exchange.
        return None;
    };
    let table = guard.get_or_insert_with(DeliveredSelections::default);
    let replaced = match table.by_playback.get(playback) {
        // A replacement worth measuring is a *different session*, serving the
        // *same film*, because the viewer *asked for something else*. Drop any
        // one of those three and the count fills with things no viewer did:
        // an episode boundary, or the client's own recovery reopen.
        Some(held)
            if held.session != session && held.file_id == file_id && &held.asked != asked =>
        {
            Some((held.selection.clone(), held.grade))
        }
        Some(_) => None,
        None => {
            table.order.push_back(playback.to_owned());
            None
        }
    };
    // Most-recently-touched, not first-seen. Insertion order would evict the
    // two-hour film first, and mid-film is exactly when a viewer changes
    // quality — the entry most worth keeping would be the first one dropped.
    table.order.retain(|held| held != playback);
    table.order.push_back(playback.to_owned());
    while table.order.len() > MAX_REMEMBERED_SELECTIONS {
        if let Some(evicted) = table.order.pop_front() {
            table.by_playback.remove(&evicted);
        }
    }
    table.by_playback.insert(
        playback.to_owned(),
        RememberedDelivery {
            session: session.to_owned(),
            file_id,
            asked: asked.clone(),
            selection: delivered.clone(),
            grade,
        },
    );
    replaced
}

/// Everything one exchange said, gathered for the detached preparation path.
///
/// A struct rather than eight parameters: these are all *one exchange's*
/// answer, they are always passed together, and the spawned task has no reason
/// to be able to take them from different exchanges.
#[derive(Clone, Copy, Debug)]
pub(super) enum PreparationPurpose {
    SelectionChange,
    PlannedRelocation(crate::serving_fence::PlannedOutageFenceToken),
}

pub(super) struct PreparationCandidateInputs {
    pub(super) accepted_observation: Option<super::prepared_link::AcceptedObservation>,
    /// The live session this exchange belongs to. Staging needs it twice: to
    /// reach the actor that owns the one successor slot, and to name the
    /// predecessor the commit CAS will fence against.
    pub(super) session_id: String,
    pub(super) route: MediaSessionRoute,
    pub(super) recipe: RemoteStartRequest,
    pub(super) planning_caps: Option<plurx_core::playback::DeviceCaps>,
    pub(super) planning_overrides: Option<CreateOverrides>,
    pub(super) selection: crate::playback_control::ClientSelection,
    pub(super) observed_download_bps: Option<u64>,
    pub(super) delivered: crate::playback_control::EffectiveSelection,
    pub(super) delivered_bps: Option<i64>,
    pub(super) capabilities: Option<crate::playback_control::DynamicCapabilities>,
    pub(super) platform: crate::playback_control::ClientPlatform,
    pub(super) purpose: PreparationPurpose,
    /// Where the viewer actually is, in absolute film time, according to the
    /// envelope this exchange **accepted**.
    ///
    /// Captured here rather than read from the route because only the envelope
    /// knows it. A route carries `fetched_through_ms`, which is a high-water
    /// fetch frontier: it advances to the *end* of a segment the moment the
    /// client asks for it, clients prefetch and retry, and after a backward
    /// seek it stays far ahead of the playhead. Staging from it hands the
    /// viewer a successor that begins past film they have not watched.
    ///
    /// `seek_target_ms` wins over `position_ms` for the same reason
    /// [`ControlRequestV1::validate`] anchors the buffer on it: while a seek is
    /// in flight the reported position is still the old one, and the target is
    /// where this viewer is going.
    ///
    /// Already absolute — the control plane's positions are source-timeline
    /// values, not offsets into this session — so nothing downstream may add
    /// `media_origin_ms` to it.
    ///
    /// Bounded at the seam by the film's own duration, not by `validate`:
    /// validation allows a target duration of slack past the end so a client
    /// reporting the final segment's end is not refused, and that is not a
    /// place a successor may begin.
    pub(super) accepted_film_time_ms: i64,
}

/// Refresh only ordinary decoder evidence, preserving the selected muxed
/// decoder from the accepted full caps on a same-track successor.
pub(super) fn retain_prepared_audio_caps(
    caps: &mut plurx_core::playback::DeviceCaps,
    predecessor: &crate::transcode::SessionRequest,
    claim: &plurx_core::playback::audio::AudioClaim,
    audio_index: Option<i64>,
    audio_offset_ms: i64,
) {
    let muxed_decoder = (claim.muxed_copy.is_some()
        && !predecessor.split_audio
        && audio_index == predecessor.audio_index
        && audio_offset_ms == predecessor.audio_offset_ms)
        .then(|| {
            predecessor
                .audio_delivery
                .as_ref()
                .and_then(plurx_core::playback::audio::AudioDelivery::muxed_fmp4_copy_codec)
        })
        .flatten()
        .filter(|codec| {
            caps.audio
                .iter()
                .any(|n| n.trim().eq_ignore_ascii_case(codec))
        });
    caps.audio = claim.decoders.clone();
    caps.audio.extend(muxed_decoder.map(str::to_owned));
    caps.audio_sinks = claim.sinks.clone();
}

/// Re-run the same capability-aware planning used by ordinary create.
///
/// A prepared successor is a new playable recipe, not an edit to the current
/// encoder. In particular, Original may move a transcode back to direct/remux,
/// and a compound quality/track/subtitle request must be resolved once as a
/// whole. Recipes written before the durable response sidecar was retained use
/// the legacy edit path so an upgrade never guesses capabilities that the
/// client did not provide.
pub(super) fn preserve_prepared_audio(
    predecessor: &crate::transcode::SessionRequest,
    candidate: &mut crate::transcode::SessionRequest,
    source: &MediaFile,
) -> Result<(), ApiError> {
    use plurx_core::playback::audio::{AudioAction, AudioClaim, AudioRoute};
    // Preserve the negotiated transport across a finite VOD successor.
    candidate.split_audio = predecessor.split_audio;
    candidate.prepare_vod_copy_layout();
    let full_encode = matches!(
        candidate.kind,
        crate::transcode::SessionKind::Transcode { .. }
    ) && candidate.presentation == crate::transcode::Presentation::Vod;
    let keeps_muxed_copy = matches!(candidate.kind, crate::transcode::SessionKind::Copy { .. })
        && !candidate.split_audio;
    if !keeps_muxed_copy {
        candidate.audio_claim = candidate
            .audio_claim
            .take()
            .and_then(AudioClaim::without_muxed_copy);
    }
    let same_track_and_route = candidate.audio_index == predecessor.audio_index
        && candidate.audio_claim == predecessor.audio_claim
        && candidate.audio_offset_ms == predecessor.audio_offset_ms;
    let predecessor_muxed_copy = predecessor
        .audio_delivery
        .as_ref()
        .and_then(plurx_core::playback::audio::AudioDelivery::muxed_fmp4_copy_codec)
        .is_some();
    // A lossless encode is qualified per player (its sink's declared
    // `lossless_encode_layouts`), so it is re-resolved under today's rules
    // rather than inherited: a predecessor planned before the declaration
    // existed would otherwise carry FLAC to a player that never tested it.
    let predecessor_lossless_encode = predecessor
        .audio_delivery
        .as_ref()
        .is_some_and(|audio| audio.transcodes() && !audio.is_lossy_encode());
    if same_track_and_route
        && !full_encode
        && !predecessor_lossless_encode
        && (!predecessor_muxed_copy || keeps_muxed_copy)
    {
        candidate.audio_delivery = predecessor.audio_delivery.clone();
    } else if let Some(claim) = &candidate.audio_claim {
        let selected = candidate
            .audio_index
            .and_then(|index| {
                source
                    .audio_streams
                    .iter()
                    .find(|track| track.index == index)
            })
            .or_else(|| source.audio_streams.first());
        candidate.audio_delivery = Some(plurx_core::playback::audio::resolve_program_audio(
            &source.audio_streams,
            &source.audio_equivalence,
            selected,
            &claim.profile(),
            if full_encode {
                AudioRoute::EncodedVod
            } else if keeps_muxed_copy {
                claim.muxed_copy_route()
            } else if matches!(candidate.kind, crate::transcode::SessionKind::Copy { .. }) {
                AudioRoute::Progressive
            } else {
                AudioRoute::RollingHls
            },
            candidate.audio_offset_ms,
        ));
    }
    // An encoded parent can project a separately indexed source copy.
    // Compare the reserved presentation and keep the paired producer intact.
    if !plurx_core::playback::audio::AudioDelivery::splice_compatible(
        predecessor.audio_delivery.as_ref(),
        predecessor.audio_index,
        candidate.prepared_audio_delivery(source).as_ref(),
        candidate.audio_index,
        &source.audio_streams,
    ) {
        return Err(ApiError::typed(
            StatusCode::UNPROCESSABLE_ENTITY,
            "prepared_output_unsupported",
            "the audio decoder configuration changed; reopen instead of switching a prepared successor",
        ));
    }
    if let (crate::transcode::SessionKind::Copy { aac, .. }, Some(audio)) =
        (&mut candidate.kind, &candidate.audio_delivery)
    {
        *aac = matches!(audio.action, AudioAction::Encode { .. });
    }
    Ok(())
}

/// Preserve the actual user quality mode. A delayed enhancement can pin an
/// Auto representation, but cannot manufacture Manual or Original intent.
pub(super) fn qualified_upgrade_selection(
    selection: &crate::playback_control::ClientSelection,
    height: u32,
    candidate: Option<plurx_core::playback::candidate::CandidateId>,
) -> crate::playback_control::ClientSelection {
    let mut selection = selection.clone();
    if matches!(
        selection.quality,
        crate::playback_control::QualitySelection::Auto { .. }
    ) {
        selection.quality = crate::playback_control::QualitySelection::Auto {
            height: Some(i64::from(height)),
            candidate_id: candidate,
        };
    }
    selection
}

pub(super) enum QualifiedUpgradeReplanError {
    Retry,
    Terminal(String),
}

impl From<&str> for QualifiedUpgradeReplanError {
    fn from(reason: &str) -> Self {
        Self::Terminal(reason.to_owned())
    }
}

/// Re-resolve a completed FEL qualification against the current authority and
/// this exchange's actual user selection. The old binding is never patched:
/// qualification changes probe_json, so every candidate/recipe identity must
/// come from the normal planner again.
#[allow(clippy::too_many_arguments)]
pub(super) async fn replan_qualified_upgrade(
    state: &AppState,
    route: &MediaSessionRoute,
    predecessor: &RemoteStartRequest,
    selection: &crate::playback_control::ClientSelection,
    delivered: &crate::playback_control::EffectiveSelection,
    capabilities: Option<&crate::playback_control::DynamicCapabilities>,
    source: &MediaFile,
    previous_target_height: u32,
) -> Result<crate::transcode::SessionRequest, QualifiedUpgradeReplanError> {
    let mut recipe = predecessor.clone();
    if let Ok(start) = serde_json::from_str::<StartResponse>(&route.response_json) {
        if let Some(audio) = start.delivered_audio {
            recipe.request.audio_delivery = Some(audio);
        }
    }
    use crate::playback_control::QualitySelection;
    use plurx_core::playback::candidate::CandidateRoute;
    let native_split = state
        .transcode
        .native_split_owns_fel(&route.session_id)
        .await;
    let ordinary = recipe
        .candidate_catalog
        .as_ref()
        .map(|catalog| &catalog.candidate)
        .or_else(|| {
            recipe
                .request
                .candidate_context
                .as_ref()
                .map(|context| &context.selected_candidate)
        })
        .filter(|candidate| {
            matches!(selection.quality, QualitySelection::Auto { .. })
                && recipe.request.presentation == crate::transcode::Presentation::Vod
                && !candidate.processed_dv
                && candidate.route == CandidateRoute::Remux
        });
    if native_split && ordinary.is_none() {
        return Err("native splice qualification has no exact incumbent Auto copy".into());
    }
    if ordinary.is_some_and(|candidate| {
        !candidate.identity_matches()
            || candidate.target_height != previous_target_height
            || recipe.candidate_id.is_some_and(|id| id != candidate.id)
            || matches!(
                selection.quality,
                QualitySelection::Auto { candidate_id: Some(id), .. } if id != candidate.id
            )
    }) {
        return Err("FEL qualification no longer selects the incumbent copy".into());
    }
    // Even when the first master selected muxed HLS, an unpinned Auto copy
    // can build a ladder without binding a candidate. Always ask the fresh
    // catalog to rebind the ordinary recipe retained by the accepted route.
    let pinned = qualified_upgrade_selection(
        selection,
        previous_target_height,
        ordinary.map(|candidate| candidate.id),
    );
    let mut caps = recipe
        .request
        .candidate_context
        .as_ref()
        .and_then(|context| context.canonical_caps.clone());
    // The durable route retained the full audio/sink claims. Runtime decoder
    // snapshots update video/display only, exactly as ordinary preparation.
    if caps.is_none() {
        caps = retained_planning_caps(&route.response_json);
    }
    if let Some(runtime) = capabilities {
        recipe.presentation_target = runtime.presentation_target;
        if let Some(snapshot) = runtime.decoder_caps.as_ref() {
            if !snapshot.video.iter().any(|entry| entry.available) {
                return Err("this display no longer reports an available decoder".into());
            }
            recipe.decoder_caps = Some(snapshot.clone());
            if let Some(caps) = caps.as_mut() {
                caps.video = snapshot.device_caps().video;
            }
        }
        if let Some(display) = caps.as_mut().and_then(|caps| caps.display.as_mut()) {
            display.presentation_target = runtime.presentation_target;
        }
    }
    if caps.is_none() {
        return Err("the accepted playback capabilities cannot be reconstructed".into());
    }
    let overrides = retained_planning_overrides(&route.response_json);
    let (fresh, _) = plan_preparation_with_candidate(
        state,
        &recipe,
        caps.as_ref(),
        overrides.as_ref(),
        &pinned,
        source,
        delivered.height,
    )
    .await
    .map_err(|error| {
        if error.http_status() == StatusCode::SERVICE_UNAVAILABLE {
            return QualifiedUpgradeReplanError::Retry;
        }
        let code = error.code().unwrap_or("untyped");
        QualifiedUpgradeReplanError::Terminal(format!(
            "the current playback representation could not be freshly planned ({code})"
        ))
    })?;
    if ordinary.is_some_and(|incumbent| {
        fresh.candidate_context.as_ref().is_none_or(|context| {
            (native_split && context.owner_node_id.as_deref() != Some(route.owner_node_id.as_str()))
                || context.selected_candidate.id != incumbent.id
                || context.selected_candidate.recipe_digest != incumbent.recipe_digest
                || context.selected_candidate.route != incumbent.route
                || context.selected_candidate.processed_dv
                || fresh.transport != recipe.request.transport
        })
    }) {
        return Err("fresh FEL qualification planning no longer binds the incumbent copy".into());
    }
    // The rendition the fresh plan's processed ask describes: its candidate's,
    // or the accepted ask of an Original or manual start.
    let target = fresh.processed_ask_target_height();
    if fresh.file_id != recipe.request.file_id
        || fresh.playback_id != recipe.request.playback_id
        || fresh.presentation != recipe.request.presentation
        || fresh.kind.copy_contract() != recipe.request.kind.copy_contract()
        || fresh.audio_index != recipe.request.audio_index
        || fresh.audio_offset_ms != recipe.request.audio_offset_ms
        || !plurx_core::playback::audio::AudioDelivery::same_bytes_opt(
            fresh.audio_delivery.as_ref(),
            recipe.request.audio_delivery.as_ref(),
        )
        || fresh.subtitle_burn != recipe.request.subtitle_burn
        || fresh.hdr10 != recipe.request.hdr10
        || target != Some(previous_target_height)
    {
        return Err(
            "fresh planning would change the current representation or selected tracks".into(),
        );
    }
    Ok(fresh)
}

#[cfg(test)]
pub(super) async fn plan_preparation_candidate(
    state: &AppState,
    predecessor: &RemoteStartRequest,
    planning_caps: Option<&plurx_core::playback::DeviceCaps>,
    planning_overrides: Option<&CreateOverrides>,
    selection: &crate::playback_control::ClientSelection,
    source: &MediaFile,
    delivered_height: i64,
) -> Result<crate::transcode::SessionRequest, ApiError> {
    plan_preparation_with_candidate(
        state,
        predecessor,
        planning_caps,
        planning_overrides,
        selection,
        source,
        delivered_height,
    )
    .await
    .map(|(request, _)| request)
}

async fn plan_preparation_with_candidate(
    state: &AppState,
    predecessor: &RemoteStartRequest,
    planning_caps: Option<&plurx_core::playback::DeviceCaps>,
    planning_overrides: Option<&CreateOverrides>,
    selection: &crate::playback_control::ClientSelection,
    source: &MediaFile,
    delivered_height: i64,
) -> Result<
    (
        crate::transcode::SessionRequest,
        Option<plurx_core::playback::candidate::QualityCandidate>,
    ),
    ApiError,
> {
    use crate::playback_control::QualitySelection;
    let bootstrap = !predecessor.request.automatic
        && predecessor.candidate_id.is_none()
        && predecessor.decoder_caps.is_some()
        && matches!(
            selection.quality,
            QualitySelection::Auto {
                height: None,
                candidate_id: None
            }
        );
    if matches!(selection.quality, QualitySelection::Auto { .. }) {
        tracing::debug!(target: "plurxd::http::hls", context = "auto_prepare", phase = "eligibility",
            predecessor_automatic = predecessor.request.automatic,
            predecessor_candidate_present = predecessor.candidate_id.is_some(),
            decoder_caps_present = predecessor.decoder_caps.is_some(), planning_caps_present = planning_caps.is_some(),
            unnamed_auto = matches!(selection.quality, QualitySelection::Auto { height: None, candidate_id: None }), bootstrap,
            "Auto preparation eligibility");
    }
    // Candidate recipe identity includes its delivery presentation. The
    // ordinary catalog resolves VOD; never bind that context and then rename
    // the bytes as the predecessor's rolling presentation.
    if bootstrap
        && predecessor.request.delivery_presentation() != crate::transcode::Presentation::Vod
    {
        return Err(ApiError::typed(
            StatusCode::UNPROCESSABLE_ENTITY,
            "prepared_output_unsupported",
            "Auto bootstrap requires a VOD candidate presentation",
        ));
    }
    // Runtime decoder snapshots refresh video/display authority only. Their
    // reconstructed caps omit audio sinks; retain the accepted incumbent audio
    // claim rather than silently planning an unattributed audio recipe.
    let mut planning_caps = planning_caps.cloned();
    if let Some(claim) = &predecessor.request.audio_claim {
        if !claim.valid_snapshot() {
            return Err(ApiError::typed(
                StatusCode::UNPROCESSABLE_ENTITY,
                "prepared_output_unsupported",
                "the incumbent audio capability claim is invalid",
            ));
        }
        if let Some(caps) = planning_caps
            .as_mut()
            .filter(|caps| caps.v == plurx_core::playback::DeviceCaps::VERSION && !caps.is_empty())
        {
            retain_prepared_audio_caps(
                caps,
                &predecessor.request,
                claim,
                selection.audio_track,
                selection.audio_offset_ms,
            );
        }
    }
    let planning_caps = planning_caps.as_ref();
    if let Some(caps) = planning_caps {
        super::super::stream::validate_device_caps(caps)?;
    }
    let Some(caps) = planning_caps
        .filter(|caps| caps.v == plurx_core::playback::DeviceCaps::VERSION && !caps.is_empty())
    else {
        let height = match selection.quality {
            // A named Auto rung is an explicit ask to `resolve_height`, which
            // snaps it to the ladder and never binds above the capability
            // ceiling — the same treatment a manual rung gets. Unnamed Auto
            // still means "whatever is being delivered".
            crate::playback_control::QualitySelection::Auto {
                height: Some(height),
                ..
            } => {
                resolve_height(
                    state,
                    Some(source),
                    None,
                    predecessor.request.hdr10,
                    Some(height),
                    None,
                )
                .await
            }
            crate::playback_control::QualitySelection::Auto { height: None, .. } => {
                delivered_height
            }
            crate::playback_control::QualitySelection::Original => {
                source.height.unwrap_or(delivered_height)
            }
            crate::playback_control::QualitySelection::Manual { height } => {
                resolve_height(
                    state,
                    Some(source),
                    None,
                    predecessor.request.hdr10,
                    Some(height),
                    None,
                )
                .await
            }
        };
        // The legacy branch builds a candidate too, and it carries the
        // viewer's `subtitle_burn` just as the caps-v2 branch does — so it
        // needs the same guard. Without it a client that sends no caps
        // document (or one this build cannot parse) can still have a
        // successor staged as a burn that tone-maps the picture at the moment
        // it is committed, which is the failure this guard exists for.
        let mut candidate = crate::transcode::candidate_request(
            &predecessor.request,
            selection,
            height,
            source.height,
        );
        if burn_would_discard_this_session_hdr(
            state,
            Some(source),
            &candidate,
            predecessor.request.hdr10,
            height,
        )
        .await
        {
            return Err(ApiError::Unprocessable(serde_json::json!({
                "code": "hdr_subtitle_burn_refused",
                "error": HDR_SUBTITLE_BURN_REFUSAL,
            })));
        }
        preserve_prepared_audio(&predecessor.request, &mut candidate, source)?;
        return Ok((candidate, None));
    };

    use plurx_core::playback::{DeviceProfile, Force};
    use plurx_core::transcode::OutputGrade;

    let quality_force = match selection.quality {
        // Auto stays Auto with or without a named rung. The rung is carried on
        // the create body below, not by switching the server's own policy off.
        crate::playback_control::QualitySelection::Auto { .. } => Force::Auto,
        crate::playback_control::QualitySelection::Original => Force::Original,
        crate::playback_control::QualitySelection::Manual { .. } => Force::Transcode,
    };
    let unsupported = |message| {
        ApiError::typed(
            StatusCode::UNPROCESSABLE_ENTITY,
            "prepared_output_unsupported",
            message,
        )
    };
    let source_codec = source
        .video_codec
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let source_is_h264 = matches!(source_codec.as_str(), "h264" | "avc" | "avc1");
    let source_is_hevc = matches!(source_codec.as_str(), "hevc" | "h265" | "hev1" | "hvc1");
    let source_range = source.hdr.as_deref().unwrap_or("sdr");
    let codec_satisfied = match selection.codec {
        crate::playback_control::CodecPolicy::Auto => true,
        crate::playback_control::CodecPolicy::H264 => source_is_h264,
        crate::playback_control::CodecPolicy::Hevc => source_is_hevc,
        crate::playback_control::CodecPolicy::Av1 => {
            return Err(ApiError::typed(
                StatusCode::UNPROCESSABLE_ENTITY,
                "prepared_output_unsupported",
                "the ordinary planner has no AV1 successor output",
            ));
        }
    };
    let range_satisfied = match selection.dynamic_range {
        crate::playback_control::DynamicRangePolicy::Auto => true,
        crate::playback_control::DynamicRangePolicy::DolbyVision => source_range == "dolby_vision",
        crate::playback_control::DynamicRangePolicy::Hdr10 => source_range == "hdr10",
        crate::playback_control::DynamicRangePolicy::Hlg => source_range == "hlg",
        crate::playback_control::DynamicRangePolicy::Sdr => source_range == "sdr",
    };
    if matches!(
        (selection.codec, selection.dynamic_range),
        (
            crate::playback_control::CodecPolicy::H264,
            crate::playback_control::DynamicRangePolicy::Hdr10
                | crate::playback_control::DynamicRangePolicy::DolbyVision
                | crate::playback_control::DynamicRangePolicy::Hlg
        )
    ) {
        return Err(unsupported(
            "the ordinary planner cannot produce the requested HDR grade in H.264",
        ));
    }
    if matches!(
        selection.dynamic_range,
        crate::playback_control::DynamicRangePolicy::DolbyVision
            | crate::playback_control::DynamicRangePolicy::Hlg
    ) && (!range_satisfied
        || matches!(
            selection.quality,
            crate::playback_control::QualitySelection::Manual { .. }
        ))
    {
        return Err(unsupported(
            "the ordinary planner can preserve this requested grade but cannot synthesize it",
        ));
    }
    if matches!(
        selection.dynamic_range,
        crate::playback_control::DynamicRangePolicy::Hdr10
    ) && !range_satisfied
        && plurx_core::playback::hdr_route(source).is_none()
    {
        return Err(unsupported(
            "the ordinary planner cannot synthesize HDR10 from this source grade",
        ));
    }
    if matches!(selection.codec, crate::playback_control::CodecPolicy::Hevc)
        && !codec_satisfied
        && !matches!(
            selection.dynamic_range,
            crate::playback_control::DynamicRangePolicy::Hdr10
        )
    {
        return Err(unsupported(
            "the ordinary planner emits HEVC only for an HDR10 successor",
        ));
    }
    // Original controls the quality rung; it does not override an explicit
    // codec or grade request. A source that already satisfies the compound
    // policy may still copy/remux, while a mismatch goes through the ordinary
    // transcode planner and unsupported output was refused above.
    let force = if !codec_satisfied || !range_satisfied {
        Force::Transcode
    } else {
        quality_force
    };
    let force_name = match force {
        Force::Auto => "auto",
        Force::Original => "original",
        Force::Transcode => "transcode",
    };
    let mut overrides = planning_overrides.cloned().unwrap_or_default();
    overrides.force = Some(force_name.to_owned());
    let mut profile = DeviceProfile::from_caps_v2(caps);
    profile.retain_applicable_learned_limits(unix_ms());
    let node = super::super::stream::render_caps(state).await;
    let decision = plurx_core::playback::decide_forced(source, &profile, force, &node);
    let copy = profile.admits_video_copy(source, &decision);
    let requested_height = match selection.quality {
        crate::playback_control::QualitySelection::Auto { height, .. } => height,
        crate::playback_control::QualitySelection::Original => source.height,
        crate::playback_control::QualitySelection::Manual { height } => Some(height),
    };
    let requested_hdr10 = decision.transcode_grade == OutputGrade::Hdr10
        && !matches!(
            selection.dynamic_range,
            crate::playback_control::DynamicRangePolicy::Sdr
        )
        && !matches!(selection.codec, crate::playback_control::CodecPolicy::H264);
    let delivered_codec_satisfied = match selection.codec {
        crate::playback_control::CodecPolicy::Auto => true,
        crate::playback_control::CodecPolicy::H264 => {
            if copy {
                source_is_h264
            } else {
                !requested_hdr10
            }
        }
        crate::playback_control::CodecPolicy::Hevc => {
            if copy {
                source_is_hevc
            } else {
                requested_hdr10
            }
        }
        crate::playback_control::CodecPolicy::Av1 => false,
    };
    let delivered_range_satisfied = match selection.dynamic_range {
        crate::playback_control::DynamicRangePolicy::Auto => true,
        crate::playback_control::DynamicRangePolicy::DolbyVision => {
            copy && decision.delivered_dynamic_range == "dolby_vision"
        }
        crate::playback_control::DynamicRangePolicy::Hdr10 => {
            (copy && decision.delivered_dynamic_range == "hdr10") || (!copy && requested_hdr10)
        }
        crate::playback_control::DynamicRangePolicy::Hlg => {
            copy && decision.delivered_dynamic_range == "hlg"
        }
        crate::playback_control::DynamicRangePolicy::Sdr => {
            decision.delivered_dynamic_range == "sdr" && !requested_hdr10
        }
    };
    if !delivered_codec_satisfied || !delivered_range_satisfied {
        return Err(unsupported(
            "the ordinary planner cannot satisfy the requested codec and dynamic range together",
        ));
    }
    let native_subtitle = matches!(
        selection.subtitle.mode,
        crate::playback_control::SubtitleMode::Native
    )
    .then_some(selection.subtitle.track)
    .flatten();
    let body = CreateSession {
        // A server-built successor never reads the per-start caps token from
        // the retained caps: it is muxed here, and `preserve_prepared_audio`
        // carries a split predecessor's alternates onto a successor copy.
        split_audio: Some(false),
        processed_upgrade: None,
        source_telemetry: Some(crate::transcode::SourceTelemetry::FilmV1),
        playback_id: predecessor.request.playback_id.clone(),
        request_id: None,
        control_sequence: None,
        previous_session_id: None,
        reopen_reason: None,
        height: requested_height,
        quality_auto: Some(matches!(
            selection.quality,
            crate::playback_control::QualitySelection::Auto { .. }
        )),
        subtitle_burn: matches!(
            selection.subtitle.mode,
            crate::playback_control::SubtitleMode::Burn
        )
        .then_some(selection.subtitle.track)
        .flatten(),
        // No acknowledgement. This path calls `resolve_plan` directly, so the
        // create handler's guard never ran on it and `Some(!requested_hdr10)`
        // had no reader at all — it was an answer to a question nobody asked.
        // The candidate is judged by the same guard below instead.
        subtitle_burn_sdr: None,
        native_subtitles: Some(native_subtitle.is_some()),
        subtitle: native_subtitle,
        start: Some(predecessor.request.start_seconds),
        audio: selection.audio_track,
        copy: Some(copy),
        aac: Some(decision.transcode_audio),
        preserve_dolby_vision: Some(decision.preserve_dolby_vision),
        hdr10: Some(requested_hdr10),
        audio_offset_ms: Some(selection.audio_offset_ms),
        caps: Some(caps.clone()),
        overrides: Some(overrides.clone()),
        presentation: Some("vod".to_owned()),
        block_budget_secs: predecessor.request.block_budget_secs,
        transport: predecessor.request.transport.clone(),
        intent: match selection.quality {
            crate::playback_control::QualitySelection::Auto {
                candidate_id: Some(_),
                ..
            } => Some(plurx_core::playback::MediaIntentEnvelope {
                lifetime_id: predecessor.request.playback_id.clone(),
                recipe_revision: 1,
                destination_revision: 1,
                transport_revision: 1,
                selection: selection.desired(),
            }),
            _ => None,
        },
    };
    let review = review_client_plan_inner(
        caps,
        Some(&overrides),
        source,
        &node,
        decision.preserve_dolby_vision,
        requested_hdr10,
        unix_ms(),
        false,
    );
    let plan = resolve_plan_for_preparation(
        PlanInputs {
            snapshot: None,
            state,
            user_id: predecessor
                .principal
                .local_user_id()
                .ok_or_else(|| unsupported("sharing requires the principal-aware planner"))?,
            file_id: predecessor.request.file_id,
            source: Some(source),
            network_prior: None,
            network_identity: None,
            incumbent_receipt: None,
        },
        Some(review),
        body,
        bootstrap.then_some(delivered_height),
        predecessor
            .candidate_catalog
            .as_ref()
            .is_some_and(|catalog| catalog.candidate.processed_dv),
    )
    .await?;
    if bootstrap
        && !plan
            .request
            .candidate_context
            .as_ref()
            .zip(plan.selected_candidate.as_ref())
            .is_some_and(|(context, candidate)| {
                context.candidate_id == candidate.id
                    && context.recipe_digest == candidate.recipe_digest
                    && candidate.identity_matches()
                    && i64::from(candidate.height) <= delivered_height
                    && i64::from(candidate.target_height) <= delivered_height
            })
    {
        return Err(unsupported(
            "Auto bootstrap did not bind its admitted output",
        ));
    }
    if bootstrap {
        let workers = plan
            .request
            .quality_catalog
            .as_ref()
            .map(|catalog| catalog.candidates.as_slice())
            .unwrap_or_default();
        tracing::debug!(target: "plurxd::http::hls", context = "auto_prepare", phase = "catalog",
            catalog_count = workers.len(), safe_count = preparation_catalog_workers(workers, &state.node_id, true, Some(delivered_height)).len(),
            partial_count = workers.iter().filter(|entry| entry.partial).count(), local_count = workers.iter().filter(|entry| entry.node_id == state.node_id).count(),
            playable_count = workers.iter().filter(|entry| entry.candidate.playable()).count(),
            selected_present = plan.selected_candidate.is_some(), context_present = plan.request.candidate_context.is_some(),
            selected_height = plan.selected_candidate.as_ref().map_or(0, |candidate| candidate.height),
            selected_rung = plan.selected_candidate.as_ref().map_or(0, |candidate| candidate.target_height),
            "Auto preparation catalog");
    }
    let plan_height = plan.height;
    let selected_candidate = plan.selected_candidate;
    let mut resolved = plan.request;
    validate_hevc_copy_transport(state, source, caps, &resolved, None).await?;
    // The same guard ordinary create runs, on the same function. This path
    // reaches `resolve_plan` directly and therefore skipped it entirely: a
    // successor prepared for an HDR delivery could be staged as a burn that
    // silently tone-maps the picture at the moment it is committed, with the
    // viewer given no notice and no choice. Refusing the candidate is right
    // here — the incumbent keeps playing, which is what a refused preparation
    // means everywhere else.
    // `resolved.hdr10`, not the pre-review `requested_hdr10`: the review may
    // clamp the ask against the device profile, and the request this guard is
    // judging carries the clamped value. Create reads its post-review value
    // for the same reason.
    if burn_would_discard_this_session_hdr(
        state,
        Some(source),
        &resolved,
        resolved.hdr10,
        plan_height,
    )
    .await
    {
        return Err(ApiError::Unprocessable(serde_json::json!({
            "code": "hdr_subtitle_burn_refused",
            "error": HDR_SUBTITLE_BURN_REFUSAL,
        })));
    }
    // Planning chooses the codec/container recipe. It must not silently turn
    // a retained rolling fallback into VOD: the source prerequisite that made
    // the incumbent use rolling has not changed merely because its quality or
    // tracks did. VOD stays VOD and rolling stays rolling.
    //
    // A recovery incumbent is a VOD request sealed onto the rolling engine,
    // so the request's own presentation says Vod; its delivery says rolling.
    // Copying the request primed the successor as VOD, which met the same
    // refused prerequisite and ended the staging silently.
    resolved.presentation = predecessor.request.delivery_presentation();
    // The successor's rolling layout is the engine's to choose for the
    // selection it now carries. A sealed layout would pin the incumbent's
    // soundtrack over the requested one.
    resolved.rolling_hls_layout = None;
    if resolved.presentation == crate::transcode::Presentation::Live {
        rolling_successor_admitted(state, &resolved).await?;
    }
    preserve_prepared_audio(&predecessor.request, &mut resolved, source)?;
    if resolved.quality_catalog.is_none()
        && predecessor.decoder_caps.is_some()
        && caps.video.len() <= plurx_core::playback::MAX_CLIENT_DECODER_ENTRIES
    {
        let catalog = state
            .media_pool
            .quality_catalog(
                state,
                crate::media_pool::QualityCatalogRequest {
                    audio_claim: resolved.audio_claim.clone(),
                    audio_delivery: resolved.audio_delivery.clone(),
                    file_id: source.id,
                    source_size: source.size,
                    source_mtime: source.mtime,
                    caps: caps.clone(),
                    copy_contract: resolved.kind.copy_contract(),
                    audio_index: resolved.audio_index,
                    audio_offset_ms: resolved.audio_offset_ms,
                    subtitle_burn: resolved.subtitle_burn,
                    presentation: resolved.presentation,
                },
            )
            .await;
        resolved.quality_catalog = Some(Arc::new(catalog));
    }
    Ok((resolved, selected_candidate))
}

/// Whether a rolling successor may be started at all.
///
/// A `Presentation::Live` start skips the VOD attempt, and with it the
/// operator's live-recovery switch that the incumbent's own fallback answered
/// to. Takeover consults that switch itself for the same reason; a prepared
/// successor must too, or it would put a new session on the rolling engine
/// the cluster was told not to use. A failed read is not an answer of "on".
async fn rolling_successor_admitted(
    state: &AppState,
    successor: &crate::transcode::SessionRequest,
) -> Result<(), ApiError> {
    if successor.vod_only {
        return Err(ApiError::typed(
            StatusCode::UNPROCESSABLE_ENTITY,
            "prepared_output_unsupported",
            "VOD-only service policy forbids a rolling successor",
        ));
    }
    match state.transcode.live_hls_recovery_enabled().await {
        Ok(true) => Ok(()),
        Ok(false) => Err(ApiError::typed(
            StatusCode::UNPROCESSABLE_ENTITY,
            "prepared_output_unsupported",
            "live HLS fallback is disabled cluster-wide, so a rolling incumbent cannot prepare a successor",
        )),
        Err(error) => Err(ApiError::typed(
            StatusCode::SERVICE_UNAVAILABLE,
            "prepared_output_unavailable",
            format!("could not read the live HLS fallback setting: {error}"),
        )),
    }
}

async fn prepared_relocation_owner(
    state: &AppState,
    source: &MediaFile,
    candidate: &crate::transcode::SessionRequest,
    accepted_film_time_ms: i64,
) -> Option<String> {
    let target_height = match candidate.kind {
        crate::transcode::SessionKind::Transcode { height } => height,
        crate::transcode::SessionKind::Copy { .. } => source.height?,
    }
    .clamp(crate::transcode::MIN_HEIGHT, crate::transcode::MAX_HEIGHT);
    let request = MediaOfferRequest::new(
        source,
        target_height,
        accepted_film_time_ms,
        candidate.audio_index,
        candidate.subtitle_burn,
        candidate.hdr10,
        crate::transcode::split_copy_eligible(candidate, source),
    )
    .ok()?
    .for_session(candidate);
    state
        .media_pool
        .offers(&crate::media_pool::MediaPoolDeps::from(state), request)
        .await
        .offers
        .into_iter()
        .find(|offer| offer.eligible && offer.node_id != state.node_id)
        .map(|offer| offer.node_id)
}

/// Evaluate and, when admitted, durably stage this selection change.
///
/// The response never waits for this work: the accepted exchange has already
/// been built, and a later exchange observes the durable successor. The
/// decision is nevertheless production authority, not shadow measurement;
/// its actor slot and durable ledger are the only way this path can stage.
///
/// Called only when the engine reports the selection moved, and spawned rather
/// than awaited: the exchange is under an absolute deadline it has *already
/// spent* by this point, the response is fully built, and a store read that
/// ran long would turn a completed exchange into a 503 after the accepted
/// transaction had already been recorded.
///
/// Decided against **the response this exchange actually sent**: the client
/// was told a height and a rate, so staging from different values would build
/// a transition the client never requested.
pub(super) async fn process_preparation_candidate(
    state: AppState,
    pending: PendingCandidateGuard,
    exchange: PreparationCandidateInputs,
) {
    let PreparationCandidateInputs {
        accepted_observation,
        session_id,
        route,
        mut recipe,
        planning_caps,
        planning_overrides,
        selection,
        observed_download_bps,
        delivered,
        delivered_bps,
        capabilities,
        platform,
        accepted_film_time_ms,
        purpose,
    } = exchange;
    if let Ok(response) = serde_json::from_str::<StartResponse>(&route.response_json) {
        if let Some(audio) = response.delivered_audio {
            recipe.request.audio_delivery = Some(audio);
        }
    }
    let _finished = PreparationCandidateFinished {
        hooks: state.hls_route_hooks.get(),
        incarnation_id: &route.incarnation_id,
    };
    // Released on every exit below, including the early one.
    struct InFlight;
    impl Drop for InFlight {
        fn drop(&mut self) {
            PREPARATION_CANDIDATES_IN_FLIGHT.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    if PREPARATION_CANDIDATES_IN_FLIGHT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        >= MAX_PREPARATION_CANDIDATES
    {
        PREPARATION_CANDIDATES_IN_FLIGHT.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        return;
    }
    let _in_flight = InFlight;
    let enabled = match state
        .store
        .get_setting(plurx_core::store::keys::PREPARED_QUALITY_HANDOFF)
        .await
    {
        Ok(value) => plurx_core::store::stored_switch(value.as_deref(), true),
        Err(error) => {
            tracing::warn!(
                target: "plurxd::http::hls",
                %error, "prepared-handoff setting could not be read"
            );
            return;
        }
    };
    if !enabled {
        return;
    }
    if pending.cancelled() {
        crate::playback_control::record_preparation_staged(false);
        return;
    }
    let Ok(source) = state.store.get_file(recipe.request.file_id).await else {
        // Detached failure is fail-safe: no candidate is staged, and the
        // already-completed exchange remains valid.
        return;
    };
    let Some(source) = source.as_ref() else {
        return;
    };
    if pending.cancelled() {
        crate::playback_control::record_preparation_staged(false);
        return;
    }
    state
        .hls_route_hooks
        .get()
        .before_preparation_planning(&route.playback_id)
        .await;
    // A refusal takes the same exit as the `Err` arm below, so a refused
    // plan is indistinguishable from an unplannable candidate.
    if state
        .hls_route_hooks
        .get()
        .refuses_preparation_planning(&route.playback_id)
    {
        crate::playback_control::record_preparation_staged(false);
        return;
    }
    if let Some(runtime) = capabilities.as_ref() {
        recipe.presentation_target = runtime.presentation_target;
        if let Some(snapshot) = runtime.decoder_caps.as_ref() {
            recipe.decoder_caps = Some(snapshot.clone());
        }
    }
    let mut planning_caps = planning_caps;
    if let Some(runtime) = capabilities.as_ref() {
        if let Some(snapshot) = runtime.decoder_caps.as_ref() {
            if !snapshot.video.iter().any(|entry| entry.available) {
                return;
            }
            if let Some(caps) = planning_caps.as_mut() {
                caps.video = snapshot.device_caps().video;
            }
        }
        if recipe.candidate_id.is_some()
            || matches!(
                selection.quality,
                crate::playback_control::QualitySelection::Auto { .. }
            )
        {
            if let Some(caps) = planning_caps.as_mut() {
                if let Some(display) = caps.display.as_mut() {
                    display.presentation_target = runtime.presentation_target;
                }
            }
        }
    }
    let (mut candidate, selected_candidate) = match plan_preparation_with_candidate(
        &state,
        &recipe,
        planning_caps.as_ref(),
        planning_overrides.as_ref(),
        &selection,
        source,
        delivered.height,
    )
    .await
    {
        Ok(candidate) => candidate,
        Err(error) => {
            if matches!(
                selection.quality,
                crate::playback_control::QualitySelection::Auto { .. }
            ) {
                tracing::debug!(target: "plurxd::http::hls", context = "auto_prepare", phase = "stage", outcome = "planning_failed", "Auto preparation stage");
            }
            tracing::warn!(
                target: "plurxd::http::hls",
                ?error, "prepared successor could not be planned"
            );
            crate::playback_control::record_preparation_staged(false);
            return;
        }
    };
    if pending.cancelled() {
        crate::playback_control::record_preparation_staged(false);
        return;
    }
    let proposed = crate::transcode::effective_selection_from_request(
        &candidate,
        match candidate.kind {
            crate::transcode::SessionKind::Transcode { height } => height,
            // A copy is not a rung, so it keeps the height it is already
            // delivering rather than one the ladder would have picked.
            crate::transcode::SessionKind::Copy { .. } => delivered.height,
        },
        None,
    );
    // Built once and passed to both decisions, so the two counters can never
    // disagree about what the transition was — only about the client gate.
    let delivered_view = crate::playback_control::RecipeView {
        selection: &delivered,
        grade: crate::transcode::grade_intent_from_request(&recipe.request),
    };
    let proposed_view = crate::playback_control::RecipeView {
        selection: &proposed,
        grade: crate::transcode::grade_intent_from_request(&candidate),
    };
    let candidate_auto = matches!(
        selection.quality,
        crate::playback_control::QualitySelection::Auto { .. }
    ) && candidate.candidate_context.is_some();
    let prepared_proof = if let Some(observation) = accepted_observation.as_ref() {
        if let Some(selected) = selected_candidate.as_ref() {
            // Advisory link evidence: one shared advisory deadline for the
            // whole proof (prior, cost, live link, source fence), not a
            // short per-read cap. A miss is Unknown and stages no proof.
            let advisory = super::link_receipts::advisory_deadline();
            let admitted = tokio::time::timeout_at(
                advisory,
                observation.proposed_proof(&state, source, &mut candidate, selected, advisory),
            )
            .await
            .ok()
            .flatten();
            if admitted.is_some() {
                admitted
            } else if candidate_auto && proposed.height <= delivered.height {
                // Entering Auto from a manual session cannot already have an
                // Auto receipt. Register this permitted stage's own bodies;
                // do not substitute that registration for upgrade authority.
                tokio::time::timeout_at(
                    advisory,
                    observation
                        .receipt_registration(&state, source, &candidate, selected, advisory),
                )
                .await
                .ok()
                .flatten()
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    let conditions = crate::playback_control::PreparationConditions {
        observed_download_bps: if candidate_auto {
            None
        } else {
            observed_download_bps
        },
        delivered_bps: if candidate_auto { None } else { delivered_bps },
    };
    let decision = crate::playback_control::decide_preparation(
        delivered_view,
        proposed_view,
        capabilities.as_ref(),
        conditions,
    );
    if matches!(
        selection.quality,
        crate::playback_control::QualitySelection::Auto { .. }
    ) {
        let decision_name = match decision {
            crate::playback_control::PreparationDecision::Unchanged => "unchanged",
            crate::playback_control::PreparationDecision::Prepare { .. } => "prepare",
            crate::playback_control::PreparationDecision::Fallback { .. } => "fallback",
        };
        tracing::debug!(target: "plurxd::http::hls", context = "auto_prepare", phase = "planned",
            current_automatic = delivered.quality_auto, proposed_automatic = proposed.quality_auto,
            candidate_bound = candidate.candidate_context.is_some(), selected_present = selected_candidate.is_some(),
            proposed_height = proposed.height, delivered_height = delivered.height,
            decision = decision_name, "Auto preparation planned");
    }
    tracing::debug!(target: "plurxd::http::hls", context = "prepare", ?decision,
        delivered_audio = ?delivered.audio_track, proposed_audio = ?proposed.audio_track,
        delivered_alternates = delivered.audio_alternates, proposed_alternates = proposed.audio_alternates,
        "preparation decided");
    crate::playback_control::record_preparation_decision(platform, decision);
    // Keep the counterfactual beside the production decision as advisory
    // rollout telemetry. All three clients may advertise the explicit runtime
    // capability; neither a missing receipt nor a link estimate changes the
    // viewer's saved choice.
    crate::playback_control::record_preparation_counterfactual(
        platform,
        crate::playback_control::decide_preparation_after_client_release(
            delivered_view,
            proposed_view,
            conditions,
        ),
    );
    let successor_owner = match purpose {
        PreparationPurpose::SelectionChange => matches!(
            decision,
            crate::playback_control::PreparationDecision::Prepare { .. }
        )
        .then(|| {
            candidate
                .candidate_context
                .as_ref()
                .and_then(|context| context.owner_node_id.clone())
                .unwrap_or_else(|| state.node_id.clone())
        }),
        PreparationPurpose::PlannedRelocation(fence)
            if capabilities
                .as_ref()
                .is_some_and(|caps| caps.dual_player_preparation)
                && state.cluster.operations().outage_is_current(fence).await =>
        {
            prepared_relocation_owner(&state, source, &candidate, accepted_film_time_ms).await
        }
        PreparationPurpose::PlannedRelocation(_) => None,
    };
    // An implicit measured upgrade needs real incumbent Link and full-output
    // cost proof. Unknown is not a feature/ordinary/manual/recovery refusal.
    let successor_owner = if candidate_auto
        && proposed.height > delivered.height
        && !prepared_proof
            .as_ref()
            .is_some_and(super::prepared_link::PreparedProof::has_transition_admission)
        && matches!(purpose, PreparationPurpose::SelectionChange)
    {
        trace_auto_preparation_stage(&candidate, "upgrade_proof_refused");
        None
    } else {
        successor_owner
    };
    if let Some(successor_owner) = successor_owner {
        if let Err(reason) = candidate
            .pin_dv_refit(state.store.as_ref(), source, Some(platform))
            .await
        {
            tracing::warn!(target: "plurxd::http::hls", %reason, "prepared successor could not resolve its F+ fit");
            PreparationStageOutcome::refused(
                &session_id,
                PreparationStageRefusal::RefitUnavailable,
            );
            return;
        }
        // Production always stages and primes. Hooks that decline priming (the
        // test hooks installed by `crate::test_state::new` do, until a test calls
        // `prime_prepared_successors`) stage the durable row only, on this
        // node, as a selection change: those decision-boundary tests use
        // synthetic media rows and exercise durable preparation semantics
        // without launching ffmpeg.
        let primes = state.hls_route_hooks.get().primes_prepared_successor();
        let (successor_owner, purpose) = if primes {
            (successor_owner, purpose)
        } else {
            (state.node_id.clone(), PreparationPurpose::SelectionChange)
        };
        stage_prepared_successor_with_prime(
            &state,
            &session_id,
            &route,
            &recipe,
            &candidate,
            Some(source),
            &successor_owner,
            purpose,
            AcceptedAsk {
                prepared_proof,
                platform: Some(platform),
                film_time_ms: accepted_film_time_ms,
                desired_digest: Some(selection.desired().digest()),
                planning_cancellation: Some(pending.cancellation_token()),
                quality_intent: pending.quality_intent.clone(),
                planning_registration: Some(Arc::clone(&pending.registered)),
            },
            primes,
        )
        .await;
    }
}

fn trace_auto_preparation_stage(
    candidate: &crate::transcode::SessionRequest,
    outcome: &'static str,
) {
    if candidate.automatic {
        tracing::debug!(target: "plurxd::http::hls", context = "auto_prepare", phase = "stage", outcome, "Auto preparation stage");
    }
}

/// How long a staged successor may sit unclaimed.
///
/// Keyed off `VOD_LEASE_TIMEOUT_MS`, the longest control lease this can inherit.
/// A client is allowed that long between exchanges before it is even nominally
/// late, so a shorter window would expire VOD successors for clients behaving
/// exactly as the protocol permits. One longest lease plus a margin covers a
/// slow client without covering a gone one; rolling successors still advertise
/// and renew on their shorter rolling lease after commit.
///
/// **Correction, 2026-09-08: the store does enforce this bound, and this
/// paragraph used to say it did not.** It read *"This bound is enforced here,
/// not by the store. Maintenance retires an expired row only
/// `TAKEOVER_RECOVERY_MS` after its lease lapses…"*, and that was
/// **already false when it was committed**: `1d55c976`, "a preparation expires
/// on its own deadline", landed at 02:47:33 and `27e77824`, which added this
/// paragraph, at 04:14:45 the same morning — eighty-seven minutes later. The
/// belief was true when its author formed it; the tree moved underneath them
/// before they wrote it down, which is the ordinary way a comment is born
/// wrong rather than a way it goes stale.
///
/// `sqlite/sessions.rs` ends a staged row keyed on `deadline_ms` directly, and
/// `hiqlite_sessions.rs` mirrors it — *"A preparation expires on **its own
/// deadline**"* — and the lease loop refuses
/// to renew any incarnation carrying a preparation row, so the deadline cannot
/// be postponed.
///
/// So what the timer below is actually for is narrower than it looks: it frees
/// **the actor's in-memory slot**, which nothing in the store path settles,
/// and it shaves up to one maintenance tick (five minutes) off the durable
/// reap. Both are worth having. Neither is "the only thing enforcing the
/// bound", and building on that belief is how a reader concludes the durable
/// side is unprotected.
const PREPARATION_DEADLINE_MS: i64 = crate::playback_control::VOD_LEASE_TIMEOUT_MS as i64 + 30_000;
pub(super) const PREPARATION_STORE_BUDGET: Duration = Duration::from_secs(5);
pub(super) const PREPARATION_PRIME_BUDGET: Duration = Duration::from_secs(45);

pub(super) const PREPARED_PLAYLIST_SHAPE_FIELD: &str = "prepared_playlist_shape";
pub(super) const PREPARED_SINGLE_VARIANT_SHAPE: &str = "single_variant_v1";
pub(super) const PREPARED_SUBTITLE_SHAPE: &str = "native_subtitles_v1";
pub(super) const PREPARED_SUBTITLE_CATALOG_FIELD: &str = "prepared_subtitle_catalog";

/// A processed upgrade has no control-platform hint. Its exact predecessor's
/// advertised native master is the delivery contract to carry forward.
pub(super) async fn predecessor_subtitle_catalog(
    state: &AppState,
    route: &MediaSessionRoute,
    source: &MediaFile,
) -> Result<Option<PreparedSubtitleCatalog>, ()> {
    let response: serde_json::Value = serde_json::from_str(&route.response_json).map_err(|_| ())?;
    if response
        .get(PREPARED_PLAYLIST_SHAPE_FIELD)
        .and_then(|value| value.as_str())
        == Some(PREPARED_SUBTITLE_SHAPE)
    {
        let catalog: PreparedSubtitleCatalog = serde_json::from_value(
            response
                .get(PREPARED_SUBTITLE_CATALOG_FIELD)
                .ok_or(())?
                .clone(),
        )
        .map_err(|_| ())?;
        return Ok(Some(catalog));
    }
    if !response
        .get("playlist_url")
        .and_then(|value| value.as_str())
        .is_some_and(|url| predecessor_has_native_master(url, &route.session_id))
    {
        return Ok(None);
    }
    let deadline = Instant::now() + PREPARATION_STORE_BUDGET;
    // Reopening a recipe can reorder identically named saved tracks. Only
    // the original live attachment can attest an ordinary master's names.
    let crate::transcode::HlsPresentationResolution::Ready(_, file, owner) = state
        .transcode
        .hls_presentation_before(&route.session_id, deadline)
        .await
    else {
        return Err(());
    };
    if (file.id, file.size, file.mtime) != (source.id, source.size, source.mtime)
        || (!owner.has_original_subtitle_catalog() && !file.downloaded_subtitles.is_empty())
    {
        return Err(());
    }
    // For the same source revision, an embedded-only catalog cannot select a
    // different downloaded track under an old ordinal.
    Ok(PreparedSubtitleCatalog::capture(&file))
}

pub(super) fn predecessor_has_native_master(url: &str, session: &str) -> bool {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    path == format!("/api/v1/hls/{session}/master.m3u8")
        || (path == format!("/api/v1/hls/{session}/index.m3u8")
            && serde_urlencoded::from_str::<PlaylistQuery>(query)
                .is_ok_and(|query| query.native == Some(1)))
}

/// M6 §3.4 — stage the successor the decision just admitted.
///
/// This joins stage with reserve-and-prime: the durable row is written first,
/// the VOD worker attaches behind its unpublished capability, and only then
/// may the actor expose its one successor slot. The pointer remains untouched
/// by construction — `prepare_media_session` is the entry point that neither
/// runs the supersession reap nor advances `media_playback_pointers`, which is
/// why a preparation cannot be built on `activate_media_session`.
///
/// Best-effort from the viewer's perspective. A staged successor that
/// fails to appear costs the viewer nothing: the fallback replacement they
/// would have taken before M6 is still exactly what happens. A staged
/// successor that appears when it should not costs a saturated user real
/// resources, which is why every refusal below returns rather than retries.
/// What the accepted control exchange said the viewer wants.
///
/// The two travel together because they are facts about the same exchange and
/// are both wrong if taken from different ones: staging at the film time from
/// one exchange under the ask from another builds a successor for a moment and
/// a selection that never coexisted.
pub(super) struct AcceptedAsk {
    pub(super) prepared_proof: Option<super::prepared_link::PreparedProof>,
    /// Platform from the accepted control exchange, when staging has one.
    pub(super) platform: Option<crate::playback_control::ClientPlatform>,
    /// The absolute film time the accepted envelope settled on — the viewer's
    /// seek target where they asked for one, their playhead otherwise.
    pub(super) film_time_ms: i64,
    /// The normalized ask, recorded on the preparation slot so an
    /// acknowledgement arriving later is judged against the ask that is
    /// current then. `None` where the caller stages without an observed
    /// selection.
    pub(super) desired_digest: Option<String>,
    /// Exact planning ownership, retained across registration so a later
    /// same-selection request cannot revive a cancelled earlier candidate.
    pub(super) planning_cancellation: Option<tokio_util::sync::CancellationToken>,
    pub(super) planning_registration: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub(super) quality_intent: Option<QualityIntentIdentity>,
}

/// Whether this successor reserves first-preparation output capture
/// (`prepared_output_capture_pending`).
///
/// Only a primed VOD successor captures, and a remote owner must advertise
/// that it seals capture. A peer that predates it answers PREPARE with a full
/// uncaptured attachment; the origin's durable re-check
/// (`prepared_prime_is_ready`) then refuses the still-pending row, so the
/// whole prime — up to the 45 s budget of encode work — is spent for nothing,
/// on every routed change while a rolling upgrade is in progress. Left
/// unstamped, the same peer primes the ordinary uncaptured attachment the
/// origin accepts, which is the behaviour before capture existed. This is the
/// negotiation `media_pool.retained_output_receiver` already does for START.
pub(super) async fn successor_owner_captures_output(
    state: &AppState,
    successor_owner: &str,
    presentation: crate::transcode::Presentation,
    prime_worker: bool,
) -> bool {
    if !prime_worker || presentation != crate::transcode::Presentation::Vod {
        return false;
    }
    if successor_owner == state.node_id {
        return true;
    }
    let captures = state
        .media_pool
        .prepared_output_capture_receiver(successor_owner)
        .await;
    if !captures {
        // The rolling-upgrade path: the peer does not advertise capture, or
        // its advertisement expired. It primes the ordinary attachment, so
        // this prime's output is not captured for reuse.
        tracing::debug!(target: "plurxd::http::hls",
            owner = successor_owner,
            "prepared VOD successor primes without output capture on a peer that does not advertise it"
        );
    }
    captures
}

/// The request that primes a remote successor owner. The admitted
/// predecessor epoch travels only with a capture reservation: the same
/// negotiation decides both, and an older peer denies the unknown field.
pub(super) fn remote_prepare_request(
    incarnation_id: &str,
    session_id: &str,
    local_user_id: i64,
    admitted_predecessor_owner_epoch: i64,
    captures_output: bool,
) -> RemotePrepareRequest {
    RemotePrepareRequest {
        protocol_version: crate::media_pool::PROTOCOL_VERSION,
        incarnation_id: incarnation_id.to_owned(),
        session_id: session_id.to_owned(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
            user_id: local_user_id,
        },
        expected_owner_epoch: 1,
        expected_predecessor_owner_epoch: captures_output
            .then_some(admitted_predecessor_owner_epoch),
    }
}

#[cfg(test)]
pub(super) async fn stage_prepared_successor(
    state: &AppState,
    session_id: &str,
    route: &MediaSessionRoute,
    predecessor: &RemoteStartRequest,
    candidate: &crate::transcode::SessionRequest,
    source: Option<&plurx_core::domain::MediaFile>,
    accepted: AcceptedAsk,
) {
    stage_prepared_successor_with_prime(
        state,
        session_id,
        route,
        predecessor,
        candidate,
        source,
        &state.node_id,
        PreparationPurpose::SelectionChange,
        accepted,
        false,
    )
    .await;
}

/// The public and coordination identities a prepared successor is staged
/// under. Minted here for every ordinary preparation; a processed upgrade
/// mints them before its trial, because the trial's request and its held root
/// already name the successor they were verified for.
pub(super) struct StagedSuccessorIds {
    pub(super) incarnation_id: String,
    pub(super) session_id: String,
}

impl StagedSuccessorIds {
    pub(super) fn mint() -> Self {
        Self {
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            session_id: uuid::Uuid::new_v4().to_string(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn stage_prepared_successor_with_prime(
    state: &AppState,
    session_id: &str,
    route: &MediaSessionRoute,
    predecessor: &RemoteStartRequest,
    candidate: &crate::transcode::SessionRequest,
    source: Option<&plurx_core::domain::MediaFile>,
    successor_owner: &str,
    purpose: PreparationPurpose,
    accepted: AcceptedAsk,
    prime_worker: bool,
) {
    stage_prepared_successor_as(
        state,
        session_id,
        route,
        predecessor,
        candidate,
        source,
        successor_owner,
        purpose,
        accepted,
        prime_worker,
        StagedSuccessorIds::mint(),
    )
    .await;
}

/// The staging result is a lifecycle decision, not just a success bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PreparationStageOutcome {
    Staged,
    Cancelled,
    Refused(PreparationStageRefusal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PreparationStageRefusal {
    SettingUnavailable,
    Disabled,
    QualityIntentUnavailable,
    RelocationSuperseded,
    NoLocalWorkerGate,
    SourceUnavailable,
    AudioConfigurationChanged,
    RefitUnavailable,
    PrincipalUnsupported,
    RollingRemoteOwner,
    ProcessedCapabilitiesChanged,
    RecipeSerialization,
    ResponseSerialization,
    PlanningCapsSerialization,
    PlanningOverridesSerialization,
    ReservationRefused,
    ReservationError,
    ReservationTaskClosed,
    ReservationSettlementDeadline,
    PrimeFailed,
    PrimeNotReady,
    FelRunwayUnavailable,
    /// The viewer played up to the switch before its runway was rendered.
    FelRunwayLate,
    /// The runway was missed because the viewer paused or sought.
    FelViewerMoved,
    ActivationRefused,
    ActivationError,
    ActivationTaskClosed,
    ActivationDeadline,
    UnprimedRefused,
    UnprimedError,
    UnprimedDeadline,
}

#[derive(Debug, Clone, Copy)]
enum PreparationStageCancellation {
    QualityIntent,
    BeforeReservation,
    Reservation,
    Prime,
    PrimeReadiness,
    Activation,
}

impl PreparationStageOutcome {
    fn refused(session_id: &str, reason: PreparationStageRefusal) -> Self {
        tracing::info!(target: "plurxd::http::hls",
            session = %crate::transcode::session_log_id(session_id),
            outcome = "refused", ?reason, "prepared successor staging ended");
        crate::playback_control::record_preparation_staged(false);
        Self::Refused(reason)
    }

    fn cancelled(session_id: &str, reason: PreparationStageCancellation) -> Self {
        tracing::info!(target: "plurxd::http::hls",
            session = %crate::transcode::session_log_id(session_id),
            outcome = "cancelled", ?reason, "prepared successor staging ended");
        crate::playback_control::record_preparation_staged(false);
        Self::Cancelled
    }
}

/// Delivery truth captured from the exact verified processing root before it
/// is handed to the staged incarnation. A requested destination or descriptive
/// candidate never supplies these facts.
#[derive(Clone, Copy)]
pub(super) struct StagedProcessingDelivery {
    pub(super) dolby_vision_profile: Option<u8>,
    pub(super) fel: Option<bool>,
    pub(super) may_wait_for_private_runway: bool,
    /// Where the viewer was when staging was asked for, so that a skip while
    /// it reserves and primes is still seen as one.
    pub(super) viewer: Option<(i64, std::time::Instant)>,
}

/// [`stage_prepared_successor_with_prime`] under identities the caller minted.
/// Preserve cancellation separately from a refused preparation: a live processed
/// upgrade displaced by incumbent demand waits for its next rendering exchange.
#[allow(clippy::too_many_arguments)]
pub(super) async fn stage_prepared_successor_as(
    state: &AppState,
    session_id: &str,
    route: &MediaSessionRoute,
    predecessor: &RemoteStartRequest,
    candidate: &crate::transcode::SessionRequest,
    source: Option<&plurx_core::domain::MediaFile>,
    successor_owner: &str,
    purpose: PreparationPurpose,
    accepted: AcceptedAsk,
    prime_worker: bool,
    ids: StagedSuccessorIds,
) -> PreparationStageOutcome {
    stage_prepared_successor_with_delivery_as(
        state,
        session_id,
        route,
        predecessor,
        candidate,
        source,
        successor_owner,
        purpose,
        accepted,
        prime_worker,
        ids,
        None,
        None,
    )
    .await
}

/// The remote verified upgrade is tied to its original charged attempt.
pub(super) struct DeferredFelStage {
    pub(super) recipe_json: String,
    pub(super) request_fingerprint: String,
    pub(super) cancellation_key: String,
    pub(super) desired_revision: Option<i64>,
    pub(super) duration_ms: i64,
    pub(super) owner_epoch: i64,
    #[cfg(target_os = "linux")]
    pub(super) prepared: super::create::AdaptiveOriginPrepared,
    #[cfg(target_os = "linux")]
    pub(super) deadline: tokio::time::Instant,
}

pub(super) fn prepared_transport(
    candidate: &crate::transcode::SessionRequest,
    source: &plurx_core::domain::MediaFile,
) -> Option<String> {
    if candidate.transport.as_deref() != Some("hlsjs") {
        return candidate.transport.clone();
    }
    // Safari can attach the offered HEVC rendition through native HLS even
    // when the incumbent used hls.js. Its startup and retired-object promises
    // must use the conservative transport until the loader is known.
    let may_attach_native_hevc = match candidate.kind {
        crate::transcode::SessionKind::Copy { .. } => {
            source.video_codec.as_ref().is_some_and(|codec| {
                ["hevc", "h265", "hevc10"]
                    .iter()
                    .any(|entry| codec.eq_ignore_ascii_case(entry))
            })
        }
        crate::transcode::SessionKind::Transcode { .. } => {
            candidate.hdr10
                || candidate.candidate_context.as_ref().is_some_and(|context| {
                    context.selected_candidate.grade == plurx_core::transcode::OutputGrade::Hdr10
                })
        }
    };
    if may_attach_native_hevc {
        None
    } else {
        candidate.transport.clone()
    }
}

impl DeferredFelStage {
    async fn adopt(
        &self,
        state: &AppState,
        preparation: &plurx_core::domain::MediaSessionPreparation,
    ) -> bool {
        #[cfg(target_os = "linux")]
        return super::create::adopt_deferred_fel_origin(
            state,
            &self.prepared,
            preparation,
            self.deadline,
        )
        .await
        .is_ok();

        #[cfg(not(target_os = "linux"))]
        {
            let _ = (state, preparation);
            false
        }
    }
}

/// Settle a pending split layout on a successor whose output is not captured:
/// it is served muxed.
///
/// An unbuilt successor was admitted for a split that may have kept the
/// incumbent's audio, so the muxed soundtrack it falls back to must still match
/// the incumbent's decoder. A verified peer's FEL has no such prediction to
/// lose. Its owner already rendered the muxed soundtrack, the response names
/// it, and the switch is the same one a local FEL successor makes: a new
/// player, whose audio does not have to match the incumbent's.
pub(super) fn settle_uncaptured_layout(
    predecessor: &crate::transcode::SessionRequest,
    staged: &mut crate::transcode::SessionRequest,
    source: &MediaFile,
    verified_by_peer: bool,
) -> Result<(), PreparationStageRefusal> {
    use crate::transcode::VodCopyLayout;
    if !staged
        .vod_copy_layout
        .as_ref()
        .is_some_and(VodCopyLayout::pending)
    {
        return Ok(());
    }
    if !verified_by_peer
        && matches!(
            staged.vod_copy_layout,
            Some(VodCopyLayout::PendingEncodedV1)
        )
        && !plurx_core::playback::audio::AudioDelivery::splice_compatible(
            predecessor.audio_delivery.as_ref(),
            predecessor.audio_index,
            staged.audio_delivery.as_ref(),
            staged.audio_index,
            &source.audio_streams,
        )
    {
        return Err(PreparationStageRefusal::AudioConfigurationChanged);
    }
    staged.split_audio = false;
    staged.vod_copy_layout = None;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn stage_prepared_successor_with_delivery_as(
    state: &AppState,
    session_id: &str,
    route: &MediaSessionRoute,
    predecessor: &RemoteStartRequest,
    candidate: &crate::transcode::SessionRequest,
    source: Option<&plurx_core::domain::MediaFile>,
    successor_owner: &str,
    purpose: PreparationPurpose,
    accepted: AcceptedAsk,
    prime_worker: bool,
    ids: StagedSuccessorIds,
    processing: Option<StagedProcessingDelivery>,
    deferred_fel: Option<&DeferredFelStage>,
) -> PreparationStageOutcome {
    // Saving the switch off takes the write side, persists the choice, and
    // settles every registered successor before releasing it. Holding this
    // read side through the final setting read and stage closes the race where
    // an older detached candidate reserved after the administrator disabled
    // preparation.
    let _handoff_transition = prepared_handoff_transition().read_owned().await;
    let setting = match state
        .store
        .get_setting(plurx_core::store::keys::PREPARED_QUALITY_HANDOFF)
        .await
    {
        Ok(value) => value,
        Err(_) => {
            return PreparationStageOutcome::refused(
                session_id,
                PreparationStageRefusal::SettingUnavailable,
            )
        }
    };
    let enabled = plurx_core::store::stored_switch(setting.as_deref(), true);
    if !enabled {
        trace_auto_preparation_stage(candidate, "disabled");
        return PreparationStageOutcome::refused(session_id, PreparationStageRefusal::Disabled);
    }
    let AcceptedAsk {
        prepared_proof,
        platform,
        film_time_ms: accepted_film_time_ms,
        desired_digest,
        planning_cancellation,
        planning_registration,
        quality_intent,
    } = accepted;
    if let Some(identity) = quality_intent.as_ref() {
        let cancelled = match state
            .store
            .quality_intent_cancelled(
                &identity.generation,
                &identity.client_instance_id,
                &identity.lifetime_id,
                i64::try_from(identity.recipe_revision).unwrap_or(i64::MAX),
            )
            .await
        {
            Ok(cancelled) => cancelled,
            Err(_) => {
                return PreparationStageOutcome::refused(
                    session_id,
                    PreparationStageRefusal::QualityIntentUnavailable,
                )
            }
        };
        if cancelled {
            trace_auto_preparation_stage(candidate, "intent_cancelled");
            if let Some(token) = planning_cancellation.as_ref() {
                token.cancel();
            }
            return PreparationStageOutcome::cancelled(
                session_id,
                PreparationStageCancellation::QualityIntent,
            );
        }
    }
    if let PreparationPurpose::PlannedRelocation(fence) = purpose {
        if !state.cluster.operations().outage_is_current(fence).await {
            return PreparationStageOutcome::refused(
                session_id,
                PreparationStageRefusal::RelocationSuperseded,
            );
        }
    }
    // The actor owns the slot. No live local worker means no slot to take, and
    // an expired, remote-owned or retired playback stages nothing.
    let Some(gate) = state.transcode.session_preparation_gate(session_id).await else {
        trace_auto_preparation_stage(candidate, "no_gate");
        // Counted, not silent: a decision that never reached a gate is
        // exactly what the first version of this did on every production
        // session, and an uncounted return made that indistinguishable from
        // "nothing was admitted".
        return PreparationStageOutcome::refused(
            session_id,
            PreparationStageRefusal::NoLocalWorkerGate,
        );
    };
    // The source snapshot has to be the file's real one. `0/0` is this
    // codebase's documented "this placement never read the file" sentinel, and
    // `takeover_source_matches` refuses a takeover on it forever — so writing
    // it as a placeholder would poison the successor the moment it committed.
    let Some(source) = source else {
        return PreparationStageOutcome::refused(
            session_id,
            PreparationStageRefusal::SourceUnavailable,
        );
    };
    let now_ms = crate::media_sessions::unix_ms();
    let StagedSuccessorIds {
        incarnation_id: staged_incarnation_id,
        session_id: staged_session_id,
    } = ids;
    // Where the successor actually begins: **where the viewer is**, not where
    // the predecessor was created and not how far it has fetched.
    //
    // `candidate` is the predecessor's request with only the selection fields
    // overwritten, so its `start_seconds` is the *original* start — committing
    // that would restart the film for a viewer forty minutes in. That much was
    // always true. What this previously did instead was
    // `media_origin_ms + fetched_through_ms`, and that is the other error:
    // the fetched frontier is a high-water mark, not a presentation time. It
    // reaches the end of a segment as soon as the client requests that segment,
    // it survives prefetch and retry, and after a backward seek it stays where
    // the client had already reached. Resuming there hands the viewer a
    // successor that starts past film they have never been shown — the very
    // discontinuity a prepared handoff exists to avoid. `OwnerLossResume`
    // documents the same hazard and pulls its frontier back by a whole segment
    // precisely because that path has no envelope to ask; this one does.
    //
    // `accepted_film_time_ms` is already absolute source-timeline film time, so
    // `media_origin_ms` must **not** be added back: the predecessor's origin is
    // baked into the position the client reported against it, and adding it
    // again would push a viewer thirty seconds into a film that started at
    // 00:01:30 out to 00:02:30.
    let resume_ms = accepted_film_time_ms;
    let mut staged_request = crate::transcode::SessionRequest {
        dv_processing_destination: candidate.dv_processing_destination,
        retain_output: None,
        dv_refit_digest: match candidate.kind {
            crate::transcode::SessionKind::Copy {
                convert_dolby_vision: true,
                ..
            } => candidate.dv_refit_digest.clone(),
            _ => None,
        },
        continuous_media: None,
        candidate_context: candidate.candidate_context.clone(),
        request_id: Some(staged_incarnation_id.clone()),
        start_seconds: resume_ms as f64 / 1_000.0,
        // A successor is its own generation, not a reopen of the one it
        // replaces. Carrying these across would stage a row claiming to be a
        // stall reopen of a session that is still playing.
        previous_session_id: None,
        reopen_reason: None,
        control_sequence: None,
        transport: prepared_transport(candidate, source),
        ..candidate.clone()
    };
    staged_request.prepare_vod_copy_layout();
    // A rolling successor starts on the rolling engine of the node that primes
    // it: worker ingress admits only immutable VOD, so a peer would refuse it
    // at prime time. Refuse it here, typed, rather than as a failed prime.
    if staged_request.presentation == crate::transcode::Presentation::Live
        && deferred_fel.is_none()
        && successor_owner != state.node_id
    {
        return PreparationStageOutcome::refused(
            session_id,
            PreparationStageRefusal::RollingRemoteOwner,
        );
    }
    let Some(local_user_id) = route.principal.local_user_id() else {
        return PreparationStageOutcome::refused(
            session_id,
            PreparationStageRefusal::PrincipalUnsupported,
        );
    };
    let captures_output = deferred_fel.is_none()
        && successor_owner_captures_output(
            state,
            successor_owner,
            staged_request.presentation,
            prime_worker,
        )
        .await;
    if !captures_output {
        if let Err(reason) = settle_uncaptured_layout(
            &predecessor.request,
            &mut staged_request,
            source,
            deferred_fel.is_some(),
        ) {
            return PreparationStageOutcome::refused(session_id, reason);
        }
    }
    // Early refusal of processed work the commit fence would retire anyway.
    // Decoder constraints are compared without their revisions, which create
    // and control number independently; the presentation target is compared
    // whole, revision included, exactly as the commit fence compares it.
    // Without an accepted snapshot the commit fence decides.
    if processing.is_some() && candidate.candidate_context.is_some() {
        let accepted = tokio::time::timeout(
            PREPARATION_STORE_BUDGET,
            gate.accepted_capabilities(route.incarnation_id.clone(), route.owner_epoch),
        )
        .await
        .ok()
        .flatten();
        if let Some(accepted) = accepted.filter(|accepted| accepted.decoder_caps.is_some()) {
            if accepted.presentation_target != predecessor.presentation_target
                || !crate::playback_control::same_decoder_constraints(
                    predecessor.decoder_caps.as_ref(),
                    accepted.decoder_caps.as_ref(),
                )
            {
                return PreparationStageOutcome::refused(
                    session_id,
                    PreparationStageRefusal::ProcessedCapabilitiesChanged,
                );
            }
        }
    }
    let staged_recipe = RemoteStartRequest {
        retained_output: None,
        retained_output_receiver: Some(1),
        candidate_catalog: candidate.candidate_context.as_ref().and_then(|context| {
            Some(crate::media_sessions::CandidateCatalogContext {
                caps: context.canonical_caps.clone()?,
                candidate: context.selected_candidate.clone(),
                binding: context.planning_binding.clone()?,
                catalog_query: context.catalog_query.clone(),
            })
        }),
        candidate_id: candidate
            .candidate_context
            .as_ref()
            .map(|context| context.candidate_id),
        presentation_target: predecessor.presentation_target,
        decoder_caps: predecessor.decoder_caps.clone(),
        protocol_version: crate::media_pool::PROTOCOL_VERSION,
        incarnation_id: staged_incarnation_id.clone(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
            user_id: local_user_id,
        },
        source_size: source.size,
        source_mtime: source.mtime,
        // Read from the predecessor rather than assumed: this decides whether
        // anything may ever take the successor over.
        typeless_playlist: predecessor.typeless_playlist,
        library_channel: predecessor.library_channel.clone(),
        request: staged_request.clone(),
    };
    let recipe_json = deferred_fel.map_or_else(
        || serde_json::to_string(&staged_recipe),
        |deferred| Ok(deferred.recipe_json.clone()),
    );
    let Ok(recipe_json) = recipe_json else {
        return PreparationStageOutcome::refused(
            session_id,
            PreparationStageRefusal::RecipeSerialization,
        );
    };
    // A real `StartResponse`, because every reader of a route's
    // `response_json` parses it as one — and `control_start_response` filters
    // on the bootstrap being present, so a row without it answers 404
    // `session_gone` on the successor's first exchange after commit.
    // The successor's indicator from what it was staged to deliver: a copy is
    // read off the source, a transcode off its selected candidate. Without a
    // candidate a transcode's outcome is not known yet, so it has none.
    let selected = staged_request
        .candidate_context
        .as_ref()
        .map(|context| &context.selected_candidate);
    let grade = match (&staged_request.kind, selected) {
        (_, Some(candidate)) => Some(candidate.grade),
        (crate::transcode::SessionKind::Copy { .. }, None) => {
            Some(plurx_core::transcode::OutputGrade::Sdr)
        }
        (crate::transcode::SessionKind::Transcode { .. }, None) => None,
    };
    let processed_profile = processing.and_then(|delivery| delivery.dolby_vision_profile);
    let processed_fel = processing.and_then(|delivery| delivery.fel);
    let (delivered_dynamic_range, delivered_dolby_vision_profile) = grade
        .map(|grade| {
            super::create::session_delivered_processing_shape(
                Some(source),
                &staged_request.kind,
                grade,
                processed_profile,
            )
        })
        .unwrap_or((None, None));
    let title_scan = super::create::session_title_scan(state, Some(source)).await;
    let mut enhancement = grade.and_then(|grade| {
        super::create::session_enhancement_with_title(
            Some(source),
            &staged_request.kind,
            grade,
            processed_profile,
            processed_fel,
            None,
            None,
            None,
            title_scan.as_ref(),
        )
    });
    // Ordinary prepared selections can attach a processed output without
    // carrying the upgrade trial's root here. Await current execution evidence
    // rather than inventing FEL from source tags or suppressing a later receipt.
    if processing.is_none() && selected.is_some_and(|candidate| candidate.processed_dv) {
        if let Some(enhancement) = enhancement.as_mut() {
            // Older native clients gate this snapshot but do not reconstruct
            // it from the receipt. Keep it neutral, without base-only reasons
            // that could contradict the eventual processed picture.
            enhancement.active.clear();
            enhancement.details.clear();
            enhancement.requires_effective_processing = true;
        }
    }
    let successor_owner_epoch = deferred_fel.map_or(1, |deferred| deferred.owner_epoch);
    // An automatic processed upgrade can be triggered outside an exchange.
    // Read the predecessor's accepted platform from the same fenced owner
    // that holds the preparation slot.
    let platform = if platform.is_none() && processing.is_some() {
        tokio::time::timeout(
            PREPARATION_STORE_BUDGET,
            gate.accepted_client_platform(route.incarnation_id.clone(), route.owner_epoch),
        )
        .await
        .ok()
        .flatten()
    } else {
        platform
    };
    // Media3 reads variant frame rate from a multivariant playlist. Freeze
    // the Android successor's envelope beside its capability so the serving
    // owner uses the same shape through preparation, commit and takeover.
    let single_variant = platform == Some(crate::playback_control::ClientPlatform::Android)
        && staged_request.presentation == crate::transcode::Presentation::Vod
        && candidate.continuous_media.is_none();
    let subtitle_catalog = if single_variant {
        None
    } else {
        match predecessor_subtitle_catalog(state, route, source).await {
            Ok(catalog) => catalog,
            Err(()) => {
                return PreparationStageOutcome::refused(
                    session_id,
                    PreparationStageRefusal::SourceUnavailable,
                )
            }
        }
    };
    if subtitle_catalog
        .as_ref()
        .is_some_and(|catalog| catalog.media(source).is_none())
    {
        return PreparationStageOutcome::refused(
            session_id,
            PreparationStageRefusal::SourceUnavailable,
        );
    }
    let playlist_url = if subtitle_catalog.is_some() {
        crate::media_sessions::PreparedVodPlaylist::Subtitles {
            acquisition_start_ms: resume_ms,
        }
    } else if single_variant {
        crate::media_sessions::PreparedVodPlaylist::SingleVariant
    } else {
        crate::media_sessions::PreparedVodPlaylist::Media
    }
    .url(&staged_session_id);
    // A staged copy keeps the file's HDR10+; a staged re-encode's encoding is
    // not built yet, so whether it carries it is unknown and it has no row.
    let (hdr10plus, delivered_hdr10plus) = grade.map_or((None, None), |grade| {
        super::create::session_hdr10plus(
            Some(source),
            &staged_request.kind,
            grade,
            None,
            None,
            false,
            staged_request
                .candidate_context
                .as_ref()
                .and_then(|context| context.canonical_caps.as_ref())
                .and_then(|caps| caps.display.as_ref())
                .and_then(|display| display.hdr10plus),
        )
    });
    let response = StartResponse {
        hdr10plus,
        processed_upgrade: None,
        enhancement,
        effective_processing: None,
        measured_candidate_outputs: None,
        delivered_audio: staged_request.prepared_audio_delivery(source),
        quality_catalog_status: candidate.quality_catalog.as_ref().map(
            |catalog| serde_json::json!({"complete": catalog.complete, "causes": catalog.causes}),
        ),
        display_aware_auto_protocol: predecessor
            .decoder_caps
            .as_ref()
            .filter(|_| candidate.quality_catalog.is_some())
            .map(|_| "route-v1".to_owned()),
        quality_candidate_id: candidate
            .candidate_context
            .as_ref()
            .map(|context| context.candidate_id),
        quality_candidates: candidate.quality_catalog.as_ref().map(|catalog| {
            plurx_core::playback::candidate::unique_public_candidates(
                catalog
                    .candidates
                    .iter()
                    .filter(|entry| entry.dispatch_supported && !entry.partial)
                    .map(|entry| entry.candidate.clone()),
            )
        }),
        session_id: staged_session_id.clone(),
        playlist_url,
        duration_ms: deferred_fel
            .map(|deferred| deferred.duration_ms)
            .or(source.duration_ms),
        start_seconds: resume_ms as f64 / 1_000.0,
        // VOD playlists retain the film's absolute zero origin. A rolling
        // successor instead begins its local timeline at this film boundary.
        // Copy may internally pull back to a keyframe, but the requested
        // boundary remains the client-visible handoff target just as it does
        // for an ordinary rolling create.
        media_origin_ms: Some(
            if staged_request.presentation == crate::transcode::Presentation::Vod {
                0
            } else {
                resume_ms
            },
        ),
        height: match staged_request.kind {
            crate::transcode::SessionKind::Transcode { height } => height,
            crate::transcode::SessionKind::Copy { .. } => source.height.unwrap_or_default(),
        },
        encoder: if staged_request.presentation == crate::transcode::Presentation::Vod {
            "vod"
        } else if matches!(
            staged_request.kind,
            crate::transcode::SessionKind::Copy { .. }
        ) {
            "copy"
        } else {
            "transcode"
        }
        .to_owned(),
        vod: staged_request.presentation == crate::transcode::Presentation::Vod,
        startup_seek_ready_ms: None,
        ladder: Vec::new(),
        prior_kbps: None,
        delivered_dynamic_range: delivered_dynamic_range.map(str::to_owned),
        delivered_dolby_vision_profile,
        delivered_hdr10plus,
        control: crate::playback_control::ControlBootstrap::new(
            &staged_session_id,
            &staged_incarnation_id,
            successor_owner_epoch,
            if staged_request.presentation == crate::transcode::Presentation::Vod {
                crate::playback_control::VOD_LEASE_TIMEOUT_MS
            } else {
                crate::playback_control::ROLLING_LEASE_TIMEOUT_MS
            },
        ),
        plan_notes: vec![PREPARED_SUCCESSOR_PLAN_NOTE.to_owned()],
    };
    let mut response_value = match serde_json::to_value(response) {
        Ok(value) => value,
        Err(_) => {
            return PreparationStageOutcome::refused(
                session_id,
                PreparationStageRefusal::ResponseSerialization,
            )
        }
    };
    if deferred_fel.is_some() {
        response_value
            .as_object_mut()
            .expect("StartResponse serializes as an object")
            .insert("deferred_fel_stage".to_owned(), true.into());
    }
    if single_variant {
        response_value
            .as_object_mut()
            .expect("StartResponse object")
            .insert(
                PREPARED_PLAYLIST_SHAPE_FIELD.to_owned(),
                serde_json::Value::String(PREPARED_SINGLE_VARIANT_SHAPE.to_owned()),
            );
    }
    if let Some(catalog) = subtitle_catalog {
        let object = response_value
            .as_object_mut()
            .expect("StartResponse object");
        object.insert(
            PREPARED_PLAYLIST_SHAPE_FIELD.to_owned(),
            PREPARED_SUBTITLE_SHAPE.into(),
        );
        object.insert(
            PREPARED_SUBTITLE_CATALOG_FIELD.to_owned(),
            serde_json::json!(catalog),
        );
    }
    if captures_output {
        // The independent copy can fail packet verification or admission.
        // Reserve the exact paired answer as an alternative only when its
        // decoder configuration also matches the incumbent.
        if matches!(
            staged_request.vod_copy_layout,
            Some(crate::transcode::VodCopyLayout::PendingEncodedV1)
        ) && staged_request
            .audio_delivery
            .as_ref()
            .is_some_and(|audio| audio.transcodes())
            && response_value["delivered_audio"]["action"]["kind"] == "copy"
            && plurx_core::playback::audio::AudioDelivery::splice_compatible(
                predecessor.request.audio_delivery.as_ref(),
                predecessor.request.audio_index,
                staged_request.audio_delivery.as_ref(),
                staged_request.audio_index,
                &source.audio_streams,
            )
        {
            response_value["prepared_paired_audio"] =
                serde_json::json!(staged_request.audio_delivery);
        }
        response_value
            .as_object_mut()
            .expect("StartResponse object")
            .insert(
                "prepared_output_capture_pending".into(),
                serde_json::Value::Bool(true),
            );
    }
    if let Some(caps) = retained_planning_caps(&route.response_json) {
        response_value
            .as_object_mut()
            .expect("StartResponse serializes as an object")
            .insert(
                PLANNING_CAPS_RESPONSE_FIELD.to_owned(),
                match serde_json::to_value(caps) {
                    Ok(value) => value,
                    Err(_) => {
                        return PreparationStageOutcome::refused(
                            session_id,
                            PreparationStageRefusal::PlanningCapsSerialization,
                        )
                    }
                },
            );
    }
    if let Some(overrides) = retained_planning_overrides(&route.response_json) {
        response_value
            .as_object_mut()
            .expect("StartResponse serializes as an object")
            .insert(
                PLANNING_OVERRIDES_RESPONSE_FIELD.to_owned(),
                match serde_json::to_value(overrides) {
                    Ok(value) => value,
                    Err(_) => {
                        return PreparationStageOutcome::refused(
                            session_id,
                            PreparationStageRefusal::PlanningOverridesSerialization,
                        )
                    }
                },
            );
    }
    if let PreparationPurpose::PlannedRelocation(fence) = purpose {
        response_value
            .as_object_mut()
            .expect("StartResponse serializes as an object")
            .insert(
                PREPARATION_REASON_RESPONSE_FIELD.to_owned(),
                serde_json::Value::String(format!("planned_relocation:{}", fence.identity())),
            );
    }
    let Ok(response_json) = serde_json::to_string(&response_value) else {
        return PreparationStageOutcome::refused(
            session_id,
            PreparationStageRefusal::ResponseSerialization,
        );
    };
    let executor = crate::playback_control::PreparationExecutor::new(
        Arc::clone(&state.store),
        gate,
        route.principal.clone(),
        route.playback_id.clone(),
        route.owner_node_id.clone(),
        route.owner_epoch,
    )
    // The ask this successor is being built for, recorded on the slot so an
    // acknowledgement arriving later is judged against the ask that is current
    // then rather than against the one that started the work.
    .asking(desired_digest.clone());
    let preparation = plurx_core::domain::MediaSessionPreparation {
        quality_cancellation_key: deferred_fel
            .map(|deferred| deferred.cancellation_key.clone())
            .or_else(|| {
                quality_intent
                    .as_ref()
                    .map(quality_cancellation_receipt_key)
            }),
        incarnation_id: staged_incarnation_id,
        session_id: staged_session_id,
        principal: route.principal.clone(),
        playback_id: route.playback_id.clone(),
        // Recorded now rather than read fresh at commit, so a lost CAS aborts
        // this successor and never reaps a newer player generation.
        expected_predecessor_incarnation_id: route.incarnation_id.clone(),
        expected_predecessor_owner_node_id: route.owner_node_id.clone(),
        expected_predecessor_owner_epoch: route.owner_epoch,
        // The successor's own intent, not the predecessor's: the
        // fingerprint encodes `kind` and `start_seconds`, both of which this
        // row deliberately changes.
        request_fingerprint: deferred_fel.map_or_else(
            || {
                staged_request.durable_intent_fingerprint(
                    &plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                        user_id: local_user_id,
                    },
                )
            },
            |deferred| deferred.request_fingerprint.clone(),
        ),
        owner_node_id: successor_owner.to_owned(),
        recipe_json,
        response_json,
        media_origin_ms: if staged_request.presentation == crate::transcode::Presentation::Vod {
            0
        } else {
            resume_ms
        },
        now_ms,
        // Read here rather than carried from the exchange that triggered this,
        // and re-compared inside the admission transaction. The awaits between
        // that exchange and this line — the source file read, the height
        // resolution — are exactly where a newer ask lands, and a value
        // captured before them would prove only that the ask had not changed
        // before the work started.
        expected_desired_revision: if let Some(deferred) = deferred_fel {
            deferred.desired_revision
        } else {
            state
                .store
                .desired_selection(&route.principal, &route.playback_id)
                .await
                .ok()
                .flatten()
                .map(|desired| desired.revision)
        },
        deadline_ms: now_ms.saturating_add(PREPARATION_DEADLINE_MS),
    };
    if prime_worker {
        if let PreparationPurpose::PlannedRelocation(fence) = purpose {
            if !state.cluster.operations().outage_is_current(fence).await {
                return PreparationStageOutcome::refused(
                    session_id,
                    PreparationStageRefusal::RelocationSuperseded,
                );
            }
        }
        let active = ActivePreparedSuccessor {
            state: state.clone(),
            executor: executor.clone(),
            preparation: preparation.clone(),
            purpose,
            deferred_fel: deferred_fel.is_some(),
            verified_fel_upgrade: processing.is_some_and(|delivery| {
                delivery.fel == Some(true) && delivery.dolby_vision_profile == Some(8)
            }),
            processed_upgrade: processing.is_some(),
            owner_epoch: successor_owner_epoch,
            cached_recovery_owner: None,
            cached_accepted_wait: None,
            planning_registration: planning_registration.clone(),
            quality_intent,
            cancelled: planning_cancellation
                .unwrap_or_else(tokio_util::sync::CancellationToken::new),
        };
        // A test's only way to put a supersession into the window the comment
        // below names (`delay_preparation_registration`). Production's point
        // is ready at its first poll, so the window has no suspension point.
        state
            .hls_route_hooks
            .get()
            .before_preparation_registered(&preparation.playback_id)
            .await;
        // Publish cancellation ownership before the Store future is polled.
        // A wait or settings disable may then cancel an in-flight reservation;
        // the detached reservation owner reconciles a late commit exactly.
        if let Some(registered) = planning_registration.as_ref() {
            registered.store(true, std::sync::atomic::Ordering::Release);
        }
        register_active_preparation(active.clone());
        // Between this task's last await and the line above there is no
        // suspension point, so a supersession landing in that window is
        // invisible to the guard's own checks. Reading the flag once more here,
        // after the registry names the successor, is what closes it: from this
        // point on `cancel_preparations_for_superseded_predecessor` can see the
        // entry itself, and before it the guard could.
        if active.cancelled.is_cancelled()
            || pending_candidate_superseded(&preparation.playback_id, desired_digest.as_deref())
        {
            if let Some(active) = take_active_preparation(&preparation.incarnation_id) {
                spawn_cancelled_preparation(active, "predecessor superseded by a new session");
            }
            return PreparationStageOutcome::cancelled(
                session_id,
                PreparationStageCancellation::BeforeReservation,
            );
        }
        arm_preparation_foreground_watch(active.clone());
        let reserved = if let Some(deferred) = deferred_fel {
            let guard = ReservedPreparationGuard::new(active.clone());
            if deferred.adopt(state, &preparation).await {
                Ok(guard)
            } else {
                Err(ReservationEnd::Refused(
                    PreparationStageRefusal::ReservationRefused,
                ))
            }
        } else {
            reserve_preparation_before(active.clone()).await
        };
        let reservation = match reserved {
            Ok(reservation) => reservation,
            Err(ReservationEnd::Refused(reason)) => {
                return PreparationStageOutcome::refused(session_id, reason)
            }
            Err(ReservationEnd::Cancelled) => {
                return PreparationStageOutcome::cancelled(
                    session_id,
                    PreparationStageCancellation::Reservation,
                )
            }
        };
        if let PreparationPurpose::PlannedRelocation(fence) = purpose {
            if !state.cluster.operations().outage_is_current(fence).await {
                return PreparationStageOutcome::refused(
                    session_id,
                    PreparationStageRefusal::RelocationSuperseded,
                );
            }
        }
        let prime_deadline = Instant::now() + PREPARATION_PRIME_BUDGET;
        // A local VOD prime resurrects the whole create pipeline: it runs on
        // its own worker task, never beneath this candidate's staging frames.
        let mut local_vod_prime = None;
        // Everything the prime admits serves this playback. Its own work is
        // never foreground pressure against its own successor.
        let prime_owner = crate::admission::DemandOwner::playback(&preparation.playback_id);
        let prime = crate::admission::scope_demand_owner(prime_owner, async {
            if deferred_fel.is_some() {
                // The original authenticated staged Adopt already attached
                // the verified private window under this exact reservation.
                true
            } else if successor_owner == state.node_id {
                if staged_request.presentation == crate::transcode::Presentation::Live {
                    prime_live_prepared_session(
                        state,
                        &staged_recipe,
                        &preparation.session_id,
                        &route.recovery_epoch,
                        1,
                        prime_deadline.into(),
                    )
                    .await
                } else {
                    match state
                        .transcode
                        .session_adoption_token(&preparation.session_id)
                    {
                        Some(adoption) => {
                            let owner = crate::transcode::PreparedVodOwner {
                                node_id: state.node_id.clone(),
                                source_authority: Some(std::sync::Arc::new(state.clone())),
                            };
                            local_vod_prime
                                .insert(state.transcode.spawn_vod_prepare_first(
                                    preparation.recipe_json.clone(),
                                    preparation.session_id.clone(),
                                    local_user_id,
                                    owner,
                                    adoption,
                                    Some(preparation.expected_predecessor_owner_epoch),
                                    prime_deadline,
                                ))
                                .join()
                                .await
                        }
                        None => false,
                    }
                }
            } else {
                state
                    .media_sessions
                    .prepare_remote(
                        successor_owner,
                        &remote_prepare_request(
                            &preparation.incarnation_id,
                            &preparation.session_id,
                            local_user_id,
                            preparation.expected_predecessor_owner_epoch,
                            captures_output,
                        ),
                        prime_deadline.into(),
                    )
                    .await
                    .is_ok()
            }
        });
        // This frame still owns the reservation guard through prime/readiness.
        // Neither inner bool operation cancels this token on failure, so a
        // ready cancellation is outside displacement, even if it also caused
        // the worker or seal check to answer false. Activation differs: its
        // detached guard can cancel the token while cleaning up its own refusal.
        let primed = tokio::select! {
            biased;
            () = active.cancelled.cancelled() => None,
            primed = prime => Some(primed),
        };
        let Some(primed) = primed else {
            // Settle the prime's own guards before this frame releases the
            // reservation, as dropping an inline prime did.
            if let Some(prime) = local_vod_prime.take() {
                prime.cancel().await;
            }
            return PreparationStageOutcome::cancelled(
                session_id,
                PreparationStageCancellation::Prime,
            );
        };
        // A completed prime refusal is terminal. Do not let a later cleanup
        // cancellation relabel that known failure as displacement.
        if !primed {
            return PreparationStageOutcome::refused(
                session_id,
                PreparationStageRefusal::PrimeFailed,
            );
        }
        let prime_ready = tokio::select! {
            biased;
            () = active.cancelled.cancelled() => return PreparationStageOutcome::cancelled(session_id, PreparationStageCancellation::PrimeReadiness),
            ready = state.transcode.prepared_prime_is_ready(&preparation, primed) => ready,
        };
        if !prime_ready {
            trace_auto_preparation_stage(candidate, "prime_not_ready");
            return PreparationStageOutcome::refused(
                session_id,
                PreparationStageRefusal::PrimeNotReady,
            );
        }
        let private_runway_head_start = super::processed_upgrade::fel_offer_head_start_ms(platform)
            .filter(|_| {
                successor_owner == state.node_id
                    && staged_request.presentation == crate::transcode::Presentation::Vod
                    && candidate.continuous_media.is_none()
                    && processing.is_some_and(|delivery| delivery.may_wait_for_private_runway)
            });
        if let Some(head_start_ms) = private_runway_head_start {
            use super::processed_upgrade::{
                fel_minimum_runway, fel_offer_interval, viewer_sought_forward,
                SUCCESSOR_MAX_HEAD_START_MS, VIEWER_MOVED,
            };
            const VIEWER_PASSED_SWITCH: &str = "viewer_passed_switch";

            let runway = tokio::select! {
                biased;
                () = active.cancelled.cancelled() => return PreparationStageOutcome::cancelled(
                    session_id, PreparationStageCancellation::PrimeReadiness),
                runway = tokio::time::timeout_at(
                    prime_deadline.into(),
                    state.transcode.prepared_vod_runway(&preparation),
                ) => runway.ok().flatten(),
            };
            let Some(runway) = runway else {
                tracing::info!(target: "plurxd::http::hls",
                    session = %crate::transcode::session_log_id(session_id),
                    cause = "no_attachment", "FEL successor runway not ready");
                return PreparationStageOutcome::refused(
                    session_id,
                    PreparationStageRefusal::FelRunwayUnavailable,
                );
            };
            let mut seen = processing.and_then(|delivery| delivery.viewer);
            let mut sought = false;
            let fill = async {
                loop {
                    let viewer = state
                        .transcode
                        .session_playhead_estimate_ms(session_id)
                        .await;
                    if let Some(now) = viewer {
                        sought |= seen.is_some_and(|(then, at)| {
                            viewer_sought_forward(then, now, at.elapsed())
                        });
                        seen = Some((now, std::time::Instant::now()));
                        if now > resume_ms.saturating_add(SUCCESSOR_MAX_HEAD_START_MS) {
                            return Err(if sought {
                                VIEWER_MOVED
                            } else {
                                VIEWER_PASSED_SWITCH
                            });
                        }
                    }
                    let offer =
                        viewer.and_then(|ms| fel_offer_interval(ms, resume_ms, head_start_ms));
                    let in_offer_window = offer.is_some();
                    let interval = offer.unwrap_or_else(|| fel_minimum_runway(resume_ms));
                    if runway.prepare(interval).await && in_offer_window {
                        return Ok(());
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            };
            let ready = tokio::select! {
                biased;
                () = active.cancelled.cancelled() => None,
                ready = tokio::time::timeout_at(prime_deadline.into(), fill) => Some(ready.unwrap_or(Err("deadline"))),
            };
            // Readiness retires the frontier. On failure or cancellation the
            // reservation guard shuts down this exact owner. Keep that cleanup
            // outside the request's bounded wait.
            let Some(ready) = ready else {
                return PreparationStageOutcome::cancelled(
                    session_id,
                    PreparationStageCancellation::PrimeReadiness,
                );
            };
            // The switch is seconds ahead of a playing viewer. One who has still
            // not reached it when the budget ends paused, or sought back.
            let ready = ready.map_err(|cause| match seen {
                Some((viewer, _)) if cause == "deadline" && viewer < resume_ms => VIEWER_MOVED,
                _ => cause,
            });
            if let Err(cause) = ready {
                let layout = runway.layout_name().await;
                tracing::info!(target: "plurxd::http::hls",
                    session = %crate::transcode::session_log_id(session_id),
                    cause, layout,
                    "FEL successor runway not ready");
                return PreparationStageOutcome::refused(
                    session_id,
                    match cause {
                        VIEWER_MOVED => PreparationStageRefusal::FelViewerMoved,
                        VIEWER_PASSED_SWITCH => PreparationStageRefusal::FelRunwayLate,
                        _ => PreparationStageRefusal::FelRunwayUnavailable,
                    },
                );
            }
        }
        if let PreparationPurpose::PlannedRelocation(fence) = purpose {
            if !state.cluster.operations().outage_is_current(fence).await {
                return PreparationStageOutcome::refused(
                    session_id,
                    PreparationStageRefusal::RelocationSuperseded,
                );
            }
        }
        let cached_recovery_owner = if successor_owner == state.node_id
            && matches!(purpose, PreparationPurpose::SelectionChange)
        {
            tokio::time::timeout_at(
                prime_deadline.into(),
                state
                    .transcode
                    .prepared_cached_recovery_owner(&preparation, predecessor),
            )
            .await
            .ok()
            .flatten()
        } else {
            None
        };
        if active.cancelled.is_cancelled() {
            return PreparationStageOutcome::cancelled(
                session_id,
                PreparationStageCancellation::Activation,
            );
        }
        // A completed Store refusal keeps its classification even when its
        // own guard cleanup also makes the cancellation branch ready. Without
        // a completed answer, the live cancellation branch still wins.
        let activated = tokio::select! {
            biased;
            activated = activate_preparation_before(reservation) => activated,
            () = active.cancelled.cancelled() => return PreparationStageOutcome::cancelled(session_id, PreparationStageCancellation::Activation),
        };
        let guard = match activated {
            // A success answered in the same poll as an outside cancellation
            // is a successor the watcher is tearing down: dropping the guard
            // settles it, and the cancellation keeps its retry. Refusals keep
            // their classification (no recheck on the failure arm).
            Ok(_guard) if active.cancelled.is_cancelled() => {
                return PreparationStageOutcome::cancelled(
                    session_id,
                    PreparationStageCancellation::Activation,
                )
            }
            Ok(guard) => guard,
            Err(reason) => return PreparationStageOutcome::refused(session_id, reason),
        };
        return {
            let active = guard.disarm();
            // Arm cleanup before publishing the optional proof or observations.
            arm_preparation_deadline(active.clone());
            if let Some(proof) = cached_recovery_owner {
                record_cached_recovery_owner_if_registered(&active, proof);
            }
            if successor_owner == state.node_id {
                if let Some(proof) = prepared_proof.as_ref() {
                    // Bounded by the shared advisory stage; a registration
                    // that misses it leaves the stage without link evidence.
                    let _ = tokio::time::timeout_at(
                        super::link_receipts::advisory_deadline(),
                        proof.register(
                            state,
                            &active.preparation.session_id,
                            &active.preparation.incarnation_id,
                            active.preparation.deadline_ms,
                            active.cancelled.clone(),
                        ),
                    )
                    .await;
                }
            }
            // A locally owned ordinary successor gets the processed upgrade a
            // create would have left it (review 3 S3): it waits for the
            // successor's own first presented frame, which its commit proves
            // ([`super::processed_upgrade::note_presented`]). The processed
            // upgrade's own successor, and any processed successor, is already
            // the upgrade.
            let processed = staged_request.dv_processing_destination.is_some()
                || staged_request
                    .candidate_context
                    .as_ref()
                    .is_some_and(|context| context.selected_candidate.processed_dv);
            // The upgrade's own request-only gates, as the create runs them,
            // where this successor's planning snapshot is in hand; a source
            // with no Dolby Vision metadata a processed destination could use
            // is never one. Without a snapshot the trial's own gates decide.
            let applies = matches!(source.dolby_vision.profile, Some(5 | 7 | 8))
                && staged_request
                    .candidate_context
                    .as_ref()
                    .and_then(|context| context.planning_snapshot.as_deref())
                    .is_none_or(|snapshot| {
                        matches!(
                            crate::transcode::TranscodeManager::processed_upgrade_gates(
                                &staged_request,
                                snapshot,
                                staged_request.hdr10,
                            ),
                            Ok(Some(_))
                        )
                    });
            if successor_owner == state.node_id
                && !processed
                && applies
                && staged_request.presentation == crate::transcode::Presentation::Vod
            {
                super::processed_upgrade::register(super::processed_upgrade::UpgradeIntent {
                    user_id: local_user_id,
                    playback_id: active.preparation.playback_id.clone(),
                    session_id: active.preparation.session_id.clone(),
                    incarnation_id: active.preparation.incarnation_id.clone(),
                    request: staged_request.clone(),
                    hdr10_intent: staged_request.hdr10,
                    auto_policy: staged_request.automatic,
                    // The control exchange that asked for this successor
                    // carries no network identity or link receipt; recovery
                    // and link admission read none, as for a start without
                    // them.
                    network: None,
                    network_prior: None,
                    incumbent_receipt: None,
                });
            }
            trace_auto_preparation_stage(candidate, "activated");
            crate::playback_control::record_preparation_staged(true);
            PreparationStageOutcome::Staged
        };
    }

    let staged = tokio::time::timeout(PREPARATION_STORE_BUDGET, executor.stage(&preparation)).await;
    match staged {
        Ok(Ok(true)) => {
            crate::playback_control::record_preparation_staged(true);
            PreparationStageOutcome::Staged
        }
        Ok(Ok(false)) => {
            PreparationStageOutcome::refused(session_id, PreparationStageRefusal::UnprimedRefused)
        }
        Ok(Err(_)) => {
            PreparationStageOutcome::refused(session_id, PreparationStageRefusal::UnprimedError)
        }
        Err(_) => {
            PreparationStageOutcome::refused(session_id, PreparationStageRefusal::UnprimedDeadline)
        }
    }
}

pub(super) async fn retire_prepared_worker(
    state: &impl ActivationServices,
    owner_node_id: &str,
    incarnation_id: &str,
    session_id: &str,
    owner_epoch: i64,
    reason: &'static str,
    deferred_fel: bool,
) -> bool {
    if owner_node_id == state.node_id() {
        state
            .transcode()
            .begin_session_terminal(session_id, crate::vodserve::Terminal::Replaced, reason)
            .await;
        state.transcode().complete_session_release(session_id);
        true
    } else {
        match state
            .media_sessions()
            .abort_remote(
                owner_node_id,
                &RemoteAbortRequest {
                    incarnation_id: incarnation_id.to_owned(),
                    session_id: session_id.to_owned(),
                    expected_owner_epoch: owner_epoch,
                    reason: deferred_fel
                        .then(|| crate::vodserve::Terminal::Replaced.control_reason().into()),
                },
            )
            .await
        {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(target: "plurxd::http::hls", ?error, owner = %owner_node_id, %reason, "remote prepared worker cleanup did not settle");
                false
            }
        }
    }
}

/// Free the actor slot, durable row, and exact worker when nobody claims the
/// successor before its fixed deadline. The registry transfer means a commit,
/// explicit abort, settings disable, or incumbent wait can take ownership
/// first; the timer then observes no entry and cannot retire the winner.
fn arm_preparation_deadline(active: ActivePreparedSuccessor) {
    let deadline_ms = active.preparation.deadline_ms.saturating_sub(unix_ms());
    let staged_incarnation_id = active.preparation.incarnation_id.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(deadline_ms.max(0) as u64)).await;
        if let Some(active) = take_active_preparation(&staged_incarnation_id) {
            // The one place a reap is visible in the log: correlate it with a
            // client that withdrew on its own `expires_in_ms` deadline.
            tracing::info!(
                target: "plurxd::http::hls",
                session = %crate::transcode::session_log_id(&active.preparation.session_id),
                playback = %active.preparation.playback_id,
                staged_ms = unix_ms().saturating_sub(active.preparation.now_ms),
                "prepared successor reached its deadline uncommitted; reaping it"
            );
            settle_cancelled_preparation(active, "prepared successor expired").await;
        }
    });
}

#[cfg(test)]
mod quality_cancellation_tests;
