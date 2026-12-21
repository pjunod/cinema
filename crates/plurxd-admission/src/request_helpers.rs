//! Admission for the small FFmpeg helpers a request runs while somebody
//! waits for its answer.
//!
//! Two classes, after RESOURCE-PLAN.md's accounting table:
//!
//! - **Foreground helpers** (a subtitle track somebody asked for): one CPU
//!   thread at [`Priority::Live`], waited for up to a deadline. The wait is
//!   registered as viewer pressure, so bounded background work sees it and
//!   yields its CPU.
//! - **Companion helpers** (a chapter thumbnail for a page being browsed):
//!   one CPU thread at [`Priority::Companion`]. They run beside work that
//!   fits, count in the background totals, never register viewer demand,
//!   and are refused while a viewer waits or background work is paused.
//!
//! Either permit is held until the helper's child is reaped; the caller
//! owns that, by running the helper in a task that keeps the permit alive
//! past a cancelled request and stops its child cooperatively (kill, then
//! wait) rather than by dropping it.
use crate::admission::{Admissions, Priority, TranscodePermit, TranscodeResourceEstimate};
use plurx_core::process::bounded::{OriginalWorkKeeper, OriginalWorkUncertainty};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// Foreground-helper threads a node may run over a live-full software
/// budget at once. One: the core the budget leaves for the daemon and OS.
pub const HELPER_HEADROOM_CAP: usize = 1;

/// How often a waiting admission retries.
pub const ADMISSION_POLL: Duration = Duration::from_millis(250);

/// One CPU thread, no hardware session.
const ONE_THREAD: TranscodeResourceEstimate = TranscodeResourceEstimate {
    hardware_slot: false,
    cpu_threads: 1,
    decoder_threads: None,
};

/// Admit a one-thread helper that a person is waiting on, by `deadline`.
///
/// Foreground pressure stays registered across the wait, so background
/// workers observe it and cooperatively release their CPU permits.
pub async fn admit_foreground_helper(
    admissions: &Admissions,
    budget: usize,
    deadline: Instant,
) -> Option<TranscodePermit> {
    let mut waiting = admissions
        .software_pool()
        .queue_for_capacity(crate::admission::demand_purpose::SUBTITLE);
    loop {
        if Instant::now() >= deadline {
            return None;
        }
        if let Some(permit) = admissions.try_admit_bundle(0, budget, &ONE_THREAD, Priority::Live) {
            return Some(permit);
        }
        // Viewers already fill the budget, so waiting would outlast the
        // presentation the helper serves: take recorded headroom instead.
        if let Some(permit) = admissions.try_admit_helper_headroom(budget, HELPER_HEADROOM_CAP) {
            return Some(permit);
        }
        waiting.mark_capacity_blocked();
        #[cfg(target_os = "linux")]
        let _ = waiting.request_disposable_background_yield();
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        tokio::time::sleep(ADMISSION_POLL.min(deadline - now)).await;
    }
}

/// Admit a one-thread companion helper by `deadline`, without registering
/// any demand: a refusal leaves every other admission exactly as it was.
pub async fn admit_companion_helper(
    admissions: &Admissions,
    budget: usize,
    deadline: Instant,
) -> Option<TranscodePermit> {
    admit_escalating_helper(admissions, budget, deadline, || false).await
}

