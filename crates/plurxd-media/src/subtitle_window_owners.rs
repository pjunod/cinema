//! Ownership and settlement of playback subtitle window flights.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// What one playback owns while a subtitle window is being extracted for it.
///
/// The daemon cache registry deduplicates *work* by cache key; this registry bounds
/// *ownership* by playback. A seek storm produces a run of different anchors
/// for one session, and every one of them is a legitimate distinct key, so the
/// key-shaped registries cannot answer the question M7 actually asks: how many
/// ffmpeg children does one viewer have running at once? The answer has to be
/// one, and it has to be physical rather than hopeful — which is why this slot
/// carries a way to stop the real extraction and a way to wait for it to be
/// gone before a replacement starts.
struct SessionWindow {
    /// Distinguishes this flight from a successor claiming the same session, so
    /// a task that finishes after it was displaced cannot remove the slot that
    /// replaced it.
    id: u64,
    /// Full source stamp, subtitle ordinal, anchor and span. A different
    /// language at the same playhead must never join this extraction.
    cache_key: PathBuf,
    /// The control sequence that justified this flight. `None` is a first play:
    /// the client has not settled anywhere yet, so there is no ordering fact to
    /// compare a later request against.
    sequence: Option<u64>,
    anchor_seconds: i64,
    window_seconds: i64,
    /// Dropping or sending this aborts the flight before it publishes.
    cancel: Option<tokio::sync::oneshot::Sender<()>>,
    /// Closed once the flight has finished tearing down — the child is dead,
    /// the temp file is unlinked and the registries are clear. Waiting on it
    /// before spawning a successor is the whole difference between "one live
    /// producer" and "one producer we have stopped waiting for".
    settled: Arc<tokio::sync::Semaphore>,
}

/// Live window owners, and the sessions whose owner was just released.
#[derive(Default)]
struct WindowOwners {
    live: HashMap<String, SessionWindow>,
    /// When each recently released session stops being fenced.
    ///
    /// Releasing is an instant, but a segment request that read its authority
    /// just before teardown can still be on its way to claiming a slot. Without
    /// a fence that request installs an owner nothing will ever release: an
    /// ffmpeg with no viewer, and a slot that makes the next playback to reuse
    /// this durable id look superseded by an ordering fact from a session that
    /// no longer exists.
    released: HashMap<String, std::time::Instant>,
    /// Per session: window flights alive right now, and the most that were ever
    /// alive at once.
    ///
    /// A flight is alive from the moment its task starts to the moment its
    /// guard drops — which is *after* the child is dead, the temp file is gone
    /// and the registries are clear. That is the span the settlement wait
    /// exists to keep from overlapping, and it is wider than the span a
    /// producer-side counter can see, so this is where the "one live flight per
    /// playback" claim is observable at all. Test-only: the production path
    /// pays nothing for it.
    #[cfg(any(test, feature = "test-support"))]
    flights: HashMap<String, (usize, usize)>,
}

/// How long a released session refuses to start new window work.
///
/// Long enough to outlast a segment request that was already in flight when
/// teardown ran, short enough that a genuine resurrection of the same durable
/// id gets its bridge back within one viewer's patience.
const WINDOW_RELEASE_FENCE: Duration = Duration::from_secs(30);

/// Fenced sessions remembered at once. A fence is an id and a deadline, so the
/// cap is about refusing unbounded growth rather than saving bytes.
const MAX_FENCED_SESSIONS: usize = 256;

/// The owner registry is a *synchronous* mutex on purpose.
///
/// Every critical section here is a map lookup and a map write with no I/O in
/// it, and the one operation that must wait — settlement — deliberately waits
/// outside the lock. Making it synchronous also makes the destructor below
/// possible, and a `std::sync::MutexGuard` held across an `await` is a compile
/// error rather than a deadlock discovered in production.
type SessionWindows = std::sync::Mutex<WindowOwners>;

fn session_windows() -> &'static SessionWindows {
    static SESSION_WINDOWS: OnceLock<SessionWindows> = OnceLock::new();
    SESSION_WINDOWS.get_or_init(|| std::sync::Mutex::new(WindowOwners::default()))
}

fn window_owners() -> std::sync::MutexGuard<'static, WindowOwners> {
    session_windows()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn next_window_flight_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl WindowOwners {
    /// Whether this session is inside its post-release fence.
    fn fenced(&self, session: &str, now: std::time::Instant) -> bool {
        self.released
            .get(session)
            .is_some_and(|expires_at| *expires_at > now)
    }

    /// Fence a session, evicting expired entries first and then the fence
    /// closest to expiry — the one whose loss costs the least.
    fn fence(&mut self, session: &str, now: std::time::Instant) {
        self.released.retain(|_, expires_at| *expires_at > now);
        while self.released.len() >= MAX_FENCED_SESSIONS {
            let Some(soonest) = self
                .released
                .iter()
                .min_by_key(|(_, expires_at)| **expires_at)
                .map(|(session, _)| session.clone())
            else {
                break;
            };
            self.released.remove(&soonest);
        }
        self.released
            .insert(session.to_owned(), now + WINDOW_RELEASE_FENCE);
    }
}

