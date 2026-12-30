//! App-owned HLS route hooks and their per-state test fixtures.

use std::sync::Arc;
use std::time::Duration;

#[cfg(any(test, feature = "test-support"))]
use plurxd_base::seam_hooks::{AsyncPause, PauseSlot, ASYNC_PAUSE_BOUND};
use plurxd_base::seam_hooks::{HookFuture, HookReady, HookSlot};

/// The points of the HLS route group that a race test can pause at, delay,
/// fault or observe, and the one alternate path it can choose
/// (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8, Decision D-M8-J).
///
/// The application holds these in a [`HlsRouteHookSlot`] in every build.
/// Production never fills the slot, so every point reads
/// [`NoopHlsRouteHooks`]: the awaited points are ready at their first poll,
/// the faults never fire, the records do nothing and a prepared successor is
/// always primed. The paths below therefore have the same await points in the
/// test and release binaries. A paused or delayed hook's timing is still a
/// test artefact: what this makes identical is the set of await points, not
/// scheduling. `Any` is a supertrait only so a test can reach the test hooks
/// behind the state.
pub trait HlsRouteHooks: std::any::Any + Send + Sync {
    /// A create's claim has recorded the viewer's ask (D3c) and the create
    /// holds the revision it recorded, before it places the session and
    /// activates.
    fn after_create_ask_recorded(&self) -> HookFuture<'_>;
    /// Whether the staged-ledger read of a control exchange for
    /// `incarnation_id` fails, in place of its result.
    fn staged_read_fault(&self, incarnation_id: &str) -> bool;
    /// A control exchange that may have dispatched a preparation candidate
    /// for `playback_id` is about to read the pending map to answer.
    fn before_dispatch_answer(&self, playback_id: &str) -> HookFuture<'_>;
    /// A preparation settlement for `incarnation_id` has its executor and
    /// retry deadline, before it settles anything.
    fn before_preparation_settlement(&self, incarnation_id: &str) -> HookFuture<'_>;
    /// How long the settlement for `incarnation_id` may retry, given what
    /// production allows. Asked before `before_preparation_settlement`.
    fn preparation_settlement_budget(
        &self,
        _incarnation_id: &str,
        production: Duration,
    ) -> Duration {
        production
    }
    /// Whether the next commit attempt of the settlement for
    /// `incarnation_id` fails transiently, so it backs off and retries.
    fn preparation_settlement_fault(&self, incarnation_id: &str) -> bool;
    /// The detached preparation candidate for `incarnation_id` is finished,
    /// on every exit.
    fn preparation_candidate_finished(&self, incarnation_id: &str);
    /// A preparation candidate for `playback_id` has read its source and is
    /// about to plan.
    fn before_preparation_planning(&self, playback_id: &str) -> HookFuture<'_>;
    /// Whether planning the candidate for `playback_id` is refused, taking the
    /// exit an unplannable candidate takes.
    fn refuses_preparation_planning(&self, playback_id: &str) -> bool;
    /// Whether an admitted candidate stages and primes its successor, as
    /// production always does. `false` stages the durable row only, on this
    /// node, as a selection change: decision tests use synthetic media rows
    /// and never launch ffmpeg.
    fn primes_prepared_successor(&self) -> bool;
    /// A priming successor for `playback_id` is built, before it registers
    /// for cancellation.
    fn before_preparation_registered(&self, playback_id: &str) -> HookFuture<'_>;
    /// A release of `session` has closed its publication fence, before the
    /// durable End.
    fn after_release_fence_closed(&self, session: &str) -> HookFuture<'_>;
    /// A release of `session` has committed its durable tombstone and
    /// projected it locally, before the remote owner or the VOD reader is
    /// told.
    fn after_release_tombstoned(&self, session: &str) -> HookFuture<'_>;
    /// Whether the durable End of `session` is commit-unknown, in place of
    /// the Store's answer.
    fn release_commit_unknown(&self, session: &str) -> bool;
    /// A status request for `session` resolved to a local owner and is about
    /// to query its actor.
    fn status_local_lookup(&self, session: &str);
    /// A link-evidence claim has validated its source and its source fence,
    /// before it rechecks a staged observation and reads the final route.
    fn after_link_source_validated(&self) -> HookFuture<'_>;
    /// A link-evidence claim for a staged successor has read its final
    /// route, before it judges that route.
    fn after_staged_link_route_read(&self) -> HookFuture<'_>;
}