/// Admit a one-thread helper whose class can rise while it waits.
///
/// It waits as a companion — no demand registered, refused while a viewer
/// waits — until `foreground` first answers true. From then on it waits as
/// [`admit_foreground_helper`] does until the same `deadline`. A shared piece
/// of work that a background caller started and a viewer later joined uses
/// this, so the viewer's wait is not parked behind the starter's class.
pub async fn admit_escalating_helper(
    admissions: &Admissions,
    budget: usize,
    deadline: Instant,
    foreground: impl Fn() -> bool,
) -> Option<TranscodePermit> {
    loop {
        if foreground() {
            return admit_foreground_helper(admissions, budget, deadline).await;
        }
        if let Some(permit) =
            admissions.try_admit_bundle(0, budget, &ONE_THREAD, Priority::Companion)
        {
            return Some(permit);
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        tokio::time::sleep(ADMISSION_POLL.min(deadline - now)).await;
    }
}

/// The original-work keeper for an admitted permit (or a bundle of them,
/// such as a heavy-lane permit with its transcode permit). Children owned
/// through `plurx_core::process::bounded` while it is the task's keeper
/// (`with_original_work_keeper`) report cleanup they could not prove; the
/// permit is then kept charged for the life of the process rather than
/// handed back while a child may still run. Children of
/// `plurx_core::process::spawn_job_reaped` (and so `output_job_owned` and
/// `status_job_owned`) also carry it to their reap; other spawn paths do not
/// consult it and must reap before dropping the permit themselves. A retained
/// Live or headroom permit also keeps `live_active()` and the headroom count up
/// until restart: rare (a failed reap or source close) and fail-closed.
pub struct PermitKeeper<T: Send + Sync + 'static> {
    permit: Arc<T>,
    cleanup_unknown: AtomicBool,
    /// Whether `bounded` children under this keeper must prove their whole
    /// process group quiescent (Linux). Only a helper permit asks for it.
    /// Only the Linux `requires_group_quiescence` reads it.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    group_quiescence: bool,
}

/// A helper's one-thread permit, kept as [`PermitKeeper`] keeps any permit.
pub type HelperPermitKeeper = PermitKeeper<TranscodePermit>;

impl<T: Send + Sync + 'static> PermitKeeper<T> {
    /// A keeper whose `bounded` children must also prove their process
    /// group quiescent on Linux, as a helper's do.
    pub fn new(permit: T) -> Arc<Self> {
        Self::with_group_quiescence(permit, true)
    }

    fn with_group_quiescence(permit: T, group_quiescence: bool) -> Arc<Self> {
        Arc::new(Self {
            permit: Arc::new(permit),
            cleanup_unknown: AtomicBool::new(false),
            group_quiescence,
        })
    }

    /// Run `work` with `permit` as the task's original-work keeper: the
    /// permit is released once `work` is done (or dropped) and every child it
    /// spawned through a keeper-aware path has been reaped.
    ///
    /// This keeper does not ask for group quiescence, so it never moves a
    /// child onto the `bounded` primitive. A `bounded` child that is dropped
    /// while scoped here reports `CollectorDropped`, and the permit is then
    /// kept charged until the daemon restarts: scope only work that cancels
    /// its bounded children cooperatively, or has none.
    pub fn scope<F: std::future::Future>(
        permit: T,
        work: F,
    ) -> tokio::task::futures::TaskLocalFuture<Arc<dyn OriginalWorkKeeper>, F> {
        let keeper: Arc<dyn OriginalWorkKeeper> = Self::with_group_quiescence(permit, false);
        plurx_core::process::bounded::with_original_work_keeper(keeper, work)
    }
}

