//! Shared pieces of the per-owner lifecycle hooks
//! (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8).
//!
//! An owner that a race test pauses holds one small hook trait object in every
//! build, so its layout and its await points are the same in the test and
//! release binaries. Production installs the owner's no-op hooks, whose
//! asynchronous points return [`HookReady`]; tests install a pausing
//! implementation. A paused hook's timing is still a test artefact: what this
//! makes identical is the struct and the set of await points, not scheduling.

/// The future a lifecycle hook returns. Boxed so each owner's hook set is one
/// trait object in every build.
pub type HookFuture<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>>;

/// A zero-sized, already-ready future, so boxing it allocates nothing and
/// awaiting it costs one poll. Every owner's no-op hooks return it.
pub struct HookReady;

impl std::future::Future for HookReady {
    type Output = ();

    fn poll(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<()> {
        std::task::Poll::Ready(())
    }
}

/// The hooks of an owner that tests arm after it is built, through the `Arc`
/// it shares with its tasks (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8, Decision
/// D-M8-I).
///
/// The slot is in the owner in every build. Production never fills it, so
/// every point reads the owner's no-op hooks; a test fills it once, with the
/// owner's test hooks, when it first arms a point. Reading it is one atomic
/// load. The owners that use it are built by production constructors that
/// tests call too, and are armed through the registry that holds them, so a
/// construction-time choice would have to be threaded through every caller.
pub struct HookSlot<T: ?Sized + 'static> {
    installed: std::sync::OnceLock<Box<T>>,
    noop: &'static T,
}

impl<T: ?Sized + 'static> HookSlot<T> {
    /// An empty slot that reads `noop` until a test fills it.
    pub const fn new(noop: &'static T) -> Self {
        Self {
            installed: std::sync::OnceLock::new(),
            noop,
        }
    }

    /// The installed hooks, or the no-op.
    pub fn get(&self) -> &T {
        self.installed.get().map_or(self.noop, |hooks| &**hooks)
    }

    /// The installed hooks, installing `hooks()` first if the slot is empty.
    #[cfg(any(test, feature = "test-support"))]
    pub fn get_or_install(&self, hooks: impl FnOnce() -> Box<T>) -> &T {
        self.installed.get_or_init(hooks)
    }
}

/// One armable pause point of a test hook set: [`PauseSlot::arm`] installs
/// an [`AsyncPause`], and the next owner to reach the point takes it and
/// holds there. Later arrivals pass until the point is armed again.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub struct PauseSlot(std::sync::Mutex<Option<std::sync::Arc<AsyncPause>>>);

#[cfg(any(test, feature = "test-support"))]
impl PauseSlot {
    /// Arm the point with a new pause named `point`, and return it.
    pub fn arm(&self, point: &'static str) -> std::sync::Arc<AsyncPause> {
        self.arm_for(point, ASYNC_PAUSE_BOUND)
    }

    /// [`PauseSlot::arm`] with an explicit bound, for a test that must hold
    /// an owner past the default one.
    pub fn arm_for(
        &self,
        point: &'static str,
        bound: std::time::Duration,
    ) -> std::sync::Arc<AsyncPause> {
        let pause = AsyncPause::with_bound(point, bound);
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(std::sync::Arc::clone(&pause));
        pause
    }

    /// The owner's side: hold at the armed pause, if any.
    pub fn hold(&self) -> HookFuture<'static> {
        let pause = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        Box::pin(async move {
            if let Some(pause) = pause {
                pause.hold().await;
            }
        })
    }
}

/// How long either side of an [`AsyncPause`] waits for the other before
/// giving up. Every race test meets its pause within milliseconds; the bound
/// only decides how long a broken one takes to report.
#[cfg(any(test, feature = "test-support"))]
pub const ASYNC_PAUSE_BOUND: std::time::Duration = std::time::Duration::from_secs(10);