/// What production installs: every point is already ready, no fault fires,
/// nothing is recorded, and every admitted successor is primed.
pub struct NoopHlsRouteHooks;

impl HlsRouteHooks for NoopHlsRouteHooks {
    fn after_create_ask_recorded(&self) -> HookFuture<'_> {
        Box::pin(HookReady)
    }

    fn staged_read_fault(&self, _: &str) -> bool {
        false
    }

    fn before_dispatch_answer(&self, _: &str) -> HookFuture<'_> {
        Box::pin(HookReady)
    }

    fn before_preparation_settlement(&self, _: &str) -> HookFuture<'_> {
        Box::pin(HookReady)
    }

    fn preparation_settlement_fault(&self, _: &str) -> bool {
        false
    }

    fn preparation_candidate_finished(&self, _: &str) {}

    fn before_preparation_planning(&self, _: &str) -> HookFuture<'_> {
        Box::pin(HookReady)
    }

    fn refuses_preparation_planning(&self, _: &str) -> bool {
        false
    }

    fn primes_prepared_successor(&self) -> bool {
        true
    }

    fn before_preparation_registered(&self, _: &str) -> HookFuture<'_> {
        Box::pin(HookReady)
    }

    fn after_release_fence_closed(&self, _: &str) -> HookFuture<'_> {
        Box::pin(HookReady)
    }

    fn after_release_tombstoned(&self, _: &str) -> HookFuture<'_> {
        Box::pin(HookReady)
    }

    fn release_commit_unknown(&self, _: &str) -> bool {
        false
    }

    fn status_local_lookup(&self, _: &str) {}

    fn after_link_source_validated(&self) -> HookFuture<'_> {
        Box::pin(HookReady)
    }

    fn after_staged_link_route_read(&self) -> HookFuture<'_> {
        Box::pin(HookReady)
    }
}

/// Per-state slot for the HLS route hooks.
pub type HlsRouteHookSlot = HookSlot<dyn HlsRouteHooks>;

/// Create an empty slot that reads [`NoopHlsRouteHooks`] until a test fills it.
pub fn unfilled_hls_route_hooks() -> Arc<HlsRouteHookSlot> {
    Arc::new(HookSlot::new(&NoopHlsRouteHooks))
}

#[cfg(any(test, feature = "test-support"))]
type Keyed<T> = std::sync::Mutex<std::collections::HashMap<String, T>>;
#[cfg(any(test, feature = "test-support"))]
type KeySet = std::sync::Mutex<std::collections::HashSet<String>>;

/// The route group's test hooks: the tables the routes' module statics used
/// to be, keyed by session, incarnation or playback id, now per state.
///
/// Every state built by the daemon's hooked test constructor holds these with
/// priming turned off, so its admitted candidates stage without priming, as
/// every test build did before, until a test calls
/// [`prime_prepared_successors`]. A state built by the production constructor
/// reads the no-op until a test arms a point on it; arming installs these
/// answering priming as the no-op did, so a test can hold a point on the
/// production path without leaving it.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub struct HlsRouteTestHooks {
    create_ask_recorded: PauseSlot,
    staged_read_faults: KeySet,
    dispatch_answer_pauses: Keyed<Arc<AsyncPause>>,
    dispatch_settle_waits: Keyed<fn(&str) -> bool>,
    preparation_settlement_delays: Keyed<Duration>,
    preparation_settlement_pauses: Keyed<Arc<AsyncPause>>,
    preparation_settlement_faults: Keyed<usize>,
    completed_preparation_candidates: KeySet,
    preparation_planning_faults: Keyed<(Duration, bool)>,
    preparation_planning_refusals: KeySet,
    primes_prepared_successors: std::sync::atomic::AtomicBool,
    preparation_registration_delays: Keyed<Duration>,
    preparation_registration_pauses: Keyed<Arc<AsyncPause>>,
    release_fence_pauses: Keyed<Arc<AsyncPause>>,
    release_tombstone_pauses: Keyed<Arc<AsyncPause>>,
    release_errors: KeySet,
    status_lookup_observers: Keyed<Arc<std::sync::atomic::AtomicUsize>>,
    link_source_validated: PauseSlot,
    staged_link_route_read: PauseSlot,
}