impl<T: Send + Sync + 'static> OriginalWorkKeeper for PermitKeeper<T> {
    fn retain_uncertainty(&self, reason: OriginalWorkUncertainty) {
        if !self.cleanup_unknown.swap(true, Ordering::AcqRel) {
            tracing::error!(
                ?reason,
                permit = std::any::type_name::<T>(),
                "a child may outlive its admission; keeping the permit charged until restart"
            );
            std::mem::forget(Arc::clone(&self.permit));
        }
    }

    #[cfg(target_os = "linux")]
    fn requires_group_quiescence(&self) -> bool {
        self.group_quiescence
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scoped bundle must never divert a child onto the bounded primitive:
    /// a dropped bounded child would make it forget the whole bundle.
    #[tokio::test]
    async fn a_scoped_permit_keeps_children_off_the_bounded_primitive() {
        PermitKeeper::scope((), async {
            let keeper = plurx_core::process::bounded::original_keeper().expect("scoped keeper");
            #[cfg(target_os = "linux")]
            assert!(!keeper.requires_group_quiescence());
            let _ = keeper;
        })
        .await;
        #[cfg(target_os = "linux")]
        assert!(
            PermitKeeper::new(()).requires_group_quiescence(),
            "a helper's keeper still asks for group quiescence"
        );
    }

    #[tokio::test]
    async fn companion_helper_takes_one_thread_beside_fitting_work_and_releases_it() {
        let admissions = Admissions::new();
        let live = admissions
            .try_admit_software(4, 3, Priority::Live)
            .expect("viewer");
        let helper = admit_companion_helper(&admissions, 4, Instant::now())
            .await
            .expect("one thread fits beside the viewer");
        assert_eq!(admissions.software_in_use(), 4);
        assert!(
            admit_companion_helper(&admissions, 4, Instant::now())
                .await
                .is_none(),
            "a second helper would exceed the budget"
        );
        drop(helper);
        assert_eq!(admissions.software_in_use(), 3);
        drop(live);
    }

    #[tokio::test]
    async fn companion_helper_yields_to_a_waiting_viewer_and_registers_no_demand() {
        let admissions = Admissions::new();
        let waiting = admissions.wait_for_slot();
        assert!(
            admit_companion_helper(&admissions, 4, Instant::now())
                .await
                .is_none(),
            "a waiting viewer comes first"
        );
        drop(waiting);
        assert!(
            !admissions.live_is_waiting(),
            "a refused helper leaves no demand behind"
        );
        assert!(admit_companion_helper(&admissions, 4, Instant::now())
            .await
            .is_some());
    }

    #[tokio::test]
    async fn companion_helper_is_refused_while_maintenance_holds_the_whole_budget() {
        let admissions = Admissions::new();
        let maintenance = admissions
            .try_admit_software(4, 4, Priority::Background)
            .expect("maintenance");
        assert!(admit_companion_helper(&admissions, 4, Instant::now())
            .await
            .is_none());
        drop(maintenance);
        assert!(admit_companion_helper(&admissions, 4, Instant::now())
            .await
            .is_some());
    }

    #[tokio::test]
    async fn a_running_companion_helper_does_not_count_as_background_a_start_must_wait_out() {
        let admissions = Admissions::new();
        let helper = admit_companion_helper(&admissions, 4, Instant::now())
            .await
            .expect("helper");
        assert!(admissions.background_is_active());
        assert!(
            !admissions.preempting_background_is_active(),
            "placement must still rank this node as able to start now"
        );
        assert!(
            admissions
                .try_admit_software(4, 2, Priority::Live)
                .is_some(),
            "and a live start that fits does start"
        );
        drop(helper);
        let maintenance = admissions
            .try_admit_software(4, 1, Priority::Background)
            .expect("maintenance");
        assert!(admissions.preempting_background_is_active());
        drop(maintenance);
    }

    #[tokio::test(start_paused = true)]
    async fn foreground_helper_waits_for_capacity_until_its_deadline() {
        let admissions = Admissions::new();
        // Background work fills it: headroom never overcommits past it.
        let full = admissions
            .try_admit_software(2, 2, Priority::Background)
            .expect("fill");
        let deadline = Instant::now() + Duration::from_millis(600);
        let shared = admissions.clone();
        let waiter =
            tokio::spawn(async move { admit_foreground_helper(&shared, 2, deadline).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(admissions.live_is_waiting(), "the wait is viewer pressure");
        drop(full);
        let permit = waiter.await.expect("task").expect("admitted once freed");
        assert_eq!(admissions.software_in_use(), 1);
        drop(permit);
        assert!(!admissions.live_is_waiting());
    }

    #[tokio::test(start_paused = true)]
    async fn an_escalating_helper_waits_as_a_companion_until_a_viewer_wants_it() {
        let admissions = Admissions::new();
        let maintenance = admissions
            .try_admit_software(1, 1, Priority::Background)
            .expect("maintenance");
        let wanted = Arc::new(AtomicBool::new(false));
        let deadline = Instant::now() + Duration::from_secs(30);
        let (shared, flag) = (admissions.clone(), Arc::clone(&wanted));
        let helper = tokio::spawn(async move {
            admit_escalating_helper(&shared, 1, deadline, || flag.load(Ordering::Acquire)).await
        });
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(
            !admissions.live_is_waiting(),
            "a companion registers no demand"
        );
        wanted.store(true, Ordering::Release);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(
            admissions.live_is_waiting(),
            "a wanted helper waits as a viewer"
        );
        drop(maintenance);
        let permit = helper.await.expect("task").expect("admitted once freed");
        assert_eq!(admissions.software_in_use(), 1);
        drop(permit);
    }

    #[tokio::test]
    async fn a_foreground_helper_takes_one_recorded_thread_over_a_viewer_full_budget() {
        let admissions = Admissions::new();
        let playing = admissions
            .try_admit_software(2, 2, Priority::Live)
            .expect("the viewer's own transcode fills the budget");
        let soon = || Instant::now() + Duration::from_millis(50);
        let helper = admit_foreground_helper(&admissions, 2, soon())
            .await
            .expect("the subtitle helper is not held hostage to its own viewer");
        assert_eq!(
            admissions.software_in_use(),
            3,
            "the overcommit is on the books"
        );
        assert_eq!(admissions.snapshot().helper_headroom, 1);
        assert!(
            admit_foreground_helper(&admissions, 2, soon())
                .await
                .is_none(),
            "headroom is capped node-wide"
        );
        assert!(
            admit_companion_helper(&admissions, 2, Instant::now())
                .await
                .is_none(),
            "companions never take headroom"
        );
        drop(helper);
        assert_eq!(admissions.snapshot().helper_headroom, 0);
        assert_eq!(admissions.software_in_use(), 2);
        drop(playing);
    }

    #[tokio::test]
    async fn helper_headroom_is_only_for_a_budget_viewers_fill() {
        let admissions = Admissions::new();
        assert!(
            admissions.try_admit_helper_headroom(2, 1).is_none(),
            "with room the ordinary admission decides"
        );
        let maintenance = admissions
            .try_admit_software(2, 2, Priority::Background)
            .expect("maintenance");
        assert!(
            admissions.try_admit_helper_headroom(2, 1).is_none(),
            "background ownership yields through the queue, never overcommitted past"
        );
        drop(maintenance);
        let playing = admissions
            .try_admit_software(2, 2, Priority::Live)
            .expect("viewer");
        assert!(
            admissions.try_admit_helper_headroom(2, 0).is_none(),
            "a zero cap"
        );
        assert!(admissions.try_admit_helper_headroom(2, 1).is_some());
        drop(playing);
    }

    #[tokio::test]
    async fn helper_headroom_counts_companion_work_that_never_yields() {
        // A viewer's transcode and their own track's whole-track warm-up (a
        // companion) fill the budget: a window for the playhead must not
        // starve behind the warm-up it exists to cover.
        let admissions = Admissions::new();
        let playing = admissions
            .try_admit_software(2, 1, Priority::Live)
            .expect("viewer");
        let warm_up = admissions
            .try_admit_software(2, 1, Priority::Companion)
            .expect("warm-up");
        let headroom = admissions
            .try_admit_helper_headroom(2, 1)
            .expect("live and companion work fill the budget");
        assert_eq!(admissions.snapshot().helper_headroom, 1);
        drop((headroom, warm_up, playing));
        assert_eq!(admissions.software_in_use(), 0);
    }

    #[tokio::test]
    async fn helper_headroom_is_taken_past_prepared_successors_without_preempting_them() {
        // Accepted (plan section 6.3): one recorded thread costs less than
        // pre-empting a prepared successor, so the helper does not raise the
        // capacity pressure that would.
        let admissions = Admissions::new();
        let prepared = admissions
            .try_admit_software(1, 1, Priority::Speculative)
            .expect("prepared successor");
        let helper =
            admit_foreground_helper(&admissions, 1, Instant::now() + Duration::from_millis(50))
                .await
                .expect("one recorded thread");
        assert!(!admissions.live_is_waiting());
        assert_eq!(admissions.software_in_use(), 2);
        drop((helper, prepared));
    }
}