/// A one-shot rendezvous between a race test and an owner held at one of its
/// asynchronous hook points.
///
/// It replaces the `tokio::sync::Barrier` pair each old seam waited on twice,
/// whose test side waited without bound: a test whose owner never reached the
/// point hung instead of failing, and a test that awaited its owner while
/// holding the barrier deadlocked. Both sides are bounded here by wall-clock
/// time, measured on a helper thread rather than by a Tokio timer, so the
/// bound holds under `tokio::time::pause()` too and does not move a paused
/// clock. The test side ([`AsyncPause::reached`]) panics naming the point when
/// the owner does not arrive within the bound, and returns an
/// [`AsyncPauseHeld`] guard whose release or drop, including while the test
/// unwinds, lets the owner go; the owner side ([`AsyncPause::hold`]) lets
/// itself go after the bound in case the test never arrives. Once released, a
/// pause passes every later arrival straight through, so releasing a pause
/// the owner never reached disarms it.
#[cfg(any(test, feature = "test-support"))]
pub struct AsyncPause {
    point: &'static str,
    held_since: std::sync::OnceLock<std::time::Instant>,
    bound: std::time::Duration,
    arrival: std::sync::Arc<tokio::sync::watch::Sender<Arrival>>,
    released: std::sync::Arc<tokio::sync::watch::Sender<bool>>,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arrival {
    Waiting,
    Reached,
    Overdue,
}

/// The test's hold on an owner that reached its [`AsyncPause`]. The owner
/// stays paused until this is released or dropped.
#[cfg(any(test, feature = "test-support"))]
#[must_use = "dropping the hold releases the owner at once"]
pub struct AsyncPauseHeld<'a>(&'a AsyncPause);

#[cfg(any(test, feature = "test-support"))]
impl AsyncPause {
    pub fn new(point: &'static str) -> std::sync::Arc<Self> {
        Self::with_bound(point, ASYNC_PAUSE_BOUND)
    }