#[cfg(any(test, feature = "test-support"))]
fn locked<T>(table: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    table
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(any(test, feature = "test-support"))]
fn delayed(delay: Option<Duration>) -> HookFuture<'static> {
    Box::pin(async move {
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
    })
}

#[cfg(any(test, feature = "test-support"))]
fn held(pause: Option<Arc<AsyncPause>>) -> HookFuture<'static> {
    Box::pin(async move {
        if let Some(pause) = pause {
            pause.hold().await;
        }
    })
}

#[cfg(any(test, feature = "test-support"))]
impl HlsRouteHooks for HlsRouteTestHooks {
    fn after_create_ask_recorded(&self) -> HookFuture<'_> {
        self.create_ask_recorded.hold()
    }

    fn staged_read_fault(&self, incarnation_id: &str) -> bool {
        locked(&self.staged_read_faults).remove(incarnation_id)
    }

    fn before_dispatch_answer(&self, playback_id: &str) -> HookFuture<'_> {
        let pause = locked(&self.dispatch_answer_pauses).remove(playback_id);
        let settle = locked(&self.dispatch_settle_waits).remove(playback_id);
        let playback_id = playback_id.to_owned();
        Box::pin(async move {
            if let Some(pause) = pause {
                pause.hold().await;
            }
            let Some(candidate_pending) = settle else {
                return;
            };
            // Bounded by wall-clock time, as an `AsyncPause` is: a candidate
            // that never finishes lets the exchange go, and the test's own
            // assertion about the pending map then fails.
            let deadline = std::time::Instant::now() + ASYNC_PAUSE_BOUND;
            while candidate_pending(&playback_id) {
                if std::time::Instant::now() >= deadline {
                    eprintln!(
                        "the dispatch answer stopped waiting for {playback_id}'s candidate after {:?}",
                        ASYNC_PAUSE_BOUND
                    );
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
    }

    fn before_preparation_settlement(&self, incarnation_id: &str) -> HookFuture<'_> {
        let delay = delayed(locked(&self.preparation_settlement_delays).remove(incarnation_id));
        let pause = held(locked(&self.preparation_settlement_pauses).remove(incarnation_id));
        Box::pin(async move {
            delay.await;
            pause.await;
        })
    }

    fn preparation_settlement_budget(
        &self,
        incarnation_id: &str,
        production: Duration,
    ) -> Duration {
        if locked(&self.preparation_settlement_pauses).contains_key(incarnation_id) {
            production + PREPARATION_SETTLEMENT_PAUSE_BOUND
        } else {
            production
        }
    }

    fn preparation_settlement_fault(&self, incarnation_id: &str) -> bool {
        let mut faults = locked(&self.preparation_settlement_faults);
        let Some(remaining) = faults.get_mut(incarnation_id) else {
            return false;
        };
        if *remaining == 0 {
            faults.remove(incarnation_id);
            return false;
        }
        *remaining -= 1;
        true
    }

    fn preparation_candidate_finished(&self, incarnation_id: &str) {
        locked(&self.completed_preparation_candidates).insert(incarnation_id.to_owned());
    }

    fn before_preparation_planning(&self, playback_id: &str) -> HookFuture<'_> {
        let fault = locked(&self.preparation_planning_faults).remove(playback_id);
        if let Some((_, true)) = fault {
            locked(&self.preparation_planning_refusals).insert(playback_id.to_owned());
        }
        delayed(fault.map(|(delay, _)| delay))
    }

    fn refuses_preparation_planning(&self, playback_id: &str) -> bool {
        locked(&self.preparation_planning_refusals).remove(playback_id)
    }

    fn primes_prepared_successor(&self) -> bool {
        self.primes_prepared_successors
            .load(std::sync::atomic::Ordering::Acquire)
    }

    fn before_preparation_registered(&self, playback_id: &str) -> HookFuture<'_> {
        let delay = delayed(locked(&self.preparation_registration_delays).remove(playback_id));
        let pause = held(locked(&self.preparation_registration_pauses).remove(playback_id));
        Box::pin(async move {
            delay.await;
            pause.await;
        })
    }

    fn after_release_fence_closed(&self, session: &str) -> HookFuture<'_> {
        held(locked(&self.release_fence_pauses).remove(session))
    }

    fn after_release_tombstoned(&self, session: &str) -> HookFuture<'_> {
        held(locked(&self.release_tombstone_pauses).remove(session))
    }

    fn release_commit_unknown(&self, session: &str) -> bool {
        locked(&self.release_errors).remove(session)
    }

    fn status_local_lookup(&self, session: &str) {
        if let Some(observer) = locked(&self.status_lookup_observers).get(session) {
            observer.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn after_link_source_validated(&self) -> HookFuture<'_> {
        self.link_source_validated.hold()
    }

    fn after_staged_link_route_read(&self) -> HookFuture<'_> {
        self.staged_link_route_read.hold()
    }
}