/// Owns one flight's claim on a session slot for as long as that flight exists.
///
/// Every way out has to reach the same two facts: this session no longer holds
/// this flight, and whoever is waiting for it to settle is released. A tail
/// statement reaches them on the paths its author thought of; a destructor
/// reaches them when the task panics, when the runtime drops it at shutdown,
/// and when a cancelled request abandons a slot it had already claimed. The
/// cost of missing one of those is a `release_session_window` that waits
/// forever, holding a session's terminal cleanup behind it.
pub struct WindowFlightGuard {
    session: String,
    id: u64,
    settled: Arc<tokio::sync::Semaphore>,
}

#[cfg(any(test, feature = "test-support"))]
impl WindowFlightGuard {
    /// Record the worker task starting with this claim.
    pub fn mark_started(&self) {
        let mut owners = window_owners();
        let counts = owners.flights.entry(self.session.clone()).or_insert((0, 0));
        counts.0 += 1;
        counts.1 = counts.1.max(counts.0);
    }
}

impl Drop for WindowFlightGuard {
    fn drop(&mut self) {
        {
            let mut owners = window_owners();
            if owners
                .live
                .get(&self.session)
                .is_some_and(|live| live.id == self.id)
            {
                owners.live.remove(&self.session);
            }
            #[cfg(any(test, feature = "test-support"))]
            if let Some(counts) = owners.flights.get_mut(&self.session) {
                counts.0 = counts.0.saturating_sub(1);
            }
        }
        // Last, so anything woken by it finds the registry already clear.
        self.settled.close();
    }
}