    pub fn with_bound(point: &'static str, bound: std::time::Duration) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            point,
            bound,
            held_since: std::sync::OnceLock::new(),
            arrival: std::sync::Arc::new(tokio::sync::watch::Sender::new(Arrival::Waiting)),
            released: std::sync::Arc::new(tokio::sync::watch::Sender::new(false)),
        })
    }

    /// The owner's side: announce the point, then wait to be released. Returns
    /// whether the test released it, as opposed to the bound running out.
    pub async fn hold(&self) -> bool {
        self.held_since.get_or_init(std::time::Instant::now);
        self.arrival.send_replace(Arrival::Reached);
        let mut released = self.released.subscribe();
        if *released.borrow_and_update() {
            return true;
        }
        let expired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let released = std::sync::Arc::clone(&self.released);
            let expired = std::sync::Arc::clone(&expired);
            let (point, bound) = (self.point, self.bound);
            std::thread::spawn(move || {
                std::thread::sleep(bound);
                released.send_if_modified(|released| {
                    if *released {
                        return false;
                    }
                    expired.store(true, std::sync::atomic::Ordering::Release);
                    eprintln!(
                        "owner left the {point} pause after {bound:?}: the test never released it"
                    );
                    *released = true;
                    true
                });
            });
        }
        let _ = released.wait_for(|released| *released).await;
        !expired.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Whether the owner has reached the point.
    pub fn was_reached(&self) -> bool {
        *self.arrival.borrow() == Arrival::Reached
    }

    /// Let the owner go, or, if it has not arrived, let it pass when it does.
    pub fn release(&self) {
        self.released.send_replace(true);
    }

    /// The test's side: wait until the owner holds this pause, and hold it
    /// there until the returned guard is released or dropped. Panics, so the
    /// test fails with the point's name, when the owner does not arrive
    /// within the bound.
    pub async fn reached(&self) -> AsyncPauseHeld<'_> {
        let mut arrival = self.arrival.subscribe();
        if *arrival.borrow_and_update() != Arrival::Reached {
            let timer = std::sync::Arc::clone(&self.arrival);
            let bound = self.bound;
            std::thread::spawn(move || {
                std::thread::sleep(bound);
                timer.send_if_modified(|arrival| {
                    if *arrival != Arrival::Waiting {
                        return false;
                    }
                    *arrival = Arrival::Overdue;
                    true
                });
            });
            let _ = arrival
                .wait_for(|arrival| *arrival != Arrival::Waiting)
                .await;
        }
        if *self.arrival.borrow() != Arrival::Reached {
            self.release();
            panic!(
                "the owner never reached the {} pause within {:?}",
                self.point, self.bound
            );
        }
        AsyncPauseHeld(self)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl AsyncPauseHeld<'_> {
    /// Observe the existing hold without releasing it. Expiry fails closed
    /// even if its auto-release helper thread has not run yet.
    pub fn is_held(&self) -> bool {
        self.0.was_reached()
            && !*self.0.released.borrow()
            && self
                .0
                .held_since
                .get()
                .is_some_and(|since| since.elapsed() < self.0.bound)
    }
    /// Let the owner go now.
    pub fn release(self) {}
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for AsyncPauseHeld<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn async_pause_holds_the_owner_until_the_test_releases_it() {
        let pause = AsyncPause::new("fixture");
        let owner = tokio::spawn({
            let pause = std::sync::Arc::clone(&pause);
            async move { pause.hold().await }
        });
        let held = pause.reached().await;
        assert!(pause.was_reached());
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(!owner.is_finished(), "a held owner must stay at its point");
        held.release();
        assert!(
            tokio::time::timeout(Duration::from_secs(1), owner)
                .await
                .expect("a released owner continues")
                .expect("owner task"),
            "the test released the owner, not the bound"
        );
    }

    #[tokio::test]
    async fn async_pause_releases_its_owner_when_the_test_unwinds() {
        let pause = AsyncPause::new("fixture");
        let owner = tokio::spawn({
            let pause = std::sync::Arc::clone(&pause);
            async move { pause.hold().await }
        });
        let unwound = {
            let pause = std::sync::Arc::clone(&pause);
            tokio::spawn(async move {
                let _held = pause.reached().await;
                panic!("an assertion fails while the owner is held");
            })
        }
        .await;
        assert!(unwound.is_err_and(|error| error.is_panic()));
        tokio::time::timeout(Duration::from_secs(1), owner)
            .await
            .expect("the unwinding test released its owner promptly")
            .expect("owner task");
    }

    #[tokio::test]
    async fn async_pause_names_a_point_the_owner_never_reaches() {
        let pause = AsyncPause::with_bound("fixture point", Duration::from_millis(50));
        let waited = tokio::spawn({
            let pause = std::sync::Arc::clone(&pause);
            async move {
                let _held = pause.reached().await;
            }
        })
        .await
        .expect_err("a point nobody reaches fails the test");
        let message = waited.into_panic();
        let message = message
            .downcast_ref::<String>()
            .map(String::as_str)
            .unwrap_or_default();
        assert!(message.contains("fixture point"), "{message}");
        assert!(
            tokio::time::timeout(Duration::from_secs(1), pause.hold())
                .await
                .expect("the failed test disarmed its pause"),
            "a pause the test released passes a late owner through"
        );
    }

    #[tokio::test]
    async fn async_pause_lets_the_owner_go_when_the_test_never_arrives() {
        let pause = AsyncPause::with_bound("fixture", Duration::from_millis(50));
        let released_by_test = tokio::time::timeout(Duration::from_secs(5), pause.hold())
            .await
            .expect("the owner lets itself go after the bound");
        assert!(!released_by_test);
    }

    #[tokio::test(start_paused = true)]
    async fn async_pause_bound_is_wall_clock_under_a_paused_runtime() {
        let pause = AsyncPause::new("fixture");
        let owner = tokio::spawn({
            let pause = std::sync::Arc::clone(&pause);
            async move { pause.hold().await }
        });
        let held = pause.reached().await;
        // Idle virtual time far beyond the bound: a Tokio-timer bound would
        // have let the owner go here.
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(!owner.is_finished(), "virtual time does not end a hold");
        held.release();
        assert!(owner.await.expect("owner task"));
    }
}