/// The route test hooks for this slot, installed on first use.
///
/// Installing them changes no path by itself: they start out answering
/// [`HlsRouteHooks::primes_prepared_successor`] as the hooks they replace
/// did, so arming any point on a production-built state keeps its admitted
/// candidates priming.
#[cfg(any(test, feature = "test-support"))]
fn hls_route_test_hooks(slot: &HlsRouteHookSlot) -> &HlsRouteTestHooks {
    let primes = slot.get().primes_prepared_successor();
    let hooks: &dyn std::any::Any = slot.get_or_install(|| {
        Box::new(HlsRouteTestHooks {
            primes_prepared_successors: std::sync::atomic::AtomicBool::new(primes),
            ..HlsRouteTestHooks::default()
        })
    });
    hooks
        .downcast_ref()
        .expect("the state's HLS route hook slot holds HlsRouteTestHooks")
}

/// Hold the next create after it records the viewer's ask and
/// before its activation runs.
///
/// The property it exists to prove cannot be observed any other way. `create`
/// carries the revision it *recorded* into the activation rather than one read
/// at activation time, and those two values are identical except in the window
/// between them — so a test that cannot stop inside that window cannot tell the
/// correct implementation from the broken one. Modelled on the replicated
/// store's `ACTIVATION_POINTER_READ_PAUSE`, which exists for the same reason.
/// One create at a time takes the armed pause.
#[cfg(any(test, feature = "test-support"))]
pub fn pause_create_after_ask_recorded(slot: &HlsRouteHookSlot) -> Arc<AsyncPause> {
    hls_route_test_hooks(slot)
        .create_ask_recorded
        .arm("create after the ask is recorded")
}

/// Whether the admitted preparation candidates stage and prime their
/// successor (`true`, as production always does) or stage the durable row
/// only, on this node, as a selection change (`false`, as the daemon's
/// hooked test constructor sets up).
#[cfg(any(test, feature = "test-support"))]
pub fn prime_prepared_successors(slot: &HlsRouteHookSlot, primes: bool) {
    hls_route_test_hooks(slot)
        .primes_prepared_successors
        .store(primes, std::sync::atomic::Ordering::Release);
}

#[cfg(any(test, feature = "test-support"))]
pub fn fail_next_staged_read(slot: &HlsRouteHookSlot, incarnation_id: &str) {
    locked(&hls_route_test_hooks(slot).staged_read_faults).insert(incarnation_id.to_owned());
}