/// Whether a window request carries a newer ordering fact than the flight a
/// playback already owns.
///
/// A request with an authority outranks one started without any, because a
/// settled destination is a fact and a first play is the absence of one. Equal
/// sequences never displace: the client has not moved, so two anchors under one
/// sequence are two views of the same destination and the flight already
/// running is as good as its replacement.
fn later_window_authority(requested: Option<u64>, live: Option<u64>) -> bool {
    match (requested, live) {
        (Some(requested), Some(live)) => requested > live,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// Wait for a displaced flight to finish tearing down.
async fn await_window_settlement(settled: &tokio::sync::Semaphore) {
    // `close()` is the completion signal, so the acquire failing is the case
    // this function exists to observe.
    let _ = settled.acquire().await;
}

/// Release the window owner a playback holds, and fence the session against
/// acquiring another.
///
/// Cancellation-safe in the sense session teardown needs: the fence is set, the
/// slot removed and the cancel signalled before the first await, so a caller
/// that is itself dropped mid-release still leaves the flight stopping rather
/// than orphaned and still owning a session id a later playback may reuse.
///
/// The fence is why this is not merely a sweep. A segment request that read its
/// authority a moment before teardown is still entitled to claim a slot, and
/// without the fence it would claim one after the only thing that would ever
/// release it had already run.
pub async fn release_session_window(session: &str) {
    let live = {
        let mut owners = window_owners();
        owners.fence(session, std::time::Instant::now());
        owners.live.remove(session)
    };
    stop_window_flight(live).await;
}

/// Which flight this session holds right now, if any.
///
/// The caller that wants to stop a *particular* flight has to name it, because
/// between reading and stopping it the session may legitimately have started
/// another. Synchronous on purpose: it is meant to be read inside the same
/// guard that decides the flight is obsolete.
pub fn session_window_flight(session: &str) -> Option<u64> {
    window_owners().live.get(session).map(|live| live.id)
}

/// Stop one named flight without ending the session that owns it.
///
/// Reattachment moves a viewer to a different rendition under the same session
/// id. The flight they leave behind is a real ffmpeg extracting a span for the
/// recipe they just left, so it is worth stopping — but
/// [`release_session_window`] is the wrong instrument. Releasing also fences
/// the id for [`WINDOW_RELEASE_FENCE`], and this id belongs to a viewer who is
/// still watching: the fence would refuse the first window of the attachment
/// that replaced it, turning a recipe change into half a minute without
/// subtitles.
///
/// `flight` is the identity read when the flight was judged obsolete. A
/// successor claiming the same session between that read and this call carries
/// a different id and is left alone, which is the same guarantee
/// [`WindowFlightGuard`] relies on for its own removal.
pub async fn abandon_session_window(session: &str, flight: u64) {
    let live = {
        let mut owners = window_owners();
        match owners.live.get(session) {
            Some(live) if live.id == flight => owners.live.remove(session),
            _ => None,
        }
    };
    stop_window_flight(live).await;
}

/// Cancel and wait out a flight taken out of the registry.
///
/// Cancellation-safe in the sense session teardown needs: the slot is already
/// gone and the cancel is signalled before the first await, so a caller that is
/// itself dropped mid-stop still leaves the flight stopping rather than
/// orphaned and still owning a session id a later playback may reuse.
async fn stop_window_flight(live: Option<SessionWindow>) {
    let Some(mut live) = live else {
        return;
    };
    drop(live.cancel.take());
    await_window_settlement(&live.settled).await;
}

/// The ownership decision, made before cache-key deduplication.
pub enum WindowClaim {
    Declined,
    Joined,
    Started {
        cancel: tokio::sync::oneshot::Receiver<()>,
        guard: WindowFlightGuard,
    },
}

/// Claim the per-session slot, waiting for a displaced flight to settle.
pub async fn claim_window(
    session: &str,
    sequence: Option<u64>,
    cached: &Path,
    anchor_seconds: i64,
    window_seconds: i64,
) -> WindowClaim {
    // Ownership is decided before work is deduplicated. "May this playback
    // start anything" is a question about ordering; "has somebody already
    // started this exact span" is a question about waste. Answering them in
    // this order is what stops a storm from leaving a trail of live children.
    let mut displaced: Option<SessionWindow> = None;
    loop {
        if let Some(mut live) = displaced.take() {
            drop(live.cancel.take());
            await_window_settlement(&live.settled).await;
        }
        let mut owners = window_owners();
        if owners.fenced(session, std::time::Instant::now()) {
            // This playback has ended. A request that read its authority just
            // before teardown is not entitled to leave an extraction behind it.
            return WindowClaim::Declined;
        }
        match owners.live.get(session) {
            Some(live)
                if live.cache_key == cached
                    && live.anchor_seconds == anchor_seconds
                    && live.window_seconds == window_seconds =>
            {
                // The same destination this playback is already extracting.
                // Join it; never spawn a second extractor for it.
                return WindowClaim::Joined;
            }
            Some(live) if !later_window_authority(sequence, live.sequence) => {
                // A different anchor with nothing newer behind it is not
                // evidence the live flight is wrong, and killing it would turn
                // an ordinary segment walk into a restart loop.
                return WindowClaim::Declined;
            }
            Some(_) => {
                // Newer ordering fact, different destination. Take the slot
                // out of the registry now so nothing else adopts it, then wait
                // for the real producer to settle outside this lock.
                displaced = owners.live.remove(session);
                continue;
            }
            None => {}
        }
        let id = next_window_flight_id();
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
        let settled = Arc::new(tokio::sync::Semaphore::new(0));
        owners.live.insert(
            session.to_owned(),
            SessionWindow {
                id,
                cache_key: cached.to_owned(),
                sequence,
                anchor_seconds,
                window_seconds,
                cancel: Some(cancel_tx),
                settled: Arc::clone(&settled),
            },
        );
        // Constructed under the same lock that installed the slot, so from
        // here on there is no path — return, panic or task drop — that leaves
        // the slot claimed or a waiter parked.
        return WindowClaim::Started {
            cancel: cancel_rx,
            guard: WindowFlightGuard {
                session: session.to_owned(),
                id,
                settled,
            },
        };
    }
}

/// The window flight a playback owns right now: its anchor, its span and the
/// control sequence that justified it.
///
/// The acceptance needs to say *which* target the surviving producer carries,
/// not merely that one survived, and that fact lives in this registry rather
/// than in anything the HTTP boundary returns.
#[cfg(any(test, feature = "test-support"))]
pub fn owned_window_for_test(session: &str) -> Option<(i64, i64, Option<u64>)> {
    window_owners()
        .live
        .get(session)
        .map(|live| (live.anchor_seconds, live.window_seconds, live.sequence))
}

/// Lift the post-release fence so a test can reuse a session id it just ended.
#[cfg(any(test, feature = "test-support"))]
pub fn clear_release_fence_for_test(session: &str) {
    window_owners().released.remove(session);
}

/// The most window flights this playback ever had alive at one time.
///
/// The whole point of waiting for a displaced flight to settle rather than
/// dropping its handle is that this can never exceed one.
#[cfg(any(test, feature = "test-support"))]
pub fn peak_window_flights_for_test(session: &str) -> usize {
    window_owners()
        .flights
        .get(session)
        .map(|counts| counts.1)
        .unwrap_or(0)
}