/// Make the next control exchange for `playback_id` wait, before it answers,
/// until the candidate it dispatched has finished and dropped its marker.
///
/// The first `staging` clause covers a race the emit rule has with the task
/// it just spawned: the candidate can finish, and its guard drop, before the
/// emit rule reads the pending map. In production that window is a few
/// instructions wide and cannot be widened from outside. Arming this makes
/// the exchange wait for exactly that to have happened, which is the only way
/// the clause is under test rather than merely present.
#[cfg(any(test, feature = "test-support"))]
pub fn wait_for_the_dispatched_candidate(
    slot: &HlsRouteHookSlot,
    playback_id: &str,
    candidate_pending: fn(&str) -> bool,
) {
    locked(&hls_route_test_hooks(slot).dispatch_settle_waits)
        .insert(playback_id.to_owned(), candidate_pending);
}

/// Hold the next control exchange for `playback_id` just before it reads
/// the pending map to compose its `preparation` answer.
#[cfg(any(test, feature = "test-support"))]
pub fn pause_before_dispatch_answer(slot: &HlsRouteHookSlot, playback_id: &str) -> Arc<AsyncPause> {
    let pause = AsyncPause::new("exchange before its preparation answer");
    locked(&hls_route_test_hooks(slot).dispatch_answer_pauses)
        .insert(playback_id.to_owned(), Arc::clone(&pause));
    pause
}

#[cfg(any(test, feature = "test-support"))]
pub fn delay_next_preparation_settlement(
    slot: &HlsRouteHookSlot,
    incarnation_id: &str,
    delay: Duration,
) {
    locked(&hls_route_test_hooks(slot).preparation_settlement_delays)
        .insert(incarnation_id.to_owned(), delay);
}

/// How long a test may hold a settlement. A hang guard: the settlement's own
/// retry budget is extended by as much, so the hold never spends it.
#[cfg(any(test, feature = "test-support"))]
const PREPARATION_SETTLEMENT_PAUSE_BOUND: Duration = Duration::from_secs(60);

/// Hold the next settlement for `incarnation_id` after it is admitted and
/// before it takes the staged preparation or writes anything.
#[cfg(any(test, feature = "test-support"))]
pub fn pause_next_preparation_settlement(
    slot: &HlsRouteHookSlot,
    incarnation_id: &str,
) -> Arc<AsyncPause> {
    let pause = AsyncPause::with_bound(
        "preparation settlement before its durable write",
        PREPARATION_SETTLEMENT_PAUSE_BOUND,
    );
    locked(&hls_route_test_hooks(slot).preparation_settlement_pauses)
        .insert(incarnation_id.to_owned(), Arc::clone(&pause));
    pause
}

#[cfg(any(test, feature = "test-support"))]
pub fn fail_next_preparation_settlements(
    slot: &HlsRouteHookSlot,
    incarnation_id: &str,
    count: usize,
) {
    locked(&hls_route_test_hooks(slot).preparation_settlement_faults)
        .insert(incarnation_id.to_owned(), count);
}

/// How many of the transient settlement failures armed for
/// `incarnation_id` have not yet been taken by a settlement attempt.
#[cfg(any(test, feature = "test-support"))]
pub fn untaken_preparation_settlement_faults(
    slot: &HlsRouteHookSlot,
    incarnation_id: &str,
) -> usize {
    locked(&hls_route_test_hooks(slot).preparation_settlement_faults)
        .get(incarnation_id)
        .copied()
        .unwrap_or(0)
}

#[cfg(any(test, feature = "test-support"))]
pub fn take_preparation_candidate_completion(
    slot: &HlsRouteHookSlot,
    incarnation_id: &str,
) -> bool {
    locked(&hls_route_test_hooks(slot).completed_preparation_candidates).remove(incarnation_id)
}

/// Delay the next candidate for `playback_id` at its planning step, and
/// refuse it there if `refuse`.
///
/// Planning is the last thing a candidate does before it can reach either
/// the ledger or the registry, so the window in which a client's exchange
/// finds neither is the one this widens far enough to drive real exchanges
/// through. The refusal half stands in for a candidate that turns out to be
/// unplannable, without needing a source row contrived to make the planner
/// fail for some unrelated reason.
#[cfg(any(test, feature = "test-support"))]
pub fn fault_preparation_planning(
    slot: &HlsRouteHookSlot,
    playback_id: &str,
    delay: Duration,
    refuse: bool,
) {
    locked(&hls_route_test_hooks(slot).preparation_planning_faults)
        .insert(playback_id.to_owned(), (delay, refuse));
}

/// Delay the next priming successor for `playback_id` just before it
/// registers for cancellation.
///
/// Production has no suspension point between a staging task's last await
/// and that registration, which is exactly why the supersession flag is read
/// once more *after* it. A test cannot land a supersession inside a window
/// that does not exist, so this makes one: the task parks here, the ordinary
/// `cancel_preparations_for_superseded_predecessor` runs, and the read after
/// registration is then the only thing in the process that can still see it.
#[cfg(any(test, feature = "test-support"))]
pub fn delay_preparation_registration(slot: &HlsRouteHookSlot, playback_id: &str, delay: Duration) {
    locked(&hls_route_test_hooks(slot).preparation_registration_delays)
        .insert(playback_id.to_owned(), delay);
}

/// Hold the next priming successor for `playback_id` just before it
/// registers for cancellation. Only the priming path reaches this point, so
/// reaching it is how a test tells that an admitted candidate primed.
#[cfg(any(test, feature = "test-support"))]
pub fn pause_before_preparation_registered(
    slot: &HlsRouteHookSlot,
    playback_id: &str,
) -> Arc<AsyncPause> {
    let pause = AsyncPause::new("priming successor before its registration");
    locked(&hls_route_test_hooks(slot).preparation_registration_pauses)
        .insert(playback_id.to_owned(), Arc::clone(&pause));
    pause
}

/// Hold the next release of `session` after it closes its publication fence.
#[cfg(any(test, feature = "test-support"))]
pub fn pause_release_after_fence(slot: &HlsRouteHookSlot, session: &str) -> Arc<AsyncPause> {
    let pause = AsyncPause::new("release after its publication fence");
    locked(&hls_route_test_hooks(slot).release_fence_pauses)
        .insert(session.to_owned(), Arc::clone(&pause));
    pause
}

/// Hold the next release of `session` after its durable tombstone.
#[cfg(any(test, feature = "test-support"))]
pub fn pause_release_after_tombstone(slot: &HlsRouteHookSlot, session: &str) -> Arc<AsyncPause> {
    let pause = AsyncPause::new("release after its durable tombstone");
    locked(&hls_route_test_hooks(slot).release_tombstone_pauses)
        .insert(session.to_owned(), Arc::clone(&pause));
    pause
}

#[cfg(any(test, feature = "test-support"))]
pub fn inject_release_error(slot: &HlsRouteHookSlot, session: &str) {
    locked(&hls_route_test_hooks(slot).release_errors).insert(session.to_owned());
}

/// Count the status lookups of `session` that reach its local actor.
#[cfg(any(test, feature = "test-support"))]
pub fn observe_status_lookups(
    slot: &HlsRouteHookSlot,
    session: &str,
) -> Arc<std::sync::atomic::AtomicUsize> {
    let lookups = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    locked(&hls_route_test_hooks(slot).status_lookup_observers)
        .insert(session.to_owned(), Arc::clone(&lookups));
    lookups
}

/// Hold the next link-evidence claim after it validates its
/// source, before it rechecks a staged observation and reads the final route.
#[cfg(any(test, feature = "test-support"))]
pub fn pause_link_claim_after_source_validation(slot: &HlsRouteHookSlot) -> Arc<AsyncPause> {
    hls_route_test_hooks(slot)
        .link_source_validated
        .arm("intake after source validation")
}

/// Hold the next staged link-evidence claim after it reads its
/// final route, before it judges it.
#[cfg(any(test, feature = "test-support"))]
pub fn pause_staged_link_route_result(slot: &HlsRouteHookSlot) -> Arc<AsyncPause> {
    hls_route_test_hooks(slot)
        .staged_link_route_read
        .arm("staged final route result")
}
