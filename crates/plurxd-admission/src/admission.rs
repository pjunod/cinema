//! How many hardware transcodes this node will run at once, and what happens
//! to the one that asks next.
//!
//! An iGPU has one video-processing block. Two 4K sessions on it do not run at
//! half speed each — they contend, and both can fall under realtime, which
//! turns one person's stream into two people's stutter. OPERATIONS has warned
//! about this since Phase 2 with no mechanism behind the warning.
//!
//! The cap and its live/background ownership are one small state transition,
//! not a scan under the sessions lock. The property that matters is that two
//! starts racing cannot both see the same free slot, and that background
//! acquisition cannot cross a live waiter's registration. Leaking is the real
//! risk with counters, so every slot is a guard: whoever holds it releases it
//! by being dropped, and a session owns its slot for its whole life — killed,
//! reaped, superseded or finished, the slot comes back the same way.
//!
//! What happens when the cap is full is the interesting half, and the answer is
//! *not* "run it in software anyway". Software-decoding 4K HDR is sub-realtime
//! no matter how small the output, so admitting one produces a session that
//! cannot keep up — a viewer watching a stall counter climb, which is worse
//! than a clear refusal. Admission is therefore decided on measured speed for
//! that class of work, never on output height (PERF-PLAN §5, review R6).
//!
//! Background work — the pre-transcode producer — shares the same slots at
//! strictly lower priority, and yields them by **terminating**, never by
//! suspending. A SIGSTOPped ffmpeg still holds its hardware codec session, its
//! GPU context and its mapped buffers: on an iGPU, where the *session* is the
//! scarce thing, a suspended producer blocks the live viewer exactly as if it
//! were running. (§4.2's live-session SIGSTOP is a *disk* mechanism on a
//! session whose viewer already owns its slot. The two uses share a syscall and
//! nothing else.)

pub mod relay_lifetime;

#[cfg(target_os = "linux")]
mod playback_trial;
#[cfg(target_os = "linux")]
use playback_trial::PlaybackTrialRegistration;
#[cfg(target_os = "linux")]
pub use playback_trial::{
    CaptureTrialProof, LocalTrialAuthority, PlaybackTrialLane, PlaybackTrialStop,
    ProtectedPlaybackLane, CONSIDER_LOCAL_PLAYBACK_TRIAL,
};

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use tokio_util::sync::CancellationToken;

use plurx_core::domain::MediaFile;
use plurx_core::transcode::{DecodeBackend, Encoder, ResolvedTranscode};

/// Concurrent hardware sessions, unless the admin says otherwise. Two is the
/// number OPERATIONS has always warned about, now enforced.
pub const DEFAULT_MAX_HW_SESSIONS: usize = 2;

/// How long a start waits for a slot before giving up on hardware. Short on
/// purpose: this is a person who has pressed play, and a queue longer than the
/// start they were promised is not a queue, it is a hang.
pub const QUEUE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Speed a class of work must have been measured at before a session of that
/// class is admitted to software. Above realtime with margin, because a
/// session at exactly 1.0x never builds the reserve that absorbs a hiccup.
const SOFTWARE_SAFE_SPEED: f64 = 1.2;

/// The encoder name admission asks about. A constant rather than a literal
/// because the recording side and the asking side must agree exactly, and a
/// typo in either would silently mean "nothing has ever been measured".
pub const SOFTWARE: &str = "software";

/// Who is asking, and therefore who yields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    /// Somebody pressed play and is looking at a spinner.
    Live,
    /// A make-before-break successor. It may use capacity left beside current
    /// playback, but never queues as foreground and cannot jump ahead of an
    /// already-waiting viewer. Once granted, its permit is accounted as live:
    /// committing the successor therefore needs no unsafe permit swap.
    Speculative,
    /// Bounded companion work for the current presentation. It may use spare
    /// capacity beside live permits and counts in the background totals, but
    /// it does not preempt a live start that fits beside it: only a start
    /// that cannot get capacity waits (and marks itself blocked) for its
    /// worker to release it. A start that fits proceeds, so a second viewer
    /// starting does not cancel work a first viewer is waiting on.
    Companion,
    /// The pre-transcode producer. Takes what is spare, gives it back the
    /// moment a live start wants it, and does not take it again until every
    /// live encoder permit has been released.
    Background,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PermitOwner {
    Live,
    Background,
    /// Counted in the background totals too; see [`Priority::Companion`].
    Companion,
}

impl From<Priority> for PermitOwner {
    fn from(priority: Priority) -> Self {
        match priority {
            Priority::Live | Priority::Speculative => PermitOwner::Live,
            Priority::Background => PermitOwner::Background,
            Priority::Companion => PermitOwner::Companion,
        }
    }
}

/// The pool arithmetic both after-release questions share: what is in use
/// once `released` is returned, against what `wanted` needs.
fn fits_after_release(
    permits: &PermitState,
    hardware_max: usize,
    software_budget: usize,
    wanted: &TranscodeResourceEstimate,
    released: &TranscodeResourceEstimate,
) -> bool {
    let hardware_used = permits
        .hardware_used()
        .saturating_sub(usize::from(released.hardware_slot));
    if wanted.hardware_slot && hardware_used >= hardware_max {
        return false;
    }
    if wanted.cpu_threads > 0 {
        let used = permits.software_used().saturating_sub(released.cpu_threads);
        if used > 0 && used + wanted.cpu_threads > software_budget {
            return false;
        }
    }
    true
}

/// Ownership is one state machine, not several counters sampled in sequence.
///
/// The distinction is what makes the priority policy durable. A live waiter
/// blocks new background permits, an existing background permit blocks the
/// live encoder until that worker has actually terminated, and a live permit
/// keeps background work parked after the waiter itself has gone away. Keeping
/// both hardware and software ownership under this small synchronous mutex also
/// closes the registration race: no caller can observe half of a transition
/// between the two pools.
#[derive(Debug, Default)]
struct PermitState {
    live_waiting: usize,
    /// Every live wait whose resource attempt has failed, in the order it was
    /// first blocked, with whom it serves and what it is for. This is the
    /// foreground pressure a prepared successor yields to; an ownerless count
    /// could not tell a viewer's own work from another viewer's starvation.
    capacity_blocked: Vec<BlockedWait>,
    next_live_wait: u64,
    background_pauses: usize,
    hardware_live: usize,
    hardware_background: usize,
    software_live_permits: usize,
    software_background_permits: usize,
    software_live_used: usize,
    software_background_used: usize,
    /// The companion share of `hardware_background`.
    hardware_companion: usize,
    /// The companion share of `software_background_permits`.
    software_companion_permits: usize,
    /// The companion share of `software_background_used`.
    software_companion_used: usize,
    /// Hardware sessions held by speech inference, which gives way to any
    /// other holder and so is not counted in the used figures; see
    /// [`YieldingHwSlot`]. Each is that holder's request to stop.
    yielding: Vec<Arc<std::sync::atomic::AtomicBool>>,
    /// Threads granted over budget as foreground-helper headroom; counted in
    /// `software_live_used` too. See [`SwPool::take_helper_headroom`].
    software_helper_headroom: usize,
    /// Background permits held exclusively (idle-node maintenance, see
    /// [`TranscodePermit::hold_background_exclusively`]). While any is held,
    /// no other background work takes software threads, whatever fits.
    exclusive_background: usize,
    /// The current disposable read's yield request. Its original permit still
    /// owns the capacity; waiting starts hold only a weak reference here.
    disposable_background: Weak<DisposableBackground>,
    /// When a stream was last refused capacity while a companion held some.
    /// Not every stream queues, and one that asks once and goes away would
    /// otherwise never be noticed by the companion in its way.
    refused_beside_companion: Option<std::time::Instant>,
    /// Capacity a predecessor handed to its own viewer's prepared successor.
    /// Created before the predecessor's permit is released, so between that
    /// reap and the successor's retry no other start can take it; only the
    /// holder of the token can claim it, and it lapses on its own.
    reservations: Vec<Reservation>,
    next_reservation: u64,
    /// Actual role guards own membership until the final worker is reaped.
    families: HashMap<u64, FamilyUsage>,
    next_family: u64,
    #[cfg(target_os = "linux")]
    protected_playback: usize,
    #[cfg(target_os = "linux")]
    playback_epoch: Arc<AtomicU64>,
    #[cfg(target_os = "linux")]
    playback_trial: Option<PlaybackTrialRegistration>,
}

#[derive(Debug)]
struct BlockedWait {
    wait: u64,
    demand: LiveDemand,
}

#[derive(Debug, Default)]
struct FamilyUsage {
    cpu_limit: usize,
    hardware_limit: usize,
    cpu_used: usize,
    hardware_used: usize,
    guards: usize,
    exclusive: bool,
}

#[derive(Debug, Clone, Copy)]
struct Reservation {
    token: u64,
    hardware: bool,
    cpu_threads: usize,
    expires: std::time::Instant,
}

impl PermitState {
    fn family_blocked(&self, except: Option<u64>) -> bool {
        self.families
            .iter()
            .any(|(id, family)| family.exclusive && Some(*id) != except)
    }

    fn release_family(&mut self, id: u64, hardware: bool, cpu: usize) {
        if id == 0 {
            return;
        }
        let family = self.families.get_mut(&id).expect("held family membership");
        family.cpu_used -= cpu;
        family.hardware_used -= usize::from(hardware);
        family.guards -= 1;
        if family.guards == 0 {
            self.families.remove(&id);
        }
    }

    /// Whether one more yielding session may be taken, a playback trial aside.
    fn yielding_fits(&self, max: usize) -> bool {
        !self.family_blocked(None)
            && self.live_waiting == 0
            && !self.background_active()
            && self.hardware_used() + self.yielding.len() < max
    }

    fn live_active(&self) -> bool {
        self.hardware_live > 0 || self.software_live_permits > 0 || !self.yielding.is_empty()
    }

    /// Ask yielding holders to stop once ordinary holders, `more` of them not
    /// yet counted, and they no longer fit in `max` together.
    fn displace_yielding_if_over(&self, max: usize, more: usize) {
        if self.hardware_used() + more + self.yielding.len() > max {
            for displaced in &self.yielding {
                displaced.store(true, Ordering::Release);
            }
        }
    }

    fn displace_yielding(&self, max: usize) {
        self.displace_yielding_if_over(max, 0);
    }

    fn background_active(&self) -> bool {
        self.hardware_background > 0 || self.software_background_permits > 0
    }

    /// Background work a live start must wait out even when it fits: every
    /// background permit but a companion's.
    fn preempting_background_active(&self) -> bool {
        self.hardware_background > self.hardware_companion
            || self.software_background_permits > self.software_companion_permits
    }

    /// A successor runs beside a companion on the same terms as a live start,
    /// and crosses neither a live waiter nor other background work.
    fn speculative_blocked(&self) -> bool {
        self.live_waiting > 0 || self.preempting_background_active()
    }

    fn note_refusal(&mut self, priority: Priority) {
        if matches!(priority, Priority::Live | Priority::Speculative)
            && (self.hardware_companion > 0 || self.software_companion_permits > 0)
        {
            self.refused_beside_companion = Some(std::time::Instant::now());
        }
    }

    fn take_hardware(&mut self, priority: Priority) {
        match priority {
            Priority::Live | Priority::Speculative => self.hardware_live += 1,
            Priority::Background => self.hardware_background += 1,
            Priority::Companion => {
                self.hardware_background += 1;
                self.hardware_companion += 1;
            }
        }
    }

    fn take_software(&mut self, priority: Priority, weight: usize) {
        match priority {
            Priority::Live | Priority::Speculative => {
                self.software_live_permits += 1;
                self.software_live_used += weight;
            }
            Priority::Background | Priority::Companion => {
                self.software_background_permits += 1;
                self.software_background_used += weight;
                if priority == Priority::Companion {
                    self.software_companion_permits += 1;
                    self.software_companion_used += weight;
                }
            }
        }
    }

    fn live_reservations(&self, except: Option<u64>) -> impl Iterator<Item = &Reservation> {
        let now = std::time::Instant::now();
        self.reservations.iter().filter(move |reservation| {
            reservation.expires > now && Some(reservation.token) != except
        })
    }

    fn has_reservation(&self) -> bool {
        self.live_reservations(None).next().is_some()
    }

    fn holds_reservation(&self, token: u64) -> bool {
        self.live_reservations(None)
            .any(|reservation| reservation.token == token)
    }

    fn prune(&mut self) {
        let now = std::time::Instant::now();
        self.reservations
            .retain(|reservation| reservation.expires > now);
    }

    fn hardware_used(&self) -> usize {
        self.hardware_used_except(None)
    }

    /// Held hardware slots plus every live reservation but `except`'s.
    fn hardware_used_except(&self, except: Option<u64>) -> usize {
        self.hardware_live
            + self.hardware_background
            + self
                .live_reservations(except)
                .filter(|reservation| reservation.hardware)
                .count()
    }

    fn software_used(&self) -> usize {
        self.software_used_except(None)
    }

    fn software_used_except(&self, except: Option<u64>) -> usize {
        self.software_live_used
            + self.software_background_used
            + self
                .live_reservations(except)
                .map(|reservation| reservation.cpu_threads)
                .sum::<usize>()
    }

    fn background_paused(&self) -> bool {
        self.background_pauses != 0
    }

    /// Background work stays parked during upgrade preparation and while any
    /// live permit, live waiter or handoff reservation exists.
    fn background_blocked(&self) -> bool {
        self.background_paused()
            || self.live_waiting > 0
            || self.live_active()
            || self.has_reservation()
    }

    /// Whether an exclusive maintenance hold keeps this background request
    /// out. The holder's own extra step, admitted inside
    /// [`admit_as_exclusive_holder`], is not kept out by its own hold.
    fn excludes_other_background(&self) -> bool {
        self.exclusive_background > usize::from(EXCLUSIVE_HOLDER.with(std::cell::Cell::get))
    }

    fn companion_blocked(&self) -> bool {
        self.background_paused() || self.live_waiting > 0
    }
}

/// What the shared pools looked like at one instant, for a log line that has
/// to explain why an encoder could not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolSnapshot {
    pub hardware_used: usize,
    pub software_used: usize,
    pub live_waiting: usize,
    pub background_active: bool,
    /// Background work other than a companion, which a start must wait out.
    pub preempting_background_active: bool,
    /// Unclaimed handoff reservations (counted in the used figures above).
    pub reservations: usize,
    /// Foreground-helper threads granted over budget (counted in
    /// `software_used`), which is how `software_used` can exceed the budget.
    pub helper_headroom: usize,
    /// Hardware sessions speech inference holds and gives up on request; not
    /// counted in `hardware_used`.
    pub yielding: usize,
}

/// Which rule refused a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalCause {
    /// The request itself is malformed or larger than the limits allow.
    Request,
    /// A playback trial has the pool to itself.
    PlaybackTrial,
    /// A continuous presentation larger than the budget has the pool to itself.
    Family,
    /// Background work still holds a permit that it was asked to give back.
    BackgroundYielding,
    /// Other work goes first, whatever is free.
    Turn,
    /// Not enough is free. Each flag says whether that resource is short.
    Capacity { hardware: bool, software: bool },
}

/// One refusal, with the figures read under the lock that decided it. A caller
/// that waits returns its last refusal, so its figures are from that attempt.
/// The used figures leave out a reservation that the refused caller itself held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundleRefusal {
    pub cause: RefusalCause,
    pub hardware_needed: usize,
    pub hardware_used: usize,
    pub hardware_limit: usize,
    pub software_needed: usize,
    pub software_used: usize,
    pub software_budget: usize,
}

impl std::fmt::Display for BundleRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (hardware, software) = match self.cause {
            RefusalCause::Request => {
                return formatter.write_str("the request does not fit this server's limits")
            }
            RefusalCause::PlaybackTrial => {
                return formatter.write_str("a playback trial is using this server alone")
            }
            RefusalCause::Family => {
                return formatter
                    .write_str("a playback larger than the CPU budget is running alone")
            }
            RefusalCause::BackgroundYielding => {
                return formatter.write_str("background work has not made room yet")
            }
            RefusalCause::Turn => return formatter.write_str("other work goes first"),
            RefusalCause::Capacity { hardware, software } => (hardware, software),
        };
        if hardware && self.hardware_limit == 0 {
            formatter.write_str("hardware encoding is turned off")?;
        } else if hardware {
            write!(
                formatter,
                "{} of {} GPU sessions are in use",
                self.hardware_used, self.hardware_limit
            )?;
        }
        if hardware && software {
            formatter.write_str(" and ")?;
        }
        if software {
            write!(
                formatter,
                "{} of {} CPU threads are in use",
                self.software_used, self.software_budget
            )?;
        }
        Ok(())
    }
}

/// A held hardware slot. Releases on drop — which is what keeps the count
/// honest across every way a session can end, including the ones nobody
/// remembers to write a branch for.
#[derive(Debug)]
pub struct HwSlot {
    permits: Arc<Mutex<PermitState>>,
    owner: PermitOwner,
    family: AtomicU64,
}

impl HwSlot {
    fn family_id(&self) -> Option<u64> {
        let id = self.family.load(Ordering::Acquire);
        (id != 0).then_some(id)
    }
}

impl Drop for HwSlot {
    fn drop(&mut self) {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        permits.release_family(self.family.load(Ordering::Acquire), true, 0);
        match self.owner {
            PermitOwner::Live => {
                debug_assert!(permits.hardware_live > 0);
                permits.hardware_live = permits.hardware_live.saturating_sub(1);
            }
            PermitOwner::Background | PermitOwner::Companion => {
                debug_assert!(permits.hardware_background > 0);
                permits.hardware_background = permits.hardware_background.saturating_sub(1);
                if self.owner == PermitOwner::Companion {
                    debug_assert!(permits.hardware_companion > 0);
                    permits.hardware_companion = permits.hardware_companion.saturating_sub(1);
                }
            }
        }
    }
}

/// A hardware session speculative speech inference holds. It bounds how much
/// speech runs on the GPU and is otherwise invisible: placement and every
/// other request see the slot as free, and the request that takes it asks the
/// holder to stop.
#[derive(Debug)]
pub struct YieldingHwSlot {
    permits: Arc<Mutex<PermitState>>,
    displaced: Arc<std::sync::atomic::AtomicBool>,
}

impl YieldingHwSlot {
    /// Another holder has taken this session; stop using the GPU.
    pub fn displaced(&self) -> bool {
        self.displaced.load(Ordering::Acquire)
    }
}

impl Drop for YieldingHwSlot {
    fn drop(&mut self) {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .yielding
            .retain(|held| !Arc::ptr_eq(held, &self.displaced));
    }
}

/// A held share of the software CPU pool, denominated in encoder threads.
/// Releases its weight on drop, for the same reason [`HwSlot`] does.
#[derive(Debug)]
pub struct SwPermit {
    permits: Arc<Mutex<PermitState>>,
    owner: PermitOwner,
    weight: usize,
    family: AtomicU64,
    /// Granted as foreground-helper headroom over a live-full budget
    /// ([`SwPool::take_helper_headroom`]); its release also returns the
    /// headroom.
    headroom: bool,
}

impl SwPermit {
    fn family_id(&self) -> Option<u64> {
        let id = self.family.load(Ordering::Acquire);
        (id != 0).then_some(id)
    }

    /// The x264 thread budget this permit reserved — what the session is
    /// allowed to spend is exactly what it reserved, one number on purpose.
    pub fn threads(&self) -> usize {
        self.weight
    }
}

impl Drop for SwPermit {
    fn drop(&mut self) {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        permits.release_family(self.family.load(Ordering::Acquire), false, self.weight);
        match self.owner {
            PermitOwner::Live => {
                debug_assert!(permits.software_live_permits > 0);
                debug_assert!(permits.software_live_used >= self.weight);
                permits.software_live_permits = permits.software_live_permits.saturating_sub(1);
                permits.software_live_used = permits.software_live_used.saturating_sub(self.weight);
                if self.headroom {
                    debug_assert!(permits.software_helper_headroom >= self.weight);
                    permits.software_helper_headroom =
                        permits.software_helper_headroom.saturating_sub(self.weight);
                }
            }
            PermitOwner::Background | PermitOwner::Companion => {
                debug_assert!(permits.software_background_permits > 0);
                debug_assert!(permits.software_background_used >= self.weight);
                permits.software_background_permits =
                    permits.software_background_permits.saturating_sub(1);
                permits.software_background_used =
                    permits.software_background_used.saturating_sub(self.weight);
                if self.owner == PermitOwner::Companion {
                    debug_assert!(permits.software_companion_permits > 0);
                    debug_assert!(permits.software_companion_used >= self.weight);
                    permits.software_companion_permits =
                        permits.software_companion_permits.saturating_sub(1);
                    permits.software_companion_used =
                        permits.software_companion_used.saturating_sub(self.weight);
                }
            }
        }
    }
}

/// A cloneable handle on the software CPU pool's permits, so a task that has
/// no reach back to [`Admissions`] — the stall watchdog's one-step downgrade
/// runs in a detached task — can still take the permit its fallback owes.
#[derive(Debug, Clone)]
pub struct SwPool {
    permits: Arc<Mutex<PermitState>>,
}

impl SwPool {
    /// Take `weight` threads if they fit — with one deliberate exception: an
    /// empty pool always grants, whatever the weight. On a 2-core box every
    /// session is over budget, and refusing all of them would turn the budget
    /// into a ban; one saturating session is the best that box can do.
    fn try_take(&self, budget: usize, weight: usize, priority: Priority) -> Option<SwPermit> {
        let taken = self.try_take_once(budget, weight, priority);
        if taken.is_none() {
            self.permits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .note_refusal(priority);
        }
        taken
    }

    fn try_take_once(&self, budget: usize, weight: usize, priority: Priority) -> Option<SwPermit> {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(target_os = "linux")]
        if permits.blocks_playback_trial(priority == Priority::Live) {
            return None;
        }
        if permits.family_blocked(None) {
            return None;
        }
        match priority {
            Priority::Live if permits.preempting_background_active() => return None,
            Priority::Background
                if permits.background_blocked() || permits.excludes_other_background() =>
            {
                return None;
            }
            Priority::Companion if permits.companion_blocked() => return None,
            Priority::Speculative if permits.speculative_blocked() => return None,
            _ => {}
        }
        let used = permits.software_used();
        if priority == Priority::Companion
            && used
                .checked_add(weight)
                .is_none_or(|required| required > budget)
        {
            return None;
        }
        if priority != Priority::Companion && used > 0 && used + weight > budget {
            return None;
        }
        permits.take_software(priority, weight);
        drop(permits);
        Some(SwPermit {
            permits: Arc::clone(&self.permits),
            owner: priority.into(),
            weight,
            family: AtomicU64::new(0),
            headroom: false,
        })
    }

    /// Announce that a live session is waiting for CPU, so background work
    /// yields. Same guard the hardware queue uses; the pool shares its state.
    #[cfg(any(test, feature = "test-support"))]
    pub fn wait_for_capacity(&self) -> LiveWait {
        let mut waiting = self.queue_for_capacity(demand_purpose::TEST);
        waiting.mark_capacity_blocked();
        waiting
    }

    /// Register a live CPU wait for `purpose`, owned by the playback the
    /// current task serves (see [`scope_demand_owner`]), if any.
    pub fn queue_for_capacity(&self, purpose: &'static str) -> LiveWait {
        LiveWait::register(&self.permits, LiveDemand::current(purpose))
    }

    /// Take the CPU a recovery needs while it keeps the encoder it already
    /// has, under the ordinary bound.
    ///
    /// Distinct from [`Self::take_forced`]: this is not a demotion. The session
    /// holds its hardware slot throughout and is only adding the decode work it
    /// did not previously do, so there is no reason to overcommit — a refusal
    /// here is a bounded capacity failure the caller reports, which is what §5
    /// asks for in place of forcing every decode recovery through.
    pub fn try_take_delta(&self, budget: usize, weight: usize) -> Option<SwPermit> {
        self.try_take(budget, weight, Priority::Live)
    }

    /// Take `weight` threads for a live start whose cooperative window
    /// expired with background work still holding the pool. The background
    /// reservation is discounted — that permit is the thing being started
    /// over — but every *live* reservation still counts: a viewer refused
    /// because other viewers have the CPU is the ordinary bounded answer,
    /// and a stuck background worker must not turn it into an unbounded pile
    /// of forced permits dragging every session below realtime. The
    /// empty-pool exception holds as it does in `try_take`: with no live
    /// usage at all, one over-budget session is the best the box can do.
    pub fn take_over_background(&self, budget: usize, weight: usize) -> Option<SwPermit> {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(target_os = "linux")]
        if permits.blocks_playback_trial(true) {
            return None;
        }
        if permits.family_blocked(None) {
            return None;
        }
        let live_used = permits
            .software_used()
            .saturating_sub(permits.software_background_used);
        if live_used > 0 && live_used + weight > budget {
            return None;
        }
        permits.software_live_permits += 1;
        permits.software_live_used += weight;
        drop(permits);
        Some(SwPermit {
            permits: Arc::clone(&self.permits),
            owner: PermitOwner::Live,
            weight,
            family: AtomicU64::new(0),
            headroom: false,
        })
    }

    /// Take one thread over a live-full budget for a foreground helper child
    /// of an already-playing presentation: a text subtitle track a viewer
    /// turned on while their own software transcode holds the whole budget.
    ///
    /// Interim until family accounting can charge helper children to their
    /// presentation (plan §6.3). Like [`Self::take_forced`] the overcommit is
    /// recorded, not hidden: the pool goes over budget, every later admission
    /// sees it, and [`PoolSnapshot::helper_headroom`] reports it. Unlike it,
    /// it is narrow:
    ///
    /// - only when work that will not yield fills the budget: live and
    ///   speculative usage (prepared successors count as live here; pre-empting
    ///   them would cost more than one recorded thread) plus companion work,
    ///   which is never asked to yield. Never past background ownership,
    ///   which still yields through the queue;
    /// - never across a playback trial or an exclusive family;
    /// - at most `cap` threads node-wide, the core the software budget
    ///   already leaves for the daemon and the OS.
    pub fn take_helper_headroom(&self, budget: usize, cap: usize) -> Option<SwPermit> {
        const WEIGHT: usize = 1;
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(target_os = "linux")]
        if permits.blocks_playback_trial(true) {
            return None;
        }
        if permits.family_blocked(None) || permits.preempting_background_active() {
            return None;
        }
        if permits.software_live_used + permits.software_companion_used + WEIGHT <= budget {
            // Yielding background work holds part of the budget: the ordinary
            // admission path waits for it.
            return None;
        }
        if permits.software_helper_headroom + WEIGHT > cap {
            return None;
        }
        permits.software_live_permits += 1;
        permits.software_live_used += WEIGHT;
        permits.software_helper_headroom += WEIGHT;
        drop(permits);
        Some(SwPermit {
            permits: Arc::clone(&self.permits),
            owner: PermitOwner::Live,
            weight: WEIGHT,
            family: AtomicU64::new(0),
            headroom: true,
        })
    }

    /// Take `weight` threads unconditionally. For the hardware→software
    /// fallback mid-session: the viewer is already watching, and holding
    /// their film hostage to the budget would turn an accounting rule into a
    /// stall. Overcommit is recorded (the pool goes over budget, and every
    /// later `try_take` sees it) rather than hidden.
    pub fn take_forced(&self, weight: usize) -> SwPermit {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(target_os = "linux")]
        permits.blocks_playback_trial(true);
        permits.software_live_permits += 1;
        permits.software_live_used += weight;
        drop(permits);
        SwPermit {
            permits: Arc::clone(&self.permits),
            owner: PermitOwner::Live,
            weight,
            family: AtomicU64::new(0),
            headroom: false,
        }
    }
}

/// What one planned transcode will actually consume.
///
/// Derived from the resolved plan and the workload, never from the encoder's
/// name. A hardware encoder is not evidence that the pipeline avoids CPU work:
/// software-decoding 4K HEVC into a hardware encoder spends most of a box's
/// cores on the decode, and accounting for that pipeline as "hardware, so no
/// CPU" is how several of them end up on one node together, each under
/// realtime. That mistake is invisible in every counter, because nothing ever
/// reserved the CPU it was using.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranscodeResourceEstimate {
    /// Whether the encode needs one of the node's hardware sessions.
    pub hardware_slot: bool,
    /// Total CPU threads to reserve for the whole pipeline.
    pub cpu_threads: usize,
    /// A cap to pass to the decoder, where the selected decoder takes one.
    /// Distinct from the output encoder's `-threads`, and `None` unless the
    /// plan names an implementation whose cap we know.
    pub decoder_threads: Option<usize>,
}

impl TranscodeResourceEstimate {
    /// `Workload::software_threads` is the whole pipeline's estimate, not the
    /// encoder's share, so a mixed pipeline reserves it once and an
    /// all-software pipeline keeps exactly the number it always had. Adding a
    /// second full encode estimate on top of it would halve the node's
    /// apparent capacity for work that has not changed.
    pub fn of(plan: &ResolvedTranscode, work: &Workload<'_>) -> Self {
        let software_decode = plan.decode().backend() == DecodeBackend::Software;
        let software_encode = plan.encoder() == Encoder::Software;
        // The filter chain counts too. Two hardware-decode, hardware-encode
        // sessions whose renderer is the CPU float tone-map are the same
        // failure as two software decodes — real cores, spent, reserved by
        // nobody — and the measurement that made this pipeline's own header a
        // warning was 0.71x on exactly that chain. A subtitle burn is libass
        // on the CPU whatever the rest of the graph does, and on the two
        // vendor graphs it also forces a download of every frame.
        let cpu_filters = !plan.options().pipeline.keeps_frames_off_the_cpu()
            || plan.options().subtitle_burn.is_some();
        let cpu_threads = if software_decode || software_encode || cpu_filters {
            work.software_threads()
        } else {
            0
        };
        Self {
            hardware_slot: !software_encode,
            cpu_threads,
            // The startup inventory names no implementation, so there is no
            // decoder whose cap we can claim to know. M3 measures one.
            decoder_threads: None,
        }
    }
}

/// Everything one transcode reserved, released together when it is dropped.
///
/// The two pools are one mutex, so the bundle is taken all at once or not at
/// all. That is deliberate and it is the whole safety argument: acquiring the
/// hardware slot first and then waiting for CPU would hold the node's scarcest
/// resource while blocked on its most contended one, and two starts doing that
/// in opposite orders is a deadlock. There is no partial state to unwind
/// because there is no moment at which one half is held without the other.
#[derive(Debug, Default)]
pub struct TranscodePermit {
    hardware: Option<HwSlot>,
    software: Option<SwPermit>,
    exclusive: Option<ExclusiveBackground>,
}

thread_local! {
    /// Set while the exclusive maintenance holder admits its own extension.
    static EXCLUSIVE_HOLDER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run a synchronous admission for the holder of an exclusive maintenance
/// permit, such as a title scan's FEL qualification step. Its own hold does
/// not refuse it; every other background request is still refused. The
/// caller must hold the exclusivity (`TranscodePermit::holds_background_exclusively`).
pub fn admit_as_exclusive_holder<R>(admit: impl FnOnce() -> R) -> R {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            EXCLUSIVE_HOLDER.with(|holder| holder.set(false));
        }
    }
    EXCLUSIVE_HOLDER.with(|holder| holder.set(true));
    let _reset = Reset;
    admit()
}

/// Keeps other background work out of the software pool while the
/// maintenance permit that holds it lives. Released with that permit.
#[derive(Debug)]
struct ExclusiveBackground {
    permits: Arc<Mutex<PermitState>>,
}

impl Drop for ExclusiveBackground {
    fn drop(&mut self) {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        debug_assert!(permits.exclusive_background > 0);
        permits.exclusive_background = permits.exclusive_background.saturating_sub(1);
    }
}

/// Owns one reversible pause of discretionary background work.
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    test,
    feature = "test-support"
))]
pub struct BackgroundPause {
    permits: Arc<Mutex<PermitState>>,
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    test,
    feature = "test-support"
))]
impl Drop for BackgroundPause {
    fn drop(&mut self) {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .background_pauses -= 1;
    }
}

/// A cooperatively interruptible read enrolled by its original owner.
#[derive(Debug, Default)]
pub struct DisposableBackground {
    pub cancel: CancellationToken,
    cleanup_unknown: std::sync::atomic::AtomicBool,
}

impl DisposableBackground {
    /// Returns true once so the read's exact permit can be retained.
    pub fn mark_cleanup_unknown(&self) -> bool {
        !self.cleanup_unknown.swap(true, Ordering::AcqRel)
    }

    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    pub fn cleanup_unknown(&self) -> bool {
        self.cleanup_unknown.load(Ordering::Acquire)
    }
}

#[cfg(target_os = "linux")]
pub enum BackgroundYield {
    None,
    Requested,
    CleanupUnknown,
}

impl TranscodePermit {
    /// Hold the software pool for this background permit's owner alone.
    /// Idle-node maintenance claims only the threads its work uses, but
    /// other background work must still not start beside it: before claims
    /// were bounded, the whole-budget claim kept it out. Companion work and
    /// live admission rules are unchanged. False for a permit that is not a
    /// software background permit.
    pub fn holds_background_exclusively(&self) -> bool {
        self.exclusive.is_some()
    }

    pub fn hold_background_exclusively(&mut self) -> bool {
        let Some(software) = self.software.as_ref() else {
            return false;
        };
        if software.owner != PermitOwner::Background {
            return false;
        }
        if self.exclusive.is_none() {
            software
                .permits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .exclusive_background += 1;
            self.exclusive = Some(ExclusiveBackground {
                permits: Arc::clone(&software.permits),
            });
        }
        true
    }

    pub fn register_disposable_background(&self) -> Option<Arc<DisposableBackground>> {
        let software = self.software.as_ref()?;
        if software.owner == PermitOwner::Live {
            return None;
        }
        let mut permits = software
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if permits.disposable_background.strong_count() > 0 {
            return None;
        }
        let original = Arc::new(DisposableBackground::default());
        permits.disposable_background = Arc::downgrade(&original);
        let must_yield = permits.background_paused() || !permits.capacity_blocked.is_empty();
        drop(permits);
        if must_yield {
            original.cancel.cancel();
        }
        Some(original)
    }

    /// Inspect this exact held bundle without acquiring or cloning capacity.
    pub fn retained_resources(&self) -> RetainedTranscodePermit<'_> {
        RetainedTranscodePermit {
            hardware: self.hardware.as_ref(),
            software: self.software.as_ref(),
        }
    }

    /// Split the bundle into the two guards a session stores. Both halves were
    /// granted together; taking them apart here does not un-grant anything,
    /// and each still releases itself on drop.
    pub fn into_parts(mut self) -> (Option<HwSlot>, Option<SwPermit>) {
        (self.hardware.take(), self.software.take())
    }
}

/// Existing immutable rendition credit, borrowed while its owner stays alive.
#[derive(Debug, Clone, Copy)]
pub struct RetainedTranscodePermit<'a> {
    pub hardware: Option<&'a HwSlot>,
    pub software: Option<&'a SwPermit>,
}

impl RetainedTranscodePermit<'_> {
    pub fn family_id(&self) -> Option<u64> {
        self.hardware
            .and_then(HwSlot::family_id)
            .or_else(|| self.software.and_then(SwPermit::family_id))
    }
}

/// Who a live wait serves.
///
/// A prepared successor yields its capacity to foreground demand, but only to
/// demand that is not its own viewer's: the viewer being switched already owns
/// both the incumbent and the successor, and its incumbent's next generation
/// (or anything admitted for the successor itself) is not a reason to throw the
/// switch away. `Anonymous` is every wait whose call site does not know the
/// playback it serves, and keeps the conservative behaviour: it cancels any
/// successor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DemandOwner {
    Anonymous,
    Playback(Arc<str>),
}

tokio::task_local! {
    /// The playback the current task's admission waits serve. Scoped at the
    /// roots that serve exactly one playback; spawned tasks re-scope it.
    static DEMAND_OWNER: Arc<str>;
}

impl DemandOwner {
    pub fn playback(playback_id: &str) -> Self {
        Self::Playback(Arc::from(playback_id))
    }

    /// The owner the current task was scoped with, or `Anonymous`.
    pub fn current() -> Self {
        DEMAND_OWNER
            .try_with(|owner| Self::Playback(Arc::clone(owner)))
            .unwrap_or(Self::Anonymous)
    }

    pub fn is_playback(&self, playback_id: &str) -> bool {
        matches!(self, Self::Playback(owner) if &**owner == playback_id)
    }

    /// A shortened, log-safe label: never a full identifier.
    pub fn log_label(&self) -> String {
        match self {
            Self::Anonymous => "anonymous".to_owned(),
            Self::Playback(owner) => plurxd_telemetry::session_correlation::session_log_id(owner),
        }
    }
}

/// Run `work` with its live admission waits owned by `owner`. Task-locals do
/// not cross `tokio::spawn`: a task spawned beneath this scope that admits for
/// the same playback captures [`DemandOwner::current`] and scopes itself.
pub async fn scope_demand_owner<F: std::future::Future>(owner: DemandOwner, work: F) -> F::Output {
    match owner {
        DemandOwner::Playback(owner) => DEMAND_OWNER.scope(owner, work).await,
        DemandOwner::Anonymous => work.await,
    }
}

/// What each live wait is for, named at its call site. The vocabulary is the
/// label set of `plurx_playback_preparation_foreground_claims_total`.
pub mod demand_purpose {
    pub const VOD_PRODUCER_GENERATION: &str = "vod_producer_generation";
    pub const VOD_FIRST_START: &str = "vod_first_start";
    /// A playing session's controlled companion (the target of a manual
    /// quality switch, or a deferred split child) admitted on `/control`.
    pub const VOD_CONTROLLED_COMPANION: &str = "vod_controlled_companion";
    pub const VOD_PROCESSED_WINDOW: &str = "vod_processed_window";
    pub const SOURCE_COPY: &str = "source_copy";
    pub const SUBTITLE: &str = "subtitle";
    pub const PROGRESSIVE_SPEECH: &str = "progressive_speech";
    pub const LIVE_START: &str = "live_start";
    pub const PREPUBLICATION_RETRY: &str = "prepublication_retry";
    #[cfg(any(test, feature = "test-support"))]
    pub const TEST: &str = "test";

    /// Every production purpose, in metric index order.
    pub const ALL: [&str; 9] = [
        VOD_PRODUCER_GENERATION,
        VOD_FIRST_START,
        VOD_CONTROLLED_COMPANION,
        VOD_PROCESSED_WINDOW,
        SOURCE_COPY,
        SUBTITLE,
        PROGRESSIVE_SPEECH,
        LIVE_START,
        PREPUBLICATION_RETRY,
    ];
}

/// One live wait's owner and purpose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveDemand {
    pub owner: DemandOwner,
    pub purpose: &'static str,
}

impl LiveDemand {
    /// `purpose`, owned by the playback the current task is scoped to.
    pub fn current(purpose: &'static str) -> Self {
        Self::owned(DemandOwner::current(), purpose)
    }

    pub fn owned(owner: DemandOwner, purpose: &'static str) -> Self {
        Self { owner, purpose }
    }
}

/// A live start queuing for a slot.
///
/// Its existence preserves fair admission. Only a failed resource attempt
/// marks capacity pressure that may cancel a prepared successor. It is a guard, not a
/// flag somebody sets and clears. A flag left set by a start that failed
/// between setting and clearing would park the producer for the life of the
/// process — silently, since a producer that never runs looks exactly like a
/// producer with nothing to do.
#[derive(Debug)]
pub struct LiveWait {
    permits: Arc<Mutex<PermitState>>,
    /// The guard's life is the wait: it is taken when a live start begins
    /// queuing and dropped the moment it has a slot or gives up, so its age at
    /// drop is `plurx_admission_wait_seconds{pool="encode_permit"}`.
    started: std::time::Instant,
    wait: u64,
    demand: LiveDemand,
    capacity_blocked: bool,
}

impl LiveWait {
    fn register(permits: &Arc<Mutex<PermitState>>, demand: LiveDemand) -> Self {
        let mut state = permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(target_os = "linux")]
        state.blocks_playback_trial(true);
        state.live_waiting += 1;
        state.next_live_wait += 1;
        let wait = state.next_live_wait;
        drop(state);
        LiveWait {
            permits: Arc::clone(permits),
            started: std::time::Instant::now(),
            wait,
            demand,
            capacity_blocked: false,
        }
    }

    /// Fair admission registration is not pressure until a resource attempt
    /// fails. Keep that distinction across retries and release it with this guard.
    pub fn mark_capacity_blocked(&mut self) {
        if self.capacity_blocked {
            return;
        }
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        permits.capacity_blocked.push(BlockedWait {
            wait: self.wait,
            demand: self.demand.clone(),
        });
        self.capacity_blocked = true;
    }

    /// A long-lived wait (an encoding's cached queue entry) whose demand moved
    /// to another owner keeps its place in the queue and its age, and is
    /// attributed to whom it now serves.
    pub fn set_demand(&mut self, demand: LiveDemand) {
        if self.demand == demand {
            return;
        }
        if self.capacity_blocked {
            let mut permits = self
                .permits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(blocked) = permits
                .capacity_blocked
                .iter_mut()
                .find(|blocked| blocked.wait == self.wait)
            {
                blocked.demand = demand.clone();
            }
        }
        self.demand = demand;
    }

    #[cfg(target_os = "linux")]
    pub fn request_disposable_background_yield(&self) -> BackgroundYield {
        let original = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .disposable_background
            .upgrade();
        match original {
            Some(original) if original.cleanup_unknown() => BackgroundYield::CleanupUnknown,
            Some(original) => {
                original.cancel.cancel();
                BackgroundYield::Requested
            }
            None => BackgroundYield::None,
        }
    }
}

impl Drop for LiveWait {
    fn drop(&mut self) {
        crate::telemetry::record_admission_wait(
            crate::telemetry::AdmissionPool::EncodePermit,
            self.started.elapsed(),
        );
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        debug_assert!(permits.live_waiting > 0);
        permits.live_waiting = permits.live_waiting.saturating_sub(1);
        if self.capacity_blocked {
            let position = permits
                .capacity_blocked
                .iter()
                .position(|blocked| blocked.wait == self.wait);
            debug_assert!(position.is_some());
            if let Some(position) = position {
                permits.capacity_blocked.remove(position);
            }
        }
    }
}

/// What a start should do, having asked to run on hardware.
#[derive(Debug, PartialEq)]
pub enum Admission {
    /// Run on hardware; hold this until the session ends.
    Hardware(HwSlot),
    /// Hardware is full, but this class of work has been measured running
    /// comfortably above realtime in software. Run it there.
    Software,
    /// A background encoder still owns either pool. The live start must wait
    /// for the producer to checkpoint and terminate even when its preferred
    /// pool has nominal headroom; starting first would recreate the physical
    /// GPU/CPU contention this priority boundary exists to prevent.
    WaitingForBackground,
    /// Hardware is full and software would stall. Say so.
    Refused(String),
}

impl PartialEq for HwSlot {
    /// Slots are interchangeable; only their existence is meaningful.
    fn eq(&self, _: &HwSlot) -> bool {
        true
    }
}

/// The node's hardware budget, and what it has learned about how fast things
/// actually run here.
#[derive(Debug, Clone)]
pub struct Admissions {
    permits: Arc<Mutex<PermitState>>,
    /// Encoder threads the software pool has handed out. Software transcodes
    /// used to bypass admission entirely — each x264 process picked its own
    /// thread count, and several of them could oversubscribe every core on
    /// the box, dragging every session (and the live viewers') under
    /// realtime together (review §2.4).
    software: SwPool,
    /// Recent speed, by class of work — see [`class_of`]. Learned from real
    /// sessions rather than configured, because the answer depends on the box
    /// and no default could be right for both a NUC and a Xeon.
    measured: Arc<Mutex<HashMap<String, f64>>>,
    /// What this node's verified copies may hold in memory.
    copy_memory: Arc<CopyMemoryPool>,
}

impl Default for Admissions {
    fn default() -> Self {
        Admissions::new()
    }
}

impl Admissions {
    pub fn shares_pool(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.permits, &other.permits)
    }

    pub fn new() -> Admissions {
        let permits = Arc::new(Mutex::new(PermitState::default()));
        Admissions {
            software: SwPool {
                permits: Arc::clone(&permits),
            },
            permits,
            measured: Arc::new(Mutex::new(HashMap::new())),
            copy_memory: {
                let (budget, source) = copy_memory_budget();
                tracing::info!(target: "plurxd::admission", budget_bytes = budget, source, "copy memory budget");
                CopyMemoryPool::new(budget)
            },
        }
    }

    /// The node's copy memory pool — see [`CopyMemoryPool`].
    pub fn copy_memory(&self) -> Arc<CopyMemoryPool> {
        Arc::clone(&self.copy_memory)
    }

    pub fn in_use(&self) -> usize {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hardware_used()
    }

    /// Take a yielding hardware session under the speculative rules: a single
    /// try, never past a waiting viewer or background ownership.
    pub fn try_admit_yielding_hardware(&self, max: usize) -> Option<YieldingHwSlot> {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(target_os = "linux")]
        if permits.blocks_playback_trial(false) {
            return None;
        }
        if !permits.yielding_fits(max) {
            return None;
        }
        let displaced = Arc::default();
        permits.yielding.push(Arc::clone(&displaced));
        Some(YieldingHwSlot {
            permits: Arc::clone(&self.permits),
            displaced,
        })
    }

    /// Whether [`Self::try_admit_yielding_hardware`] would take a session now.
    /// It takes nothing and changes nothing.
    pub fn yielding_hardware_fits(&self, max: usize) -> bool {
        let permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(target_os = "linux")]
        if permits.playback_trial.is_some() {
            return false;
        }
        permits.yielding_fits(max)
    }

    pub fn yielding_in_use(&self) -> usize {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .yielding
            .len()
    }

    /// Encoder threads currently reserved from the software pool.
    pub fn software_in_use(&self) -> usize {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .software_used()
    }

    /// Software threads a live start cannot use right now: everything held,
    /// or the whole budget while background work it must wait out runs.
    /// Placement reads this as the node's busy share, so a node running
    /// bounded maintenance still looks busy to a live start.
    pub fn software_in_use_for_live(&self, budget: usize) -> usize {
        let permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if permits.preempting_background_active() {
            budget.max(permits.software_used())
        } else {
            permits.software_used()
        }
    }

    /// Hardware slots and software threads held by everything except
    /// companion work. A companion is admitted only beside what it fits
    /// with, and it never preempts, so a bounded background job measures
    /// its competition without it: companion work beside a scan does not
    /// cancel the scan.
    pub fn in_use_beside_companions(&self) -> (usize, usize) {
        let permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            permits
                .hardware_used()
                .saturating_sub(permits.hardware_companion),
            permits
                .software_used()
                .saturating_sub(permits.software_companion_used),
        )
    }

    /// A handle a detached task can carry — see [`SwPool`].
    pub fn software_pool(&self) -> SwPool {
        self.software.clone()
    }

    /// One thread of foreground-helper headroom over a live-full budget, as a
    /// permit; see [`SwPool::take_helper_headroom`].
    pub fn try_admit_helper_headroom(&self, budget: usize, cap: usize) -> Option<TranscodePermit> {
        self.software
            .take_helper_headroom(budget, cap)
            .map(|software| TranscodePermit {
                hardware: None,
                software: Some(software),
                exclusive: None,
            })
    }

    /// Take a software permit if the pool has room, against `budget` threads.
    ///
    /// Background callers are refused while a live start is queuing or a live
    /// encoder is active, exactly as they are for hardware slots. Live callers
    /// likewise wait for existing background ownership to terminate before
    /// crossing pools.
    pub fn try_admit_software(
        &self,
        budget: usize,
        weight: usize,
        priority: Priority,
    ) -> Option<SwPermit> {
        self.software.try_take(budget, weight, priority)
    }

    /// Take everything a planned transcode needs, or nothing.
    ///
    /// One lock, one decision. The priority rules are the same ones each pool
    /// applies on its own — a live caller waits out background ownership of
    /// either pool, a background caller yields to a queuing live start — and
    /// they are checked once here rather than twice with a window between.
    ///
    /// The empty-pool exception is preserved exactly: a box whose every session
    /// is over budget would otherwise have its budget turned into a ban.
    pub fn try_admit_bundle(
        &self,
        hardware_max: usize,
        software_budget: usize,
        estimate: &TranscodeResourceEstimate,
        priority: Priority,
    ) -> Option<TranscodePermit> {
        self.try_admit_bundle_claiming(hardware_max, software_budget, estimate, priority, None)
    }

    /// [`Self::try_admit_bundle`] for a caller that may hold a handoff
    /// reservation. A live claim is capacity its own viewer's predecessor
    /// already owned and gave up for exactly this start, so the claimant sees
    /// the pool without it and is not held behind a waiter who arrived after
    /// the transfer began (that waiter could never have had the predecessor's
    /// permit: a running producer does not yield to it). Everyone else sees
    /// the reservation as capacity in use until it is claimed or lapses.
    pub fn try_admit_bundle_claiming(
        &self,
        hardware_max: usize,
        software_budget: usize,
        estimate: &TranscodeResourceEstimate,
        priority: Priority,
        claim: Option<u64>,
    ) -> Option<TranscodePermit> {
        self.admit_bundle_claiming(hardware_max, software_budget, estimate, priority, claim)
            .ok()
    }

    /// [`Self::try_admit_bundle_claiming`], saying why it refused.
    pub fn admit_bundle_claiming(
        &self,
        hardware_max: usize,
        software_budget: usize,
        estimate: &TranscodeResourceEstimate,
        priority: Priority,
        claim: Option<u64>,
    ) -> Result<TranscodePermit, BundleRefusal> {
        self.admit_bundles_noting(
            hardware_max,
            software_budget,
            std::slice::from_ref(estimate),
            priority,
            claim,
        )
        .map(|mut permits| permits.pop().expect("one estimate admits one permit"))
    }

    /// Reserve a bounded producer group in one pool transition. The caller
    /// owns every returned permit before any child may start. Unlike a single
    /// job, a group cannot use the idle-pool oversize exception: its promised
    /// future parallel work must fit the whole current resource allowance.
    pub fn try_admit_bundles_claiming(
        &self,
        hardware_max: usize,
        software_budget: usize,
        estimates: &[TranscodeResourceEstimate],
        priority: Priority,
        claim: Option<u64>,
    ) -> Option<Vec<TranscodePermit>> {
        self.admit_bundles_noting(hardware_max, software_budget, estimates, priority, claim)
            .ok()
    }

    fn admit_bundles_noting(
        &self,
        hardware_max: usize,
        software_budget: usize,
        estimates: &[TranscodeResourceEstimate],
        priority: Priority,
        claim: Option<u64>,
    ) -> Result<Vec<TranscodePermit>, BundleRefusal> {
        let admitted =
            self.admit_bundles_once(hardware_max, software_budget, estimates, priority, claim);
        if admitted.is_err() {
            self.note_refusal(priority);
        }
        admitted
    }

    fn admit_bundles_once(
        &self,
        hardware_max: usize,
        software_budget: usize,
        estimates: &[TranscodeResourceEstimate],
        priority: Priority,
        claim: Option<u64>,
    ) -> Result<Vec<TranscodePermit>, BundleRefusal> {
        let mut refusal = BundleRefusal {
            cause: RefusalCause::Request,
            hardware_needed: 0,
            hardware_used: 0,
            hardware_limit: hardware_max,
            software_needed: 0,
            software_used: 0,
            software_budget,
        };
        if estimates.is_empty() || estimates.len() > 3 {
            return Err(refusal);
        }
        let hardware_needed = estimates
            .iter()
            .filter(|estimate| estimate.hardware_slot)
            .count();
        let software_needed = estimates
            .iter()
            .try_fold(0_usize, |sum, estimate| {
                sum.checked_add(estimate.cpu_threads)
            })
            .ok_or(refusal)?;
        refusal.hardware_needed = hardware_needed;
        refusal.software_needed = software_needed;
        if (estimates.len() > 1 || priority == Priority::Companion)
            && software_needed > software_budget
        {
            return Err(refusal);
        }
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        refusal.hardware_used = permits.hardware_used();
        refusal.software_used = permits.software_used();
        let refuse = |cause| Err(BundleRefusal { cause, ..refusal });
        #[cfg(target_os = "linux")]
        if permits.blocks_playback_trial(priority == Priority::Live) {
            return refuse(RefusalCause::PlaybackTrial);
        }
        if permits.family_blocked(None) {
            return refuse(RefusalCause::Family);
        }
        permits.prune();
        let claim = claim.filter(|token| {
            !matches!(priority, Priority::Background | Priority::Companion)
                && permits.holds_reservation(*token)
        });
        match priority {
            Priority::Live if permits.preempting_background_active() => {
                return refuse(RefusalCause::BackgroundYielding)
            }
            Priority::Background
                if permits.background_blocked()
                    || (software_needed > 0 && permits.excludes_other_background()) =>
            {
                return refuse(RefusalCause::Turn)
            }
            Priority::Companion if permits.companion_blocked() => {
                return refuse(RefusalCause::Turn)
            }
            Priority::Speculative
                if (permits.live_waiting > 0 && claim.is_none())
                    || permits.preempting_background_active() =>
            {
                return refuse(RefusalCause::Turn);
            }
            _ => {}
        }
        // Both resources are judged, so a refusal names each one that is short.
        let hardware_used = permits.hardware_used_except(claim);
        let software_used = permits.software_used_except(claim);
        let exceeds = |used: usize, needed: usize, limit: usize| {
            used.checked_add(needed).is_none_or(|total| total > limit)
        };
        let hardware = hardware_needed > 0 && exceeds(hardware_used, hardware_needed, hardware_max);
        let software = software_needed > 0
            && (software_used > 0 || estimates.len() > 1)
            && exceeds(software_used, software_needed, software_budget);
        if hardware || software {
            return Err(BundleRefusal {
                cause: RefusalCause::Capacity { hardware, software },
                hardware_used,
                software_used,
                ..refusal
            });
        }
        if let Some(token) = claim {
            permits
                .reservations
                .retain(|reservation| reservation.token != token);
        }
        // All refusals precede the first counter mutation. Another start sees
        // either the whole group or none of it, including mixed CPU/GPU roles.
        for estimate in estimates {
            if estimate.hardware_slot {
                permits.take_hardware(priority);
                permits.displace_yielding(hardware_max);
            }
            if estimate.cpu_threads > 0 {
                permits.take_software(priority, estimate.cpu_threads);
            }
        }
        drop(permits);
        Ok(estimates
            .iter()
            .map(|estimate| TranscodePermit {
                hardware: estimate.hardware_slot.then(|| HwSlot {
                    permits: Arc::clone(&self.permits),
                    owner: priority.into(),
                    family: AtomicU64::new(0),
                }),
                software: (estimate.cpu_threads > 0).then(|| SwPermit {
                    permits: Arc::clone(&self.permits),
                    owner: priority.into(),
                    weight: estimate.cpu_threads,
                    family: AtomicU64::new(0),
                    headroom: false,
                }),
                exclusive: None,
            })
            .collect())
    }

    /// Admit one logical continuous presentation, adopting its retained roles.
    /// An oversized family may exclusively own an idle pool, just as one
    /// oversized producer may. Its original ceiling and identity survive
    /// controlled-video releases through the retained audio/worker guards.
    pub fn try_admit_family(
        &self,
        hardware_max: usize,
        software_budget: usize,
        estimates: &[TranscodeResourceEstimate],
        retained: &[Option<RetainedTranscodePermit<'_>>],
        priority: Priority,
    ) -> Option<(u64, Vec<TranscodePermit>)> {
        self.try_admit_family_with_ceiling(
            hardware_max,
            software_budget,
            estimates,
            &[],
            retained,
            priority,
        )
    }

    /// [`Self::try_admit_family`] for a presentation whose `deferred` roles
    /// belong to its shape but are admitted later (a v2 controlled family's
    /// bootstrap companion). A deferred role reserves ceiling, not threads:
    /// when this call creates the family, the deferred estimates join its
    /// `cpu_limit`/`hardware_limit` and its exclusivity decision, while only
    /// the held `estimates` are charged. The later admission of that role is
    /// then growth within the original ceiling. An existing family keeps the
    /// ceiling it was created with.
    pub fn try_admit_family_with_ceiling(
        &self,
        hardware_max: usize,
        software_budget: usize,
        estimates: &[TranscodeResourceEstimate],
        deferred: &[TranscodeResourceEstimate],
        retained: &[Option<RetainedTranscodePermit<'_>>],
        priority: Priority,
    ) -> Option<(u64, Vec<TranscodePermit>)> {
        let admitted = self.admit_family_once(
            hardware_max,
            software_budget,
            estimates,
            deferred,
            retained,
            priority,
        );
        if admitted.is_none() {
            self.note_refusal(priority);
        }
        admitted
    }

    fn admit_family_once(
        &self,
        hardware_max: usize,
        software_budget: usize,
        estimates: &[TranscodeResourceEstimate],
        deferred: &[TranscodeResourceEstimate],
        retained: &[Option<RetainedTranscodePermit<'_>>],
        priority: Priority,
    ) -> Option<(u64, Vec<TranscodePermit>)> {
        if estimates.is_empty()
            || estimates.len() != retained.len()
            || estimates
                .iter()
                .chain(deferred)
                .any(|estimate| !estimate.hardware_slot && estimate.cpu_threads == 0)
            || matches!(priority, Priority::Background | Priority::Companion)
        {
            return None;
        }
        let requested_cpu = estimates.iter().try_fold(0_usize, |sum, estimate| {
            sum.checked_add(estimate.cpu_threads)
        })?;
        let requested_hardware = estimates.iter().filter(|e| e.hardware_slot).count();
        let ceiling_cpu = deferred.iter().try_fold(requested_cpu, |sum, estimate| {
            sum.checked_add(estimate.cpu_threads)
        })?;
        let ceiling_hardware =
            requested_hardware + deferred.iter().filter(|e| e.hardware_slot).count();
        if requested_cpu == 0 && requested_hardware == 0 {
            return None;
        }
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(target_os = "linux")]
        if permits.blocks_playback_trial(priority == Priority::Live) {
            return None;
        }
        permits.prune();
        // A family fits beside companion work; see `Priority::Companion`.
        if permits.preempting_background_active() {
            return None;
        }
        let mut family_id = None;
        let mut adopted_cpu = 0_usize;
        let mut adopted_hardware = 0_usize;
        let mut adopted_guards = 0_usize;
        let mut missing_cpu = 0_usize;
        let mut missing_hardware = 0_usize;
        let mut seen_hardware = Vec::new();
        let mut seen_software = Vec::new();
        for (estimate, existing) in estimates.iter().zip(retained) {
            let Some(existing) = existing else {
                missing_cpu = missing_cpu.checked_add(estimate.cpu_threads)?;
                missing_hardware += usize::from(estimate.hardware_slot);
                continue;
            };
            if existing.hardware.is_some() != estimate.hardware_slot
                || existing.software.map_or(0, |permit| permit.weight) != estimate.cpu_threads
            {
                return None;
            }
            if let Some(hardware) = existing.hardware {
                if !Arc::ptr_eq(&self.permits, &hardware.permits)
                    || hardware.owner != PermitOwner::Live
                    || seen_hardware.contains(&(hardware as *const HwSlot))
                {
                    return None;
                }
                seen_hardware.push(hardware as *const HwSlot);
            }
            if let Some(software) = existing.software {
                if !Arc::ptr_eq(&self.permits, &software.permits)
                    || software.owner != PermitOwner::Live
                    || seen_software.contains(&(software as *const SwPermit))
                {
                    return None;
                }
                seen_software.push(software as *const SwPermit);
            }
            let hardware_family = existing.hardware.and_then(HwSlot::family_id);
            let software_family = existing.software.and_then(SwPermit::family_id);
            if existing.hardware.is_some()
                && existing.software.is_some()
                && hardware_family != software_family
            {
                return None;
            }
            if let Some(id) = hardware_family.or(software_family) {
                if family_id.is_some_and(|family| family != id) {
                    return None;
                }
                family_id = Some(id);
            } else {
                adopted_cpu = adopted_cpu.checked_add(estimate.cpu_threads)?;
                adopted_hardware += usize::from(estimate.hardware_slot);
                adopted_guards += usize::from(existing.hardware.is_some())
                    + usize::from(existing.software.is_some());
            }
        }
        if permits.family_blocked(family_id) {
            return None;
        }
        let existing_family = match family_id {
            Some(id) => Some(permits.families.get(&id)?),
            None => None,
        };
        // A waiting viewer cannot claim an incumbent's exclusive allowance
        // until that whole family is reaped. Its controlled video therefore
        // renews within the original ceiling despite that waiter: blocking
        // both sides would stall the incumbent without helping the queue.
        // Initial preparation and ordinary-size families still yield priority.
        if priority == Priority::Speculative
            && permits.live_waiting > 0
            && !existing_family.is_some_and(|family| family.exclusive)
        {
            return None;
        }
        let family_cpu = existing_family
            .map_or(0, |family| family.cpu_used)
            .checked_add(adopted_cpu)?
            .checked_add(missing_cpu)?;
        let family_hardware = existing_family
            .map_or(0, |family| family.hardware_used)
            .checked_add(adopted_hardware)?
            .checked_add(missing_hardware)?;
        if existing_family.is_some_and(|family| {
            family.exclusive
                && (family_cpu > family.cpu_limit || family_hardware > family.hardware_limit)
        }) {
            return None;
        }
        let total_cpu = permits.software_used().checked_add(missing_cpu)?;
        let total_hardware = permits.hardware_used().checked_add(missing_hardware)?;
        if total_hardware > hardware_max {
            return None;
        }
        // Shared AAC connects distinct ordinary presentations. They may add
        // roles under the global bounds, but cannot turn that shared credit
        // into a new idle-pool exception when the budget is insufficient.
        // A new family decides exclusivity on its whole shape, deferred roles
        // included, so a deferred role's later admission meets the same rule.
        let exclusive = match existing_family {
            Some(family) => family.exclusive,
            None => ceiling_cpu > software_budget,
        };
        if (exclusive && (total_cpu != family_cpu || total_hardware != family_hardware))
            || (!exclusive && total_cpu > software_budget)
        {
            return None;
        }
        let id = if let Some(id) = family_id {
            id
        } else {
            let id = permits.next_family.checked_add(1)?;
            permits.next_family = id;
            permits.families.insert(
                id,
                FamilyUsage {
                    cpu_limit: ceiling_cpu,
                    hardware_limit: ceiling_hardware,
                    ..FamilyUsage::default()
                },
            );
            id
        };
        // No counters or membership are changed until all policy checks pass.
        let family = permits.families.get_mut(&id).expect("admitted family");
        family.cpu_used = family_cpu;
        family.hardware_used = family_hardware;
        family.exclusive = exclusive;
        if !exclusive {
            family.cpu_limit = family.cpu_limit.max(family_cpu);
            family.hardware_limit = family.hardware_limit.max(family_hardware);
        }
        family.guards += adopted_guards;
        for existing in retained.iter().flatten() {
            if let Some(hardware) = existing.hardware {
                hardware.family.store(id, Ordering::Release);
            }
            if let Some(software) = existing.software {
                software.family.store(id, Ordering::Release);
            }
        }
        if missing_hardware > 0 {
            // Every check has passed and the grants below cannot fail.
            permits.displace_yielding_if_over(hardware_max, missing_hardware);
        }
        let mut admitted = Vec::new();
        for (estimate, existing) in estimates.iter().zip(retained) {
            if existing.is_some() {
                continue;
            }
            let hardware = estimate.hardware_slot.then(|| {
                permits.hardware_live += 1;
                permits
                    .families
                    .get_mut(&id)
                    .expect("admitted family")
                    .guards += 1;
                HwSlot {
                    permits: Arc::clone(&self.permits),
                    owner: PermitOwner::Live,
                    family: AtomicU64::new(id),
                }
            });
            let software = (estimate.cpu_threads > 0).then(|| {
                permits.software_live_permits += 1;
                permits.software_live_used += estimate.cpu_threads;
                permits
                    .families
                    .get_mut(&id)
                    .expect("admitted family")
                    .guards += 1;
                SwPermit {
                    permits: Arc::clone(&self.permits),
                    owner: PermitOwner::Live,
                    weight: estimate.cpu_threads,
                    family: AtomicU64::new(id),
                    headroom: false,
                }
            });
            admitted.push(TranscodePermit {
                hardware,
                software,
                exclusive: None,
            });
        }
        Some((id, admitted))
    }

    /// Announce that a live start is queuing. Hold the guard for as long as the
    /// wait lasts; drop it the moment the start has a slot or has given up.
    #[cfg(any(test, feature = "test-support"))]
    pub fn wait_for_slot(&self) -> LiveWait {
        let mut waiting = self.queue_for_slot(demand_purpose::TEST);
        waiting.mark_capacity_blocked();
        waiting
    }

    /// Register fairness before the first attempt without claiming blocked
    /// capacity. The wait is owned by the playback the current task is scoped
    /// to (see [`scope_demand_owner`]); anonymous otherwise.
    pub fn queue_for_slot(&self, purpose: &'static str) -> LiveWait {
        self.queue_for_slot_as(LiveDemand::current(purpose))
    }

    /// [`Self::queue_for_slot`] for a call site that knows whom it serves.
    pub fn queue_for_slot_as(&self, demand: LiveDemand) -> LiveWait {
        LiveWait::register(&self.permits, demand)
    }

    /// Is a live start queuing right now?
    ///
    /// Background work asks this on a short interval and, when the answer is
    /// yes, checkpoints and terminates. It is the termination signal; durable
    /// ownership after the handoff lives on the returned encoder permit.
    pub fn live_is_waiting(&self) -> bool {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .live_waiting
            > 0
    }

    /// Is any live wait, whoever it serves, blocked on capacity?
    pub fn live_capacity_is_waiting(&self) -> bool {
        !self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .capacity_blocked
            .is_empty()
    }

    /// How many live waits have ever registered here.
    #[cfg(any(test, feature = "test-support"))]
    pub fn live_waits_registered(&self) -> u64 {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_live_wait
    }

    /// The first capacity-blocked live wait that is not `playback_id`'s own.
    ///
    /// Only failed resource admission may preempt a prepared successor, and
    /// only another playback's (or an anonymous) failed admission: a viewer's
    /// own blocked demand is the switch it asked for, not a competitor for it.
    pub fn live_capacity_waiting_excluding(&self, playback_id: &str) -> Option<LiveDemand> {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .capacity_blocked
            .iter()
            .find(|blocked| !blocked.demand.owner.is_playback(playback_id))
            .map(|blocked| blocked.demand.clone())
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        test,
        feature = "test-support"
    ))]
    pub fn pause_background_for_upgrade(&self) -> BackgroundPause {
        let read = {
            let mut permits = self
                .permits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            permits.background_pauses += 1;
            permits.disposable_background.upgrade()
        };
        if let Some(read) = read {
            read.cancel.cancel();
        }
        BackgroundPause {
            permits: Arc::clone(&self.permits),
        }
    }

    pub fn background_paused(&self) -> bool {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .background_paused()
    }

    /// Whether an admitted background worker must yield to an upgrade or
    /// foreground demand. Its own background reservation is not competing work.
    pub fn background_must_yield(&self) -> bool {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .background_blocked()
    }

    /// Does background work still own an encoder permit?
    ///
    /// Live admission uses this to distinguish a producer that has not yet
    /// honored preemption from ordinary configured-cap pressure. The former
    /// must not be bypassed by falling across to the other pool.
    pub fn background_is_active(&self) -> bool {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .background_active()
    }

    /// Whether a stream was refused capacity within `window` while companion
    /// work held some. Work nobody waits for leaves on it and stays away.
    pub fn refused_beside_companion_within(&self, window: std::time::Duration) -> bool {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .refused_beside_companion
            .is_some_and(|at| at.elapsed() < window)
    }

    fn note_refusal(&self, priority: Priority) {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .note_refusal(priority);
    }

    /// Does background work hold a permit a live start would have to wait
    /// out? Companion work does not count: it runs beside a live start that
    /// fits and yields to one that waits.
    pub fn preempting_background_is_active(&self) -> bool {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .preempting_background_active()
    }

    /// Hold `estimate` of capacity for one handoff claimant for `ttl`. Taken
    /// while the yielding predecessor still owns its permit, so the pool is
    /// briefly over-counted rather than ever briefly open.
    pub fn reserve_for_handoff(
        &self,
        estimate: &TranscodeResourceEstimate,
        ttl: std::time::Duration,
    ) -> u64 {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(target_os = "linux")]
        permits.blocks_playback_trial(true);
        permits.prune();
        permits.next_reservation += 1;
        let token = permits.next_reservation;
        permits.reservations.push(Reservation {
            token,
            hardware: estimate.hardware_slot,
            cpu_threads: estimate.cpu_threads,
            expires: std::time::Instant::now() + ttl,
        });
        token
    }

    /// Give up an unclaimed reservation early (its claimant went away).
    pub fn release_reservation(&self, token: u64) {
        self.permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reservations
            .retain(|reservation| reservation.token != token);
    }

    /// One consistent view of the shared pools, for attributing a refusal.
    pub fn snapshot(&self) -> PoolSnapshot {
        let permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        PoolSnapshot {
            hardware_used: permits.hardware_used(),
            software_used: permits.software_used(),
            live_waiting: permits.live_waiting,
            background_active: permits.background_active(),
            preempting_background_active: permits.preempting_background_active(),
            reservations: permits.live_reservations(None).count(),
            helper_headroom: permits.software_helper_headroom,
            yielding: permits.yielding.len(),
        }
    }

    /// Would a speculative request for `wanted` be granted if a permit sized
    /// `released` were returned first?
    ///
    /// Asked before a prepared successor asks its own viewer's predecessor to
    /// give its permit back, so that a predecessor is never terminated for a
    /// successor that still could not start: the same speculative rules as
    /// [`Self::try_admit_bundle`], including never crossing a live waiter or
    /// background ownership, evaluated under the same single lock.
    pub fn speculative_fits_after_release(
        &self,
        hardware_max: usize,
        software_budget: usize,
        wanted: &TranscodeResourceEstimate,
        released: &TranscodeResourceEstimate,
    ) -> bool {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if permits.speculative_blocked() {
            return false;
        }
        let fits = fits_after_release(&permits, hardware_max, software_budget, wanted, released);
        if !fits {
            permits.note_refusal(Priority::Speculative);
        }
        fits
    }

    /// Would a queued live start for `wanted` be granted if a permit sized
    /// `released` were returned first?
    ///
    /// The capacity half of [`Self::speculative_fits_after_release`] without
    /// its priority guards: the one asking on the waiter's behalf is deciding
    /// whether to give its own permit to that waiter, and background work
    /// already yields to it. A holder that would release a permit nobody
    /// queued can use is spending a restart for nothing.
    pub fn live_fits_after_release(
        &self,
        hardware_max: usize,
        software_budget: usize,
        wanted: &TranscodeResourceEstimate,
        released: &TranscodeResourceEstimate,
    ) -> bool {
        let permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        fits_after_release(&permits, hardware_max, software_budget, wanted, released)
    }

    /// Take a live hardware slot within the cap while background work still
    /// owns a pool — the one rule [`Self::try_acquire`] enforces for a live
    /// caller that this method lifts. Everything else holds: background slots
    /// still count toward `max`, and the slot taken is a live permit, so from
    /// this instant every background holder is `background_blocked` and stops
    /// at its next yield check.
    ///
    /// For the waiter whose cooperative window has expired. A background
    /// holder that has not yielded in that long is not a busy encoder about to
    /// finish, it is a worker stuck in a phase that never looks at the pool;
    /// refusing the viewer on its behalf turns a background defect into a
    /// foreground outage, which is exactly backwards.
    pub fn try_acquire_over_background(&self, max: usize) -> Option<HwSlot> {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(target_os = "linux")]
        if permits.blocks_playback_trial(true) {
            return None;
        }
        if permits.family_blocked(None) {
            return None;
        }
        if permits.hardware_used() >= max {
            return None;
        }
        permits.hardware_live += 1;
        permits.displace_yielding(max);
        drop(permits);
        Some(HwSlot {
            permits: Arc::clone(&self.permits),
            owner: PermitOwner::Live,
            family: AtomicU64::new(0),
        })
    }

    /// Decide what a live start gets once background ownership has outlived
    /// the cooperative window: the same hardware-or-software decision as
    /// [`Self::admit_with_priority`], with the background rule lifted. Never
    /// answers `WaitingForBackground`. Software here means the caller takes
    /// the CPU through `SwPool::take_over_background`, which discounts the
    /// stuck background reservation and nothing else.
    pub fn admit_over_background(&self, max: usize, work: Workload<'_>) -> Admission {
        if let Some(slot) = self.try_acquire_over_background(max) {
            return Admission::Hardware(slot);
        }
        self.software_decision(max, work)
    }

    /// Take a slot if one is free. Capacity and owner change under the same
    /// mutex, which makes two racing starts unable to both succeed on the last
    /// slot and closes the waiter-registration/background-acquisition race.
    ///
    /// Background callers are refused while a live start is queuing or any
    /// live permit remains. Live callers wait while background owns either
    /// pool, even if this hardware counter has numerical headroom.
    pub fn try_acquire(&self, max: usize, priority: Priority) -> Option<HwSlot> {
        let slot = self.acquire_once(max, priority);
        if slot.is_none() {
            self.note_refusal(priority);
        }
        slot
    }

    fn acquire_once(&self, max: usize, priority: Priority) -> Option<HwSlot> {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(target_os = "linux")]
        if permits.blocks_playback_trial(priority == Priority::Live) {
            return None;
        }
        if permits.family_blocked(None) {
            return None;
        }
        match priority {
            Priority::Live if permits.preempting_background_active() => return None,
            Priority::Background if permits.background_blocked() => {
                return None;
            }
            Priority::Companion if permits.companion_blocked() => return None,
            Priority::Speculative if permits.speculative_blocked() => return None,
            _ => {}
        }
        if permits.hardware_used() >= max {
            return None;
        }
        permits.take_hardware(priority);
        permits.displace_yielding(max);
        drop(permits);
        Some(HwSlot {
            permits: Arc::clone(&self.permits),
            owner: priority.into(),
            family: AtomicU64::new(0),
        })
    }

    /// Record what a running session actually achieved, so the next admission
    /// decision is about this hardware rather than about an assumption.
    ///
    /// Weighted toward history: one slow stretch on a variable-bitrate film
    /// should bend the number, not decide it.
    pub fn record(&self, class: &str, speed: f64) {
        if !speed.is_finite() || speed <= 0.0 {
            return;
        }
        let mut m = self.measured.lock().expect("admissions mutex");
        let next = match m.get(class) {
            Some(prev) => prev * 0.7 + speed * 0.3,
            None => speed,
        };
        m.insert(class.to_owned(), next);
    }

    fn measured(&self, class: &str) -> Option<f64> {
        self.measured
            .lock()
            .expect("admissions mutex")
            .get(class)
            .copied()
    }

    /// Latest smoothed throughput for one exact workload/encoder class.
    pub fn recent_speed(&self, class: &str) -> Option<f64> {
        self.measured(class)
    }

    /// Decide what a live start that wanted hardware actually gets.
    #[cfg(any(test, feature = "test-support"))]
    pub fn admit(&self, max: usize, work: Workload<'_>) -> Admission {
        self.admit_with_priority(max, work, Priority::Live)
    }

    /// Decide what a start gets without changing the workload policy. A
    /// speculative caller uses the same measured fallback rules, but its
    /// capacity claim cannot queue ahead of foreground playback.
    pub fn admit_with_priority(
        &self,
        max: usize,
        work: Workload<'_>,
        priority: Priority,
    ) -> Admission {
        if let Some(slot) = self.try_acquire(max, priority) {
            return Admission::Hardware(slot);
        }
        // `try_acquire` performs the authoritative owner check together with
        // its capacity transition. Re-observe only to classify the refusal;
        // in production the caller's LiveWait prevents a producer from
        // appearing in this interval, while a producer that just released is
        // safe to follow into the ordinary software decision.
        if self.background_is_active() {
            return Admission::WaitingForBackground;
        }
        self.software_decision(max, work)
    }

    /// Hardware is full: run in software, or say why not. Shared by the
    /// ordinary decision and the over-background one so the two can never
    /// disagree about what software can carry.
    fn software_decision(&self, max: usize, work: Workload<'_>) -> Admission {
        match self.measured(&work.software_class()) {
            Some(speed) if speed >= SOFTWARE_SAFE_SPEED => Admission::Software,
            Some(speed) => Admission::Refused(format!(
                "all {max} hardware transcode slots are in use, and this server has \
                 measured this kind of stream at {speed:.2}x in software — it would \
                 stall. Try again in a moment."
            )),
            // Nothing measured yet. Guess from the shape, and guess the way
            // that doesn't strand somebody on a gray screen: §2.9 measured 4K
            // and HDR sub-realtime in software on this class of hardware, and
            // an optimistic guess there costs a viewer their whole session.
            None if work.hopeless_in_software() => Admission::Refused(format!(
                "all {max} hardware transcode slots are in use, and software cannot \
                 keep up with this stream. Try again in a moment."
            )),
            None => Admission::Software,
        }
    }
}

pub fn benchmark_thread_budgets() -> [usize; 3] {
    [
        Workload {
            source_height: 1080,
            codec: "h264",
            hdr: None,
            target_height: 720,
        },
        Workload {
            source_height: 2160,
            codec: "hevc",
            hdr: None,
            target_height: 1080,
        },
        Workload {
            source_height: 2160,
            codec: "hevc",
            hdr: Some("hdr10"),
            target_height: 1080,
        },
    ]
    .map(|workload| workload.software_threads())
}

/// Reserve the largest actual production workload's software budget while
/// each case still uses its own matching production thread count.
pub fn benchmark_threads() -> usize {
    benchmark_thread_budgets().into_iter().max().unwrap_or(1)
}

/// The shape of one transcode, for admission purposes.
///
/// Three fields of the source and one of the output, because that is the whole
/// of what decides whether software can keep up — and taking them explicitly
/// rather than a whole `MediaFile` keeps the decision testable without
/// inventing a file.
#[derive(Debug, Clone, Copy)]
pub struct Workload<'a> {
    pub source_height: i64,
    pub codec: &'a str,
    pub hdr: Option<&'a str>,
    pub target_height: i64,
}

impl<'a> Workload<'a> {
    pub fn of(file: &'a MediaFile, target_height: i64) -> Workload<'a> {
        Workload {
            source_height: file.height.unwrap_or(0),
            codec: file.video_codec.as_deref().unwrap_or("?"),
            hdr: file.hdr.as_deref(),
            target_height,
        }
    }

    /// The bucket this session's speed is remembered under, on `encoder`.
    ///
    /// Two things are deliberately in the key.
    ///
    /// The *source's* resolution and HDR, not the output's: the decode and the
    /// tone-map both happen at source resolution however small the output is,
    /// so bucketing by target height alone is what makes a 4K HDR source look
    /// admissible as long as you ask for 480p — and then stall.
    ///
    /// And the encoder, because the question admission asks is specifically
    /// "how fast is this work *in software*". A QSV session at 6x says nothing
    /// about that. Sharing a bucket would have the hardware vouch for the
    /// software, which is precisely the stall this exists to prevent.
    pub fn class(&self, encoder: &str) -> String {
        let src = match self.source_height {
            h if h >= 2160 => "4k",
            h if h >= 1080 => "1080",
            h if h >= 720 => "720",
            _ => "sd",
        };
        let hdr = self.hdr.unwrap_or("sdr");
        format!(
            "{src}:{}:{hdr}->{}@{encoder}",
            self.codec, self.target_height
        )
    }

    /// The bucket that answers the admission question.
    /// The bucket for a software decode feeding a hardware encoder.
    ///
    /// Neither existing bucket fits: it is far slower than all-hardware and
    /// usually faster than all-software, so filing it under either poisons that
    /// bucket's measured speed for the work actually in it — and the
    /// measurement is what admits the next session.
    pub fn mixed_class(&self, encoder: &str) -> String {
        format!("{}+swdecode", self.class(encoder))
    }

    pub fn software_class(&self) -> String {
        self.class(SOFTWARE)
    }

    /// Has software any realistic chance here, on a node that has not measured
    /// itself yet?
    fn hopeless_in_software(&self) -> bool {
        let heavy_codec = matches!(self.codec, "hevc" | "h265" | "hevc10" | "av1" | "vvc");
        // 4K of anything, or HDR in a codec that costs to decode. §2.9's
        // corpus put both under realtime on exactly this class of hardware.
        self.source_height >= 2160 || (heavy_codec && self.hdr.is_some())
    }

    /// The x264 thread budget for this shape of work — and, identically, its
    /// weight in the software pool. One number on purpose: what a session is
    /// allowed to spend is exactly what it reserves, so the pool's arithmetic
    /// and the encoder's `-threads` cannot drift apart.
    ///
    /// The encode scales with the *output*, which sets the base; the decode
    /// (and any tone-map) happen at *source* resolution however small the
    /// output is, which is the 4K surcharge — the same asymmetry
    /// [`Workload::class`] encodes for admission speed.
    pub fn software_threads(&self) -> usize {
        let base = match self.target_height {
            h if h <= 480 => 2,
            h if h <= 720 => 3,
            h if h <= 1080 => 4,
            _ => 6,
        };
        if self.source_height >= 2160 {
            base + 2
        } else {
            base
        }
    }
}

/// Threads the software pool may hand out at once on this machine: every
/// core but one. The reserved core is everything that is not a video
/// encoder — the daemon itself, audio transcodes, the copy segmenter, the
/// OS. Floor of two, because a budget of one on a tiny box would refuse work
/// the empty-pool exception exists to admit anyway.
///
/// Passed into [`Admissions::try_admit_software`] by the caller rather than
/// read here, exactly like the hardware cap: the tests hand in fixed numbers
/// so the suite is not an assertion about the build machine's core count.
pub fn software_budget() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .saturating_sub(1)
        .max(2)
}

/// The memory a node's verified copies may hold, as one more dimension of
/// admission.
///
/// A verified copy holds its FFmpeg child's output in plurxd's heap until
/// each canonical fragment pairs with its companion and the pair is
/// verified, so a copy's peak heap is a property of the source: its keyframe
/// spans, its bitrate. Each copy (a viewer's range or an Analysis gap fill)
/// charges its own bound here before its child starts and returns it when
/// its observed mux is dropped, however the copy ends. FFmpeg children's own
/// memory is not counted.
///
/// The budget governs admission. Arrivals are served in arrival order
/// within their priority, every live waiter (a viewer's copy) before any
/// background one (an Analysis gap fill), so a stream of small copies cannot
/// starve a large one. An empty pool always grants, whatever the charge, so
/// the budget never bans a source. A live arrival that does not fit by its
/// start deadline is answered busy, which the receiver retries.
///
/// Once admitted, a copy's charge follows what it actually holds
/// ([`CopyMemoryPermit::resize`]): it grows as larger fragments arrive and
/// shrinks back after every cut. A live copy's growth is always granted,
/// past the budget if it must be: a paused copy could free memory only by
/// reading more, so a viewer would stall behind another copy's steady hold.
/// Background growth waits (backpressure) behind every live waiter, unless
/// it is the pool's only holder. Growth of either kind waits while the
/// node's total would pass its own memory (`ceiling`), which other copies'
/// ending relieves; only a copy over the ceiling even alone is too large for
/// this node.
#[derive(Debug)]
pub struct CopyMemoryPool {
    state: Mutex<CopyMemoryState>,
    changed: tokio::sync::Notify,
    ceiling: u64,
}

#[derive(Debug)]
struct CopyMemoryState {
    budget: u64,
    used: u64,
    next_ticket: u64,
    waiting: std::collections::VecDeque<(u64, CopyPriority)>,
    /// Background copies waiting to grow, oldest first; they go before
    /// background arrivals.
    growers: std::collections::VecDeque<u64>,
    /// Permits alive.
    holders: usize,
}

/// Why a copy memory charge was not granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyMemoryRefusal {
    /// The budget is held by other copies until the deadline: busy.
    Busy,
    /// More than this node's memory: the copy cannot run here at all.
    OverCeiling,
}

/// Who a copy memory charge serves; see [`CopyMemoryPool`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyPriority {
    /// A viewer's copy.
    Live,
    /// Analysis work.
    Background,
}

impl CopyMemoryState {
    fn live_waiting(&self) -> bool {
        self.waiting
            .iter()
            .any(|(_, priority)| *priority == CopyPriority::Live)
    }
    /// The waiter served next: the first live one, else the first.
    fn next(&self) -> Option<u64> {
        self.waiting
            .iter()
            .find(|(_, priority)| *priority == CopyPriority::Live)
            .or_else(|| self.waiting.front())
            .map(|(ticket, _)| *ticket)
    }
}

/// One copy's charge against [`CopyMemoryPool`]; returned when dropped.
#[derive(Debug)]
pub struct CopyMemoryPermit {
    pool: Arc<CopyMemoryPool>,
    id: u64,
    bytes: std::sync::atomic::AtomicU64,
    /// The most this permit has been charged; shared, so a copy's peak can
    /// be read after the permit itself is gone.
    peak: Arc<std::sync::atomic::AtomicU64>,
    priority: CopyPriority,
}

/// A background copy waiting to grow, in arrival order; it leaves the line
/// when it grows or its wait is abandoned.
struct CopyMemoryGrower<'a> {
    pool: &'a CopyMemoryPool,
    id: u64,
}

impl Drop for CopyMemoryGrower<'_> {
    fn drop(&mut self) {
        self.pool.lock().growers.retain(|grower| *grower != self.id);
        self.pool.changed.notify_waiters();
    }
}

impl CopyMemoryPermit {
    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::SeqCst)
    }

    /// The peak figure, which outlives the permit.
    pub fn peak_handle(&self) -> Arc<std::sync::atomic::AtomicU64> {
        Arc::clone(&self.peak)
    }

    /// The node's own memory: no copy may ever be charged more.
    pub fn ceiling(&self) -> u64 {
        self.pool.ceiling
    }

    /// Follow the copy's hold to `to` bytes. Shrinking returns the
    /// difference at once.
    ///
    /// A copy that could not be held on this node even alone (`to` above
    /// the node's memory) is refused: it is too large for this node. Short
    /// of that, growth waits only while the node as a whole cannot take it
    /// (the total across copies would pass its memory), which other copies'
    /// ending relieves. Within the node:
    ///
    /// - a live copy's growth is granted at once, even past the budget;
    /// - a background copy's growth waits in arrival order among growers,
    ///   until it is the only holder, or every holder is a background copy
    ///   waiting to grow (a copy frees memory only by reading more, so the
    ///   oldest grower goes and two gap fills cannot wait on each other
    ///   forever), or it fits the budget with no viewer waiting.
    pub async fn resize(&self, to: u64) -> Result<(), CopyMemoryRefusal> {
        if to > self.pool.ceiling {
            return Err(CopyMemoryRefusal::OverCeiling);
        }
        let mut grower = None;
        loop {
            let changed = self.pool.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut state = self.pool.lock();
                let held = self.bytes();
                if to <= held {
                    state.used = state.used.saturating_sub(held - to);
                    self.bytes.store(to, Ordering::SeqCst);
                    drop(state);
                    self.pool.changed.notify_waiters();
                    return Ok(());
                }
                let more = to - held;
                let node_has_room = state.used.saturating_add(more) <= self.pool.ceiling;
                let fits = state.used.saturating_add(more) <= state.budget;
                let alone = state.used <= held;
                let first = state.growers.front().is_none_or(|id| *id == self.id);
                let all_blocked = grower.is_some() && state.growers.len() >= state.holders;
                let granted = node_has_room
                    && match self.priority {
                        CopyPriority::Live => true,
                        CopyPriority::Background => {
                            first && (alone || all_blocked || (fits && !state.live_waiting()))
                        }
                    };
                if granted {
                    state.used = state.used.saturating_add(more);
                    self.bytes.store(to, Ordering::SeqCst);
                    self.peak.fetch_max(to, Ordering::SeqCst);
                    return Ok(());
                }
                if grower.is_none() && self.priority == CopyPriority::Background {
                    state.growers.push_back(self.id);
                    grower = Some(CopyMemoryGrower {
                        pool: &self.pool,
                        id: self.id,
                    });
                    drop(state);
                    // This copy may complete "every holder waits to grow":
                    // the oldest grower, and this one, judge again.
                    self.pool.changed.notify_waiters();
                    continue;
                }
            }
            changed.await;
        }
    }
}

impl Drop for CopyMemoryPermit {
    fn drop(&mut self) {
        {
            let mut state = self.pool.lock();
            state.used = state.used.saturating_sub(self.bytes());
            state.holders = state.holders.saturating_sub(1);
        }
        self.pool.changed.notify_waiters();
    }
}

/// A waiter's place in line, given up if its wait is abandoned.
struct CopyMemoryTicket<'a> {
    pool: &'a CopyMemoryPool,
    ticket: u64,
    granted: bool,
}

impl Drop for CopyMemoryTicket<'_> {
    fn drop(&mut self) {
        if self.granted {
            return;
        }
        self.pool
            .lock()
            .waiting
            .retain(|(waiting, _)| *waiting != self.ticket);
        self.pool.changed.notify_waiters();
    }
}

/// The copy memory budget when nothing is known about the node.
pub const DEFAULT_COPY_MEMORY_BUDGET: u64 = 1 << 30;

/// This node's copy memory budget and where it came from:
/// `PLURX_COPY_MEMORY_BUDGET`, a local per-node setting, else an eighth of
/// the node's memory (its container limit where it has one), else
/// [`DEFAULT_COPY_MEMORY_BUDGET`]. An override that does not parse is said so
/// and ignored.
pub fn copy_memory_budget() -> (u64, &'static str) {
    if let Ok(value) = std::env::var("PLURX_COPY_MEMORY_BUDGET") {
        match parse_bytes(&value) {
            Some(bytes) => return (bytes, "PLURX_COPY_MEMORY_BUDGET"),
            None => tracing::warn!(
                target: "plurxd::admission",
                value = %value,
                "PLURX_COPY_MEMORY_BUDGET is not a byte count (e.g. 2147483648, 2GiB, 512M); ignored"
            ),
        }
    }
    match plurx_core::resource_limits::node_memory_bytes() {
        Some(bytes) => (bytes / NODE_SHARE, "node_memory/8"),
        None => (DEFAULT_COPY_MEMORY_BUDGET, "default"),
    }
}

/// The share of a node's memory its copies are budgeted: one in eight.
const NODE_SHARE: u64 = 8;

/// What bounds every copy charge on this node: its memory, or, when that
/// cannot be read, the budget's own source scaled back by [`NODE_SHARE`],
/// never nothing.
fn node_ceiling(node_memory: Option<u64>, budget: u64) -> (u64, bool) {
    match node_memory {
        Some(bytes) => (bytes, true),
        None => (budget.saturating_mul(NODE_SHARE), false),
    }
}

/// A positive byte count: digits, optionally followed by a unit. `K`, `M`,
/// `G` and `T` (with or without `iB`) are binary; `KB`, `MB`, `GB` and `TB`
/// are decimal. Case and surrounding space do not matter.
fn parse_bytes(value: &str) -> Option<u64> {
    let value = value.trim();
    let digits = value
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len());
    let number = value[..digits].parse::<u64>().ok()?;
    let multiplier: u64 = match value[digits..].trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kib" => 1 << 10,
        "m" | "mib" => 1 << 20,
        "g" | "gib" => 1 << 30,
        "t" | "tib" => 1 << 40,
        "kb" => 1_000,
        "mb" => 1_000_000,
        "gb" => 1_000_000_000,
        "tb" => 1_000_000_000_000,
        _ => return None,
    };
    number.checked_mul(multiplier).filter(|bytes| *bytes > 0)
}

impl CopyMemoryPool {
    /// A pool of `budget` bytes on this node, whose own memory bounds every
    /// charge.
    pub fn new(budget: u64) -> Arc<Self> {
        Self::on_node(budget, plurx_core::resource_limits::node_memory_bytes())
    }

    /// A pool of `budget` bytes on a node of `node_memory` bytes, if known.
    fn on_node(budget: u64, node_memory: Option<u64>) -> Arc<Self> {
        let (ceiling, read) = node_ceiling(node_memory, budget);
        if !read {
            tracing::warn!(
                target: "plurxd::admission",
                ceiling_bytes = ceiling,
                "this node's memory cannot be read; copies are bounded by eight times the copy memory budget"
            );
        }
        // A budget above the node's own memory could never be held.
        Self::with_ceiling(budget.min(ceiling), ceiling)
    }

    pub fn with_ceiling(budget: u64, ceiling: u64) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(CopyMemoryState {
                budget,
                used: 0,
                next_ticket: 0,
                waiting: std::collections::VecDeque::new(),
                growers: std::collections::VecDeque::new(),
                holders: 0,
            }),
            changed: tokio::sync::Notify::new(),
            ceiling,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CopyMemoryState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Bytes charged now and the budget, for the operator surface.
    pub fn usage(&self) -> (u64, u64) {
        let state = self.lock();
        (state.used, state.budget)
    }

    /// Charge `bytes`, waiting in arrival order until they fit or
    /// `deadline` passes. [`CopyMemoryRefusal::Busy`] is the copy-capacity
    /// answer: the node is busy, and the copy may be asked for again. A
    /// charge above the node's own memory is refused at once.
    pub async fn acquire(
        self: &Arc<Self>,
        bytes: u64,
        priority: CopyPriority,
        deadline: tokio::time::Instant,
    ) -> Result<CopyMemoryPermit, CopyMemoryRefusal> {
        if bytes > self.ceiling {
            return Err(CopyMemoryRefusal::OverCeiling);
        }
        let mut ticket = {
            let mut state = self.lock();
            let ticket = state.next_ticket;
            state.next_ticket += 1;
            state.waiting.push_back((ticket, priority));
            CopyMemoryTicket {
                pool: self,
                ticket,
                granted: false,
            }
        };
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut state = self.lock();
                // A background arrival also waits behind background copies
                // already waiting to grow.
                let first = state.next() == Some(ticket.ticket)
                    && (priority == CopyPriority::Live || state.growers.is_empty());
                if first && (state.used == 0 || state.used.saturating_add(bytes) <= state.budget) {
                    state
                        .waiting
                        .retain(|(waiting, _)| *waiting != ticket.ticket);
                    state.used = state.used.saturating_add(bytes);
                    state.holders += 1;
                    ticket.granted = true;
                    drop(state);
                    // The next in line may fit too.
                    self.changed.notify_waiters();
                    return Ok(CopyMemoryPermit {
                        pool: Arc::clone(self),
                        id: ticket.ticket,
                        bytes: std::sync::atomic::AtomicU64::new(bytes),
                        peak: Arc::new(std::sync::atomic::AtomicU64::new(bytes)),
                        priority,
                    });
                }
            }
            if tokio::time::timeout_at(deadline, changed).await.is_err() {
                return Err(CopyMemoryRefusal::Busy);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_says_which_rule_or_resource_refused() {
        let refusal = |cause| BundleRefusal {
            cause,
            hardware_needed: 1,
            hardware_used: 2,
            hardware_limit: 2,
            software_needed: 5,
            software_used: 7,
            software_budget: 11,
        };
        for (cause, text) in [
            (
                RefusalCause::Request,
                "the request does not fit this server's limits",
            ),
            (
                RefusalCause::PlaybackTrial,
                "a playback trial is using this server alone",
            ),
            (
                RefusalCause::Family,
                "a playback larger than the CPU budget is running alone",
            ),
            (
                RefusalCause::BackgroundYielding,
                "background work has not made room yet",
            ),
            (RefusalCause::Turn, "other work goes first"),
            (
                RefusalCause::Capacity {
                    hardware: true,
                    software: true,
                },
                "2 of 2 GPU sessions are in use and 7 of 11 CPU threads are in use",
            ),
        ] {
            assert_eq!(refusal(cause).to_string(), text);
        }

        let threads = |cpu_threads| TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads,
            decoder_threads: None,
        };
        let pool = Admissions::new();
        let cause = |cpu, priority| {
            pool.admit_bundle_claiming(1, 4, &threads(cpu), priority, None)
                .expect_err("refused")
                .cause
        };
        assert_eq!(cause(5, Priority::Companion), RefusalCause::Request);
        let _background = pool
            .try_admit_bundle(1, 4, &threads(4), Priority::Background)
            .expect("idle pool");
        assert_eq!(
            cause(1, Priority::Background),
            RefusalCause::Capacity {
                hardware: false,
                software: true,
            }
        );
    }

    #[test]
    fn exclusive_background_keeps_other_background_out_until_released() {
        let admissions = Admissions::new();
        let one = TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads: 1,
            decoder_threads: None,
        };
        let mut maintenance = admissions
            .try_admit_bundle(1, 4, &one, Priority::Background)
            .expect("bounded maintenance");
        assert!(maintenance.hold_background_exclusively());
        assert!(admissions
            .try_admit_software(4, 1, Priority::Background)
            .is_none());
        assert!(admissions
            .try_admit_bundle(1, 4, &one, Priority::Background)
            .is_none());
        assert_eq!(admissions.software_in_use_for_live(4), 4);
        assert!(maintenance.holds_background_exclusively());
        let two = TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads: 2,
            decoder_threads: None,
        };
        let extension = admit_as_exclusive_holder(|| {
            admissions.try_admit_bundle(1, 4, &two, Priority::Background)
        })
        .expect("the holder's own step is not refused by its hold");
        assert!(
            admissions
                .try_admit_bundle(1, 4, &one, Priority::Background)
                .is_none(),
            "the exemption ends with the holder's admission"
        );
        drop(extension);
        let companion = admissions
            .try_admit_software(4, 1, Priority::Companion)
            .expect("bounded companion work still fits");
        assert!(admissions
            .try_admit_software(4, 1, Priority::Live)
            .is_none());
        drop(companion);
        drop(maintenance);
        assert_eq!(admissions.software_in_use_for_live(4), 0);
        assert!(admissions
            .try_admit_software(4, 1, Priority::Background)
            .is_some());
    }

    #[test]
    fn companion_capacity_is_excluded_from_competing_use_until_released() {
        let admissions = Admissions::new();
        let estimate = |cpu_threads| TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads,
            decoder_threads: None,
        };
        let maintenance = admissions
            .try_admit_bundle(1, 4, &estimate(1), Priority::Background)
            .expect("bounded maintenance");
        let companion = admissions
            .try_admit_bundle(1, 4, &estimate(2), Priority::Companion)
            .expect("companion fits beside it");
        assert_eq!(admissions.software_in_use(), 3);
        assert_eq!(admissions.in_use_beside_companions(), (0, 1));
        drop(companion);
        assert_eq!(admissions.in_use_beside_companions(), (0, 1));
        drop(maintenance);
        assert_eq!(admissions.in_use_beside_companions(), (0, 0));
        assert_eq!(admissions.software_in_use(), 0);
    }

    #[test]
    fn upgrade_pause_interrupts_background_work_and_reopens_on_drop() {
        let admissions = Admissions::new();
        let estimate = TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads: 1,
            decoder_threads: None,
        };
        let worker = admissions
            .try_admit_bundle(1, 4, &estimate, Priority::Background)
            .expect("admitted background work");
        let read = worker
            .register_disposable_background()
            .expect("disposable read");
        assert!(!read.cancel.is_cancelled());

        let pause = admissions.pause_background_for_upgrade();
        let overlapping_pause = admissions.pause_background_for_upgrade();
        assert!(read.cancel.is_cancelled());
        assert!(admissions.background_must_yield());
        assert!(admissions.snapshot().background_active);
        assert_eq!(admissions.snapshot().live_waiting, 0);
        drop(read);
        let late_read = worker
            .register_disposable_background()
            .expect("read registration races pause");
        assert!(late_read.cancel.is_cancelled());
        drop(late_read);
        drop(worker);
        assert!(!admissions.snapshot().background_active);

        drop(pause);
        assert!(admissions.try_acquire(1, Priority::Background).is_none());
        assert!(admissions
            .try_admit_software(4, 1, Priority::Background)
            .is_none());
        assert!(admissions
            .try_admit_bundle(1, 4, &estimate, Priority::Companion)
            .is_none());
        assert!(admissions.try_acquire(1, Priority::Live).is_some());

        drop(overlapping_pause);
        assert!(!admissions.background_must_yield());
        assert!(admissions
            .try_admit_bundle(1, 4, &estimate, Priority::Background)
            .is_some());
    }

    #[test]
    fn a_free_live_admission_preserves_preparation_without_losing_fairness() {
        let admissions = Admissions::new();
        let queued = admissions.queue_for_slot(demand_purpose::TEST);
        assert!(admissions.live_is_waiting());
        assert!(!admissions.live_capacity_is_waiting());
        // Background work still cannot jump the registered foreground start.
        assert!(admissions
            .try_admit_software(4, 1, Priority::Background)
            .is_none());
        let permit = admissions
            .try_admit_software(4, 1, Priority::Live)
            .expect("free live capacity");
        assert!(
            !admissions.live_capacity_is_waiting(),
            "a successful first fit must not cancel preparation"
        );
        drop(queued);
        assert!(!admissions.live_is_waiting());
        drop(permit);
    }

    #[test]
    fn blocked_live_capacity_preempts_until_grant_or_cancellation() {
        let admissions = Admissions::new();
        let held = admissions
            .try_admit_software(4, 4, Priority::Speculative)
            .expect("prepared capacity");
        let mut first = admissions.queue_for_slot(demand_purpose::TEST);
        assert!(admissions
            .try_admit_software(4, 1, Priority::Live)
            .is_none());
        first.mark_capacity_blocked();
        first.mark_capacity_blocked();
        let mut second = admissions.queue_for_slot(demand_purpose::TEST);
        assert!(admissions
            .try_admit_software(4, 1, Priority::Live)
            .is_none());
        second.mark_capacity_blocked();
        assert!(admissions.live_capacity_is_waiting());
        drop(first);
        assert!(
            admissions.live_capacity_is_waiting(),
            "cancelling one waiter must preserve the other"
        );
        drop(held);
        let granted = admissions
            .try_admit_software(4, 1, Priority::Live)
            .expect("released preparation admits real waiter");
        drop(second);
        assert!(!admissions.live_capacity_is_waiting());
        assert!(!admissions.live_is_waiting());
        drop(granted);
    }

    #[test]
    fn a_blocked_wait_is_invisible_only_to_its_own_playback() {
        let admissions = Admissions::new();
        let held = admissions
            .try_admit_software(4, 4, Priority::Speculative)
            .expect("prepared capacity");
        let mut owned = admissions.queue_for_slot_as(LiveDemand::owned(
            DemandOwner::playback("playback-p"),
            demand_purpose::VOD_PRODUCER_GENERATION,
        ));
        owned.mark_capacity_blocked();
        assert!(admissions.live_capacity_is_waiting());
        assert_eq!(
            admissions.live_capacity_waiting_excluding("playback-p"),
            None,
            "a playback's own blocked demand never claims its own successor"
        );
        assert_eq!(
            admissions.live_capacity_waiting_excluding("playback-q"),
            Some(LiveDemand::owned(
                DemandOwner::playback("playback-p"),
                demand_purpose::VOD_PRODUCER_GENERATION,
            )),
            "another playback sees it, attributed"
        );
        drop(owned);
        assert_eq!(
            admissions.live_capacity_waiting_excluding("playback-q"),
            None
        );
        assert!(!admissions.live_capacity_is_waiting());
        assert!(!admissions.live_is_waiting());
        drop(held);
    }

    #[test]
    fn an_anonymous_blocked_wait_is_visible_to_every_playback() {
        let admissions = Admissions::new();
        let mut anonymous = admissions.queue_for_slot(demand_purpose::SUBTITLE);
        anonymous.mark_capacity_blocked();
        for playback in ["playback-p", "playback-q"] {
            assert_eq!(
                admissions.live_capacity_waiting_excluding(playback),
                Some(LiveDemand::owned(
                    DemandOwner::Anonymous,
                    demand_purpose::SUBTITLE
                )),
            );
        }
        drop(anonymous);
        assert_eq!(
            admissions.live_capacity_waiting_excluding("playback-p"),
            None
        );
        assert!(!admissions.live_is_waiting());
    }

    #[tokio::test]
    async fn a_scoped_wait_is_owned_and_a_moved_demand_is_reattributed() {
        let admissions = Admissions::new();
        let mut waiting = scope_demand_owner(DemandOwner::playback("playback-p"), async {
            admissions.queue_for_slot(demand_purpose::LIVE_START)
        })
        .await;
        waiting.mark_capacity_blocked();
        assert_eq!(
            admissions.live_capacity_waiting_excluding("playback-p"),
            None
        );
        // An encoding's cached wait whose demand moved to another viewer.
        waiting.set_demand(LiveDemand::owned(
            DemandOwner::playback("playback-q"),
            demand_purpose::LIVE_START,
        ));
        assert!(admissions
            .live_capacity_waiting_excluding("playback-p")
            .is_some());
        assert_eq!(
            admissions.live_capacity_waiting_excluding("playback-q"),
            None
        );
        drop(waiting);
        assert!(!admissions.live_capacity_is_waiting());
    }

    #[test]
    fn a_handoff_reservation_is_claimable_only_by_its_token() {
        let pool = Admissions::new();
        let software = TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads: 4,
            decoder_threads: None,
        };
        let token = pool.reserve_for_handoff(&software, std::time::Duration::from_secs(60));
        assert_eq!(pool.snapshot().software_used, 4);
        for priority in [
            Priority::Live,
            Priority::Speculative,
            Priority::Background,
            Priority::Companion,
        ] {
            assert!(
                pool.try_admit_bundle(1, 4, &software, priority).is_none(),
                "{priority:?} cannot take reserved capacity"
            );
        }
        assert!(pool
            .try_admit_bundle_claiming(1, 4, &software, Priority::Speculative, Some(token + 1))
            .is_none());
        assert!(
            pool.try_admit_bundle_claiming(1, 4, &software, Priority::Companion, Some(token))
                .is_none(),
            "companion work cannot consume a foreground handoff reservation"
        );
        let waiter = pool.wait_for_slot();
        let claimed = pool
            .try_admit_bundle_claiming(1, 4, &software, Priority::Speculative, Some(token))
            .expect("the claimant takes the capacity its predecessor handed over");
        drop(waiter);
        assert_eq!(pool.snapshot().reservations, 0);
        assert!(
            pool.try_admit_bundle_claiming(1, 4, &software, Priority::Speculative, Some(token))
                .is_none(),
            "a claim is spent once"
        );
        drop(claimed);

        let lapsing = pool.reserve_for_handoff(&software, std::time::Duration::ZERO);
        assert!(
            pool.try_admit_bundle(1, 4, &software, Priority::Live)
                .is_some(),
            "a lapsed reservation holds nothing"
        );
        pool.release_reservation(lapsing);
        let released = pool.reserve_for_handoff(&software, std::time::Duration::from_secs(60));
        pool.release_reservation(released);
        assert!(pool
            .try_admit_bundle(1, 4, &software, Priority::Background)
            .is_some());
    }

    /// Review of lab F5's fix: a running VOD producer gives its permit to a
    /// queued live start only when that start would then be admitted. One
    /// that still could not fit would buy a kill and a respawn for nothing.
    #[test]
    fn a_live_fit_after_release_counts_only_capacity_the_release_frees() {
        let pool = Admissions::new();
        let software = TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads: 4,
            decoder_threads: None,
        };
        let hardware = TranscodeResourceEstimate {
            hardware_slot: true,
            cpu_threads: 0,
            decoder_threads: None,
        };
        let _software_held = pool
            .try_admit_bundle(1, 4, &software, Priority::Live)
            .expect("the only software share");
        let _hardware_held = pool
            .try_admit_bundle(1, 4, &hardware, Priority::Live)
            .expect("the only hardware slot");
        let _waiter = pool.wait_for_slot();
        assert!(
            pool.live_fits_after_release(1, 4, &software, &software),
            "a waiting start fits in the share a release returns"
        );
        assert!(
            !pool.live_fits_after_release(1, 4, &hardware, &software),
            "returning software admits nothing to a start that needs hardware"
        );
        assert!(pool.live_fits_after_release(1, 4, &hardware, &hardware));
    }

    #[test]
    fn a_speculative_fit_after_release_keeps_every_priority_rule() {
        let pool = Admissions::new();
        let software = TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads: 4,
            decoder_threads: None,
        };
        let hardware = TranscodeResourceEstimate {
            hardware_slot: true,
            cpu_threads: 0,
            decoder_threads: None,
        };
        let held = pool
            .try_admit_bundle(1, 4, &software, Priority::Live)
            .expect("the only software share");
        assert!(pool
            .try_admit_bundle(1, 4, &software, Priority::Speculative)
            .is_none());
        assert!(pool.speculative_fits_after_release(1, 4, &software, &software));
        assert!(
            !pool.speculative_fits_after_release(1, 4, &software, &hardware),
            "returning a permit of the wrong kind admits nothing"
        );
        let waiter = pool.wait_for_slot();
        assert!(
            !pool.speculative_fits_after_release(1, 4, &software, &software),
            "speculative work never jumps a waiting viewer"
        );
        drop(waiter);
        let background = pool.try_admit_bundle(1, 4, &hardware, Priority::Background);
        assert!(background.is_none(), "live ownership parks background work");
        drop(held);
        let background = pool
            .try_admit_bundle(1, 4, &hardware, Priority::Background)
            .expect("idle pool admits background");
        assert!(
            !pool.speculative_fits_after_release(1, 4, &software, &hardware),
            "background ownership is never crossed by speculative work"
        );
        drop(background);
        let snapshot = pool.snapshot();
        assert_eq!(snapshot.reservations, 0);
        assert_eq!(snapshot.hardware_used, 0);
        assert_eq!(snapshot.software_used, 0);
        assert_eq!(snapshot.live_waiting, 0);
        assert!(!snapshot.background_active);
    }
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn work(
        source_height: i64,
        codec: &'static str,
        hdr: Option<&'static str>,
        target_height: i64,
    ) -> Workload<'static> {
        Workload {
            source_height,
            codec,
            hdr,
            target_height,
        }
    }

    fn mixed(cpu_threads: usize) -> TranscodeResourceEstimate {
        TranscodeResourceEstimate {
            hardware_slot: true,
            cpu_threads,
            decoder_threads: None,
        }
    }

    fn cpu_role(cpu_threads: usize) -> TranscodeResourceEstimate {
        TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads,
            decoder_threads: None,
        }
    }

    #[test]
    fn split_copy_can_reserve_more_than_three_audio_roles_atomically() {
        let admissions = Admissions::default();
        let roles = [TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads: 3,
            decoder_threads: Some(1),
        }; 4];
        let (_, permits) = admissions
            .try_admit_family(0, 12, &roles, &[None; 4], Priority::Live)
            .expect("four audio encoders fit within the configured budget");
        assert_eq!(permits.len(), 4);
        assert_eq!(admissions.software_in_use(), 12);
        drop(permits);
        assert_eq!(admissions.software_in_use(), 0);
    }

    #[test]
    fn continuous_family_idle_exception_preserves_hardware_caps_and_background_priority() {
        let admissions = Admissions::new();
        let roles = [mixed(3), mixed(2), cpu_role(3)];
        let before = admissions.snapshot();
        assert!(admissions
            .try_admit_family(1, 3, &roles, &[None; 3], Priority::Live)
            .is_none());
        assert_eq!(admissions.snapshot(), before);
        let background = admissions
            .try_admit_software(3, 1, Priority::Background)
            .expect("idle producer");
        let before = admissions.snapshot();
        assert!(admissions
            .try_admit_family(2, 3, &roles, &[None; 3], Priority::Live)
            .is_none());
        assert_eq!(admissions.snapshot(), before);
        drop(background);
        let (_, permits) = admissions
            .try_admit_family(2, 3, &roles, &[None; 3], Priority::Live)
            .expect("after producer reap");
        assert_eq!(admissions.in_use(), 2);
        assert_eq!(admissions.software_in_use(), 8);
        assert!(admissions
            .try_admit_software(12, 1, Priority::Background)
            .is_none());
        drop(permits);
        assert_eq!(
            admissions.snapshot(),
            PoolSnapshot {
                hardware_used: 0,
                software_used: 0,
                live_waiting: 0,
                background_active: false,
                preempting_background_active: false,
                reservations: 0,
                helper_headroom: 0,
                yielding: 0,
            }
        );
    }

    #[test]
    fn racing_continuous_families_have_one_exclusive_idle_owner() {
        let admissions = Arc::new(Admissions::new());
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let mut threads = Vec::new();
        for _ in 0..2 {
            let admissions = Arc::clone(&admissions);
            let barrier = Arc::clone(&barrier);
            threads.push(std::thread::spawn(move || {
                barrier.wait();
                admissions.try_admit_family(
                    2,
                    3,
                    &[cpu_role(3), cpu_role(2), cpu_role(3)],
                    &[None; 3],
                    Priority::Live,
                )
            }));
        }
        let held = threads
            .into_iter()
            .map(|thread| thread.join().expect("admission racer"))
            .collect::<Vec<_>>();
        assert_eq!(held.iter().filter(|owner| owner.is_some()).count(), 1);
        assert_eq!(admissions.software_in_use(), 8);
        drop(held);
        assert_eq!(admissions.software_in_use(), 0);
    }

    /// The reason the bundle exists. Taking the hardware slot and then waiting
    /// for CPU would hold the node's scarcest resource while blocked on its
    /// most contended one; two starts doing that in opposite orders is a
    /// deadlock. So there is no order: either both halves are reserved or
    /// neither is, and a refusal leaves the counters exactly where it found
    /// them.
    /// A live start's queue is timed for exactly as long as its guard lives,
    /// on both constructors, however it ends.
    #[test]
    fn a_live_wait_is_timed_into_the_encode_permit_pool_when_it_ends() {
        use crate::telemetry::{admission_waits_for_test, AdmissionPool};
        let admissions = Admissions::new();
        let before = admission_waits_for_test(AdmissionPool::EncodePermit);
        drop(admissions.wait_for_slot());
        drop(admissions.software_pool().wait_for_capacity());
        let after = admission_waits_for_test(AdmissionPool::EncodePermit);
        assert!(after - before >= 2, "{before} -> {after}");
    }

    #[test]
    fn a_bundle_is_taken_whole_or_not_at_all() {
        let a = Admissions::new();
        let held = a
            .try_admit_bundle(1, 16, &mixed(4), Priority::Live)
            .expect("the first mixed pipeline fits");
        assert_eq!(a.in_use(), 1);
        assert_eq!(a.software_in_use(), 4);

        // Hardware is full. The CPU half must not be reserved on the way to
        // discovering that.
        assert!(
            a.try_admit_bundle(1, 16, &mixed(4), Priority::Live)
                .is_none(),
            "no hardware slot, no bundle"
        );
        assert_eq!(a.software_in_use(), 4, "and no CPU was taken in passing");

        // CPU is full. The hardware half must not be reserved either.
        assert!(
            a.try_admit_bundle(4, 6, &mixed(4), Priority::Live)
                .is_none(),
            "not enough CPU, no bundle"
        );
        assert_eq!(a.in_use(), 1, "and no slot was taken in passing");

        drop(held);
        assert_eq!(a.in_use(), 0);
        assert_eq!(a.software_in_use(), 0, "both halves came back together");
    }

    /// A hardware encoder is not evidence that the pipeline avoids CPU work.
    /// The whole point of the mixed estimate is that this reservation happens
    /// at all — before it, a software decode feeding a hardware encoder
    /// reserved nothing, and several of them fit on one node with every
    /// counter reading healthy.
    #[test]
    fn a_hardware_encoder_still_reserves_the_cpu_its_decode_spends() {
        let a = Admissions::new();
        let _first = a
            .try_admit_bundle(4, 8, &mixed(6), Priority::Live)
            .expect("first mixed pipeline");
        assert_eq!(a.software_in_use(), 6);
        assert!(
            a.try_admit_bundle(4, 8, &mixed(6), Priority::Live)
                .is_none(),
            "the second one is refused on CPU even though hardware has room"
        );
        assert_eq!(a.in_use(), 1);
    }

    /// The empty-pool exception is the one rule the bundle must not quietly
    /// tighten: on a small box every session is over budget, and refusing all
    /// of them turns the budget into a ban.
    #[test]
    fn an_empty_pool_still_admits_a_mixed_bundle() {
        let a = Admissions::new();
        let big = a
            .try_admit_bundle(2, 2, &mixed(8), Priority::Live)
            .expect("the only session may saturate the box");
        assert_eq!(a.software_in_use(), 8);
        assert!(
            a.try_admit_bundle(2, 2, &mixed(2), Priority::Live)
                .is_none(),
            "but nothing joins it while it does"
        );
        drop(big);
    }

    /// An all-software plan reserves CPU and no slot; an all-hardware plan
    /// reserves a slot and no CPU. The bundle has to express both, or callers
    /// go back to reasoning from the encoder's name.
    #[test]
    fn a_bundle_reserves_only_what_its_estimate_asks_for() {
        let a = Admissions::new();
        let software = a
            .try_admit_bundle(
                1,
                16,
                &TranscodeResourceEstimate {
                    hardware_slot: false,
                    cpu_threads: 4,
                    decoder_threads: None,
                },
                Priority::Live,
            )
            .expect("all-software");
        assert_eq!(a.in_use(), 0, "software work takes no hardware slot");
        assert_eq!(a.software_in_use(), 4);
        let (hardware_half, software_half) = software.into_parts();
        assert!(
            hardware_half.is_none(),
            "software work takes no hardware slot"
        );
        assert_eq!(software_half.as_ref().map(SwPermit::threads), Some(4));
        let software = (hardware_half, software_half);

        let hardware = a
            .try_admit_bundle(
                1,
                16,
                &TranscodeResourceEstimate {
                    hardware_slot: true,
                    cpu_threads: 0,
                    decoder_threads: None,
                },
                Priority::Live,
            )
            .expect("all-hardware");
        assert_eq!(a.in_use(), 1);
        assert_eq!(a.software_in_use(), 4, "and reserved no further CPU");
        let (hardware_half, software_half) = hardware.into_parts();
        assert!(hardware_half.is_some());
        assert!(software_half.is_none());
        drop(software);
    }

    /// Adding decode work to a session that keeps its encoder is a capacity
    /// question with a real answer. The forced take exists for the mid-film
    /// demotion, where the viewer is already watching and the encoder is
    /// changing under them; extending it to every decode recovery would make
    /// the budget advisory.
    #[test]
    fn a_delta_take_is_bounded_where_a_forced_take_is_not() {
        let a = Admissions::new();
        let pool = a.software_pool();
        let _held = a
            .try_admit_software(8, 6, Priority::Live)
            .expect("first session");
        assert!(
            pool.try_take_delta(8, 6).is_none(),
            "a delta that does not fit is refused"
        );
        let forced = pool.take_forced(6);
        assert_eq!(
            a.software_in_use(),
            12,
            "the forced overcommit is on the books"
        );
        drop(forced);
    }

    /// The bundle applies the priority rules once instead of twice, and it has
    /// to apply the same ones. Without this, deleting the whole `match
    /// priority` block leaves every other bundle test green, because they all
    /// run on a pool with no background owner.
    #[test]
    fn a_bundle_obeys_the_same_priority_rules_as_the_two_pools_it_replaces() {
        let a = Admissions::new();
        let background = a
            .try_admit_bundle(4, 16, &mixed(4), Priority::Background)
            .expect("background takes the bundle on an idle box");
        assert!(
            a.try_admit_bundle(4, 16, &mixed(4), Priority::Live)
                .is_none(),
            "a live caller waits for background ownership to end, as it does for either pool alone"
        );
        drop(background);

        let waiter = a.wait_for_slot();
        assert!(
            a.try_admit_bundle(4, 16, &mixed(4), Priority::Background)
                .is_none(),
            "background yields to a queuing live start"
        );
        drop(waiter);
        assert!(
            a.try_admit_bundle(4, 16, &mixed(4), Priority::Background)
                .is_some(),
            "and takes it again once the start is gone"
        );
    }

    #[test]
    fn companion_uses_bounded_background_counters_beside_current_playback() {
        let admissions = Admissions::new();
        let resources = TranscodeResourceEstimate {
            hardware_slot: true,
            cpu_threads: 2,
            decoder_threads: None,
        };
        let viewer = admissions
            .try_admit_bundle(2, 4, &resources, Priority::Live)
            .expect("current playback");
        let companion = admissions
            .try_admit_bundle(2, 4, &resources, Priority::Companion)
            .expect("companion may use the last bounded GPU and CPU share");

        assert_eq!(admissions.in_use(), 2);
        assert_eq!(admissions.software_in_use(), 4);
        assert!(
            admissions
                .try_admit_bundle(2, 4, &resources, Priority::Companion)
                .is_none(),
            "the global hardware and CPU caps still apply"
        );
        assert!(
            admissions
                .try_admit_family(2, 4, &[resources], &[None], Priority::Companion)
                .is_none(),
            "companion work cannot create a continuous presentation family"
        );

        drop(companion);
        let waiting = admissions.queue_for_slot(demand_purpose::TEST);
        assert!(
            admissions
                .try_admit_bundle(2, 4, &resources, Priority::Companion)
                .is_none(),
            "companion yields while a foreground waiter exists"
        );
        drop(waiting);
        drop(viewer);
        assert_eq!(admissions.in_use(), 0);
        assert_eq!(admissions.software_in_use(), 0);
    }

    /// A second viewer whose start fits beside a running companion proceeds
    /// and leaves the companion running; one that does not fit waits for it.
    /// Real background work still holds every live start off.
    #[test]
    fn live_start_that_fits_runs_beside_companion_work() {
        let admissions = Admissions::new();
        let resources = TranscodeResourceEstimate {
            hardware_slot: true,
            cpu_threads: 2,
            decoder_threads: None,
        };
        let companion = admissions
            .try_admit_bundle(3, 6, &resources, Priority::Companion)
            .expect("companion on an idle pool");
        let viewer = admissions
            .try_admit_bundle(3, 6, &resources, Priority::Live)
            .expect("a live bundle that fits does not wait for the companion");
        let hardware = admissions
            .try_acquire(3, Priority::Live)
            .expect("a live hardware slot that fits does not wait either");
        assert!(
            admissions
                .try_admit_family(3, 6, &[resources], &[None], Priority::Live)
                .is_none(),
            "the pool is full now"
        );
        drop(hardware);
        let software = admissions
            .try_admit_software(6, 2, Priority::Live)
            .expect("a live software permit that fits does not wait");
        drop(software);
        let (_, family) = admissions
            .try_admit_family(3, 6, &[resources], &[None], Priority::Live)
            .expect("a live family that fits does not wait");
        assert!(
            admissions.background_is_active(),
            "the companion still runs and is still reported"
        );
        assert_eq!(
            admissions.admit(3, work(1080, "h264", None, 720)),
            Admission::WaitingForBackground,
            "a start that does not fit waits for the companion to yield"
        );
        drop(family);
        drop(viewer);
        drop(companion);
        assert_eq!(admissions.in_use(), 0);
        assert_eq!(admissions.software_in_use(), 0);
        assert!(!admissions.background_is_active());

        let producer = admissions
            .try_admit_bundle(3, 6, &resources, Priority::Background)
            .expect("producer on an idle pool");
        assert!(
            admissions
                .try_admit_bundle(3, 6, &resources, Priority::Live)
                .is_none(),
            "real background work still yields before any live start"
        );
        assert!(admissions.try_acquire(3, Priority::Live).is_none());
        assert!(admissions
            .try_admit_family(3, 6, &[resources], &[None], Priority::Live)
            .is_none());
        let companion = admissions
            .try_admit_bundle(3, 6, &resources, Priority::Companion)
            .expect("companion beside the producer");
        drop(producer);
        assert!(
            admissions
                .try_admit_bundle(3, 6, &resources, Priority::Live)
                .is_some(),
            "once only the companion remains, a fitting start proceeds"
        );
        drop(companion);
        assert!(!admissions.background_is_active());
    }

    #[test]
    fn companion_extension_counts_against_its_own_background_base() {
        let admissions = Admissions::new();
        let base = TranscodeResourceEstimate {
            hardware_slot: true,
            cpu_threads: 2,
            decoder_threads: None,
        };
        let extension = TranscodeResourceEstimate {
            hardware_slot: true,
            cpu_threads: 1,
            decoder_threads: None,
        };
        let base_permit = admissions
            .try_admit_bundle(2, 4, &base, Priority::Companion)
            .expect("companion base");
        let extension_permit = admissions
            .try_admit_bundle(2, 4, &extension, Priority::Companion)
            .expect("extension may add to its own companion base");

        assert_eq!(admissions.in_use(), 2);
        assert_eq!(admissions.software_in_use(), 3);
        assert!(
            admissions
                .try_admit_bundle(2, 4, &extension, Priority::Companion)
                .is_none(),
            "the extension does not hide its base from pool accounting"
        );

        drop(extension_permit);
        drop(base_permit);
        assert_eq!(admissions.in_use(), 0);
        assert_eq!(admissions.software_in_use(), 0);
    }

    #[test]
    fn companion_cannot_use_the_empty_pool_oversize_exception() {
        let admissions = Admissions::new();
        assert!(
            admissions
                .try_admit_software(2, 3, Priority::Companion)
                .is_none(),
            "companion CPU must fit the configured budget even on an idle pool"
        );
        assert!(
            admissions
                .try_admit_bundle(
                    1,
                    2,
                    &TranscodeResourceEstimate {
                        hardware_slot: false,
                        cpu_threads: 3,
                        decoder_threads: None,
                    },
                    Priority::Companion,
                )
                .is_none(),
            "single-bundle companion admission has no oversized exception"
        );
        assert_eq!(admissions.in_use(), 0);
        assert_eq!(admissions.software_in_use(), 0);
    }

    /// A bundle that fits exactly fits. Every other test in this file uses
    /// strict inequalities, so a `>` silently becoming `>=` would refuse work
    /// the budget allows and nothing would notice.
    #[test]
    fn a_bundle_that_exactly_fills_the_budget_is_admitted() {
        let a = Admissions::new();
        let first = a
            .try_admit_bundle(4, 8, &mixed(4), Priority::Live)
            .expect("half the budget");
        let second = a
            .try_admit_bundle(4, 8, &mixed(4), Priority::Live)
            .expect("the other half fits exactly");
        assert_eq!(a.software_in_use(), 8);
        assert!(
            a.try_admit_bundle(4, 8, &mixed(1), Priority::Live)
                .is_none(),
            "and one thread more does not"
        );
        drop(first);
        drop(second);
    }

    /// The property the cap exists for: two starts racing for the last slot,
    /// and only one of them getting it. A count read then written would let
    /// both through, which is precisely the case that stalls an iGPU.
    #[test]
    fn the_last_slot_goes_to_exactly_one_caller() {
        let a = Arc::new(Admissions::new());
        let winners = Arc::new(AtomicUsize::new(0));
        let mut threads = Vec::new();
        for _ in 0..16 {
            let a = Arc::clone(&a);
            let winners = Arc::clone(&winners);
            threads.push(std::thread::spawn(move || {
                if let Some(slot) = a.try_acquire(2, Priority::Live) {
                    winners.fetch_add(1, Ordering::AcqRel);
                    // Hold it: a slot released immediately would let the next
                    // thread in and prove nothing.
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    drop(slot);
                }
            }));
        }
        for t in threads {
            t.join().expect("thread");
        }
        assert_eq!(winners.load(Ordering::Acquire), 2, "the cap is the cap");
        assert_eq!(a.in_use(), 0, "every slot came back");
    }

    /// A slot returns however its session ended. This is the whole reason it
    /// is a guard rather than a decrement somewhere: the paths a session can
    /// die down are many and the ones nobody writes a branch for are the ones
    /// that leak a slot until restart.
    #[test]
    fn a_slot_comes_back_when_its_holder_does_not() {
        let a = Admissions::new();
        {
            let _slot = a.try_acquire(1, Priority::Live).expect("first");
            assert_eq!(a.in_use(), 1);
            assert!(
                a.try_acquire(1, Priority::Live).is_none(),
                "full means full"
            );
        }
        assert_eq!(a.in_use(), 0);
        assert!(a.try_acquire(1, Priority::Live).is_some(), "and free again");
    }

    /// Admission is about measured speed, never about output height. A 4K HDR
    /// source is sub-realtime in software however small you ask the output to
    /// be, because the decode and the tone-map happen at source resolution.
    #[test]
    fn a_small_output_does_not_make_a_big_source_cheap() {
        let a = Admissions::new();
        let _held = a.try_acquire(1, Priority::Live).expect("fill the node");

        for target in [2160, 1080, 720, 480] {
            match a.admit(1, work(2160, "hevc", Some("hdr10"), target)) {
                Admission::Refused(why) => assert!(why.contains("software"), "{why}"),
                other => panic!("4K HDR admitted to software at {target}p: {other:?}"),
            }
        }

        // …and something software genuinely handles is admitted.
        assert_eq!(
            a.admit(1, work(720, "h264", None, 480)),
            Admission::Software
        );
    }

    /// Once the box has measured itself, the measurement wins over the guess —
    /// in both directions. A fast machine should not be refused forever, and a
    /// slow one should not be admitted because its file looked easy.
    #[test]
    fn measurement_overrides_the_guess_either_way() {
        let a = Admissions::new();
        let _held = a.try_acquire(1, Priority::Live).expect("fill the node");
        let uhd = work(2160, "hevc", Some("hdr10"), 1080);
        let easy = work(1080, "h264", None, 720);

        // A machine that really does clear realtime on 4K HDR in software.
        a.record(&uhd.software_class(), 2.4);
        assert_eq!(a.admit(1, uhd), Admission::Software);

        // And one that does not, on something that looked easy.
        a.record(&easy.software_class(), 0.6);
        match a.admit(1, easy) {
            Admission::Refused(why) => assert!(why.contains("0.60x"), "{why}"),
            other => panic!("a measured-slow class was admitted: {other:?}"),
        }
    }

    /// The record is smoothed, so one bad stretch of a variable-bitrate film
    /// does not lock a capable machine out of software for the rest of its uptime.
    #[test]
    fn one_slow_stretch_bends_the_record_rather_than_deciding_it() {
        let a = Admissions::new();
        let class = "4k:hevc:hdr10->1080";
        a.record(class, 3.0);
        a.record(class, 0.5);
        let after = a.measured(class).expect("recorded");
        assert!(after > 2.0, "one sample should not halve it: {after}");
        assert!(after < 3.0, "but it should move: {after}");

        // Nonsense is ignored rather than averaged in — ffmpeg reports N/A as
        // nothing, and a zero would drag a healthy class under the bar.
        a.record(class, 0.0);
        a.record(class, f64::NAN);
        assert_eq!(a.measured(class), Some(after));
    }

    /// Classes are about the work, so two sessions that cost the same share a
    /// record and two that don't, don't.
    #[test]
    fn the_class_key_separates_work_that_costs_differently() {
        let uhd_hdr = work(2160, "hevc", Some("hdr10"), 1080);
        let uhd_sdr = work(2160, "hevc", None, 1080);
        let hd = work(1080, "h264", None, 1080);
        assert_ne!(
            uhd_hdr.software_class(),
            uhd_sdr.software_class(),
            "the tone-map is the expensive part; it cannot share a bucket"
        );
        assert_ne!(uhd_sdr.software_class(), hd.software_class());
        assert_ne!(
            uhd_hdr.software_class(),
            work(2160, "hevc", Some("hdr10"), 480).software_class(),
            "the encode size still matters, just less than the source"
        );
        // Two files of the same shape are the same work.
        assert_eq!(
            work(2160, "hevc", Some("hdr10"), 1080).software_class(),
            uhd_hdr.software_class()
        );

        // And a hardware run never vouches for a software one. This is the
        // whole reason the encoder is in the key: a QSV session at 6x has
        // measured nothing about what x264 would do with the same file.
        assert_ne!(
            uhd_hdr.class("Intel QuickSync"),
            uhd_hdr.software_class(),
            "hardware and software cannot share a bucket"
        );
    }

    /// A nominally spare hardware slot is not permission to overlap a live
    /// start with background work on the same physical codec block. The
    /// foreground waits for termination first, then acquires; its permit keeps
    /// the producer out after the short-lived waiter is gone.
    #[test]
    fn hardware_background_yields_before_a_real_live_handoff_with_spare_capacity() {
        let a = Admissions::new();
        let producer = a.try_acquire(2, Priority::Background).expect("spare");
        assert_eq!(a.in_use(), 1);
        let live = {
            let _queued = a.wait_for_slot();
            assert_eq!(
                a.admit(2, work(1080, "h264", None, 720)),
                Admission::WaitingForBackground,
                "a numerically free slot must not start beside the producer"
            );
            // `run_part` observes the waiter, checkpoints, terminates ffmpeg,
            // and only then drops this permit.
            drop(producer);
            match a.admit(2, work(1080, "h264", None, 720)) {
                Admission::Hardware(slot) => slot,
                other => panic!("the foreground did not win the handoff: {other:?}"),
            }
        }; // the real start has returned; no waiter is being held by the test
        assert!(!a.live_is_waiting());
        assert!(
            a.try_acquire(2, Priority::Background).is_none(),
            "durable live ownership must keep the producer parked"
        );
        assert!(
            a.try_admit_software(12, 1, Priority::Background).is_none(),
            "background work cannot escape to software while hardware is live"
        );
        drop(live);
        assert!(a.try_acquire(2, Priority::Background).is_some());
    }

    /// Any request that needs the session takes it from speech, not only a
    /// viewer's; and asking whether speech would get one takes nothing.
    #[test]
    fn a_speculative_hardware_request_displaces_a_yielding_session() {
        let a = Admissions::new();
        assert!(a.yielding_hardware_fits(1));
        assert_eq!(a.snapshot().yielding, 0, "asking takes nothing");
        let speech = a.try_admit_yielding_hardware(1).expect("idle session");
        assert_eq!((a.snapshot().yielding, a.snapshot().hardware_used), (1, 0));
        assert!(!a.yielding_hardware_fits(1));
        assert!(!speech.displaced());
        let other = a
            .try_acquire(1, Priority::Speculative)
            .expect("the yielding session does not hold the slot");
        assert!(speech.displaced());
        drop(speech);
        assert!(!a.yielding_hardware_fits(1), "the slot is now ordinary");
        drop(other);
        assert!(a.yielding_hardware_fits(1));
    }

    /// Software is the same priority boundary, not a fallback loophole. A
    /// background x264 process must terminate before a live x264 process can
    /// start even when both weights fit the configured pool.
    #[test]
    fn software_background_yields_before_live_and_stays_out_until_release() {
        let a = Admissions::new();
        let producer = a
            .try_admit_software(12, 4, Priority::Background)
            .expect("background fits");
        let live = {
            let _queued = a.wait_for_slot();
            assert!(
                a.try_admit_software(12, 4, Priority::Live).is_none(),
                "spare threads do not bypass background preemption"
            );
            drop(producer);
            a.try_admit_software(12, 4, Priority::Live)
                .expect("live wins after producer termination")
        };
        assert!(!a.live_is_waiting());
        assert!(
            a.try_admit_software(12, 1, Priority::Background).is_none(),
            "the producer must remain parked for the live session's lifetime"
        );
        assert!(
            a.try_acquire(4, Priority::Background).is_none(),
            "live software ownership also parks background hardware work"
        );
        drop(live);
        assert!(a.try_admit_software(12, 1, Priority::Background).is_some());
    }

    /// Registration and background acquisition share one state transition.
    /// Whichever wins a race is visible to the other: either the background
    /// attempt is refused, or the live start waits for and then receives its
    /// released permit. They can never both leave admission holding permits.
    #[test]
    fn a_background_acquisition_racing_waiter_registration_cannot_cross_the_handoff() {
        let a = Arc::new(Admissions::new());
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let background = {
            let a = Arc::clone(&a);
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                a.try_acquire(2, Priority::Background)
            })
        };
        barrier.wait();
        let _queued = a.wait_for_slot();
        let raced = background.join().expect("background racer");
        if raced.is_some() {
            assert_eq!(
                a.admit(2, work(1080, "h264", None, 720)),
                Admission::WaitingForBackground
            );
        }
        drop(raced);
        let live = match a.admit(2, work(1080, "h264", None, 720)) {
            Admission::Hardware(slot) => slot,
            other => panic!("live did not acquire after the race settled: {other:?}"),
        };
        assert!(a.try_acquire(2, Priority::Background).is_none());
        drop(live);
    }

    #[test]
    fn speculative_capacity_uses_spare_room_but_never_jumps_a_live_waiter() {
        let admissions = Admissions::new();
        let live = admissions
            .try_acquire(2, Priority::Live)
            .expect("the incumbent owns one slot");
        let speculative = admissions
            .try_acquire(2, Priority::Speculative)
            .expect("the successor may use genuinely spare capacity");
        drop(speculative);

        let waiting = admissions.wait_for_slot();
        assert!(
            admissions.try_acquire(3, Priority::Speculative).is_none(),
            "a foreground waiter outranks preparation even when a slot is numerically free",
        );
        drop(waiting);
        assert!(
            admissions.try_acquire(3, Priority::Speculative).is_some(),
            "preparation may try again after foreground demand settles",
        );
        drop(live);
    }

    #[test]
    fn a_family_refused_with_its_deferred_roles_is_remembered_beside_a_companion() {
        let window = std::time::Duration::from_secs(60);
        let admissions = Admissions::new();
        let threads = |cpu_threads| TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads,
            decoder_threads: None,
        };
        let _companion = admissions
            .try_admit_bundle(0, 4, &threads(1), Priority::Companion)
            .expect("spare capacity");
        assert!(!admissions.refused_beside_companion_within(window));
        // The held role fits; the whole shape would need the pool to itself.
        assert!(admissions
            .try_admit_family_with_ceiling(
                0,
                4,
                &[threads(3)],
                &[threads(3)],
                &[None],
                Priority::Live
            )
            .is_none());
        assert!(admissions.refused_beside_companion_within(window));
    }

    #[test]
    fn a_successor_runs_beside_a_companion_and_a_refused_stream_is_remembered() {
        let window = std::time::Duration::from_secs(60);
        let admissions = Admissions::new();
        let threads = |cpu_threads| TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads,
            decoder_threads: None,
        };
        // Refused with no companion about: nobody has to leave.
        let full = admissions.try_admit_software(4, 4, Priority::Live);
        assert!(admissions
            .try_admit_bundle(0, 4, &threads(1), Priority::Live)
            .is_none());
        assert!(!admissions.refused_beside_companion_within(window));
        drop(full);
        let companion = admissions
            .try_admit_bundle(0, 4, &threads(1), Priority::Companion)
            .expect("spare capacity");
        let successor = admissions.try_admit_bundle(0, 4, &threads(3), Priority::Speculative);
        assert!(successor.is_some(), "it fits beside the companion");
        assert!(admissions.speculative_fits_after_release(0, 4, &threads(3), &threads(3)));
        assert!(!admissions.refused_beside_companion_within(window));
        drop(successor);
        for priority in [Priority::Live, Priority::Speculative] {
            admissions
                .permits
                .lock()
                .expect("permits")
                .refused_beside_companion = None;
            assert!(admissions
                .try_admit_bundle(0, 4, &threads(4), priority)
                .is_none());
            assert!(
                admissions.refused_beside_companion_within(window),
                "asked once and gone, {priority:?}"
            );
        }
        drop(companion);
        let background = admissions.try_admit_software(4, 1, Priority::Background);
        assert!(
            admissions
                .try_admit_bundle(0, 4, &threads(1), Priority::Speculative)
                .is_none(),
            "other background work still goes first"
        );
        drop(background);
    }

    /// The preemption protocol, both halves. A queuing live start is the signal
    /// background work stands down for — and, just as importantly, the signal
    /// that stops it taking the slot straight back. Without the second half a
    /// producer that had just yielded could win the race to its own slot and
    /// the start it yielded to would go on waiting.
    #[test]
    fn a_producer_yields_to_a_queuing_start_and_cannot_take_the_slot_back() {
        let a = Admissions::new();
        let producer = a
            .try_acquire(1, Priority::Background)
            .expect("the node is idle");
        assert!(!a.live_is_waiting(), "nobody has pressed play");

        // Somebody presses play. The node is full, so the start queues.
        let queued = a.wait_for_slot();
        assert!(a.live_is_waiting(), "the producer's cue to stand down");
        assert!(
            a.try_acquire(1, Priority::Background).is_none(),
            "background work must not queue for a slot ahead of a viewer"
        );

        // The producer checkpoints and terminates, which drops its slot…
        drop(producer);
        assert_eq!(a.in_use(), 0);
        // …and cannot immediately re-take it, even though it is free.
        assert!(
            a.try_acquire(1, Priority::Background).is_none(),
            "the producer took back the slot it had just yielded"
        );
        // The waiter gets it.
        let live = a.try_acquire(1, Priority::Live).expect("the viewer wins");
        drop(queued);

        // And while the viewer holds it, background work simply finds it full.
        assert!(a.try_acquire(1, Priority::Background).is_none());
        drop(live);
        assert!(
            a.try_acquire(1, Priority::Background).is_some(),
            "once the viewer is gone the producer may resume"
        );
    }

    /// A start that gives up, fails, or is cancelled must not park background
    /// work forever. The signal is a guard rather than a flag precisely because
    /// a flag left set is invisible — a producer that never runs looks exactly
    /// like a producer with nothing to do.
    #[test]
    fn a_start_that_never_gets_its_slot_still_releases_the_producer() {
        let a = Admissions::new();
        let _producer = a.try_acquire(1, Priority::Background).expect("idle node");
        {
            let _queued = a.wait_for_slot();
            assert!(a.live_is_waiting());
        } // the start times out and returns an error
        assert!(!a.live_is_waiting(), "the queue emptied with the waiter");
    }

    /// Two viewers queuing, one served: the producer stays down until the last
    /// of them is out of the queue. A count rather than a flag is what makes
    /// that true without anybody tracking whose wait is whose.
    #[test]
    fn the_producer_waits_out_every_queuing_start_not_just_the_first() {
        let a = Admissions::new();
        let first = a.wait_for_slot();
        let second = a.wait_for_slot();
        drop(first);
        assert!(a.live_is_waiting(), "one is still queuing");
        assert!(a.try_acquire(4, Priority::Background).is_none());
        drop(second);
        assert!(a.try_acquire(4, Priority::Background).is_some());
    }

    // ---- the software CPU pool (review §2.4) --------------------------------

    /// The pool bounds *concurrent* software encoders in threads, and the
    /// weight comes back however a permit's holder ends — same guard shape,
    /// same reason, as the hardware slots.
    #[test]
    fn the_software_pool_is_a_bound_and_permits_come_back() {
        let a = Admissions::new();
        let first = a
            .try_admit_software(6, 4, Priority::Live)
            .expect("an empty pool admits");
        assert_eq!(a.software_in_use(), 4);
        assert!(
            a.try_admit_software(6, 4, Priority::Live).is_none(),
            "4 + 4 exceeds a budget of 6"
        );
        let second = a
            .try_admit_software(6, 2, Priority::Live)
            .expect("4 + 2 fits exactly");
        assert_eq!(a.software_in_use(), 6);
        drop(first);
        assert_eq!(a.software_in_use(), 2, "weight returns on drop");
        assert!(a.try_admit_software(6, 4, Priority::Live).is_some());
        drop(second);
    }

    /// An empty pool always admits, whatever the weight: on a 2-core box
    /// every session is over budget, and refusing all of them would turn the
    /// budget into a ban. One saturating session is the best that box can do.
    #[test]
    fn an_empty_pool_admits_even_over_budget() {
        let a = Admissions::new();
        let big = a
            .try_admit_software(2, 8, Priority::Live)
            .expect("the only session may saturate the box");
        assert_eq!(a.software_in_use(), 8);
        assert!(
            a.try_admit_software(2, 2, Priority::Live).is_none(),
            "but nothing joins it while it does"
        );
        drop(big);
    }

    /// The mid-film hardware→software fallback takes its threads
    /// unconditionally — a viewer already watching is not held hostage to
    /// the budget — but the overcommit is *recorded*, so later admissions
    /// see a full pool rather than an accounting hole.
    #[test]
    fn a_forced_permit_overcommits_visibly_and_still_returns() {
        let a = Admissions::new();
        let pool = a.software_pool();
        let live = a
            .try_admit_software(6, 4, Priority::Live)
            .expect("a live session");
        let forced = pool.take_forced(6);
        assert_eq!(forced.threads(), 6);
        assert_eq!(a.software_in_use(), 10, "the overcommit is on the books");
        assert!(
            a.try_admit_software(6, 2, Priority::Live).is_none(),
            "and later admissions respect it"
        );
        drop(forced);
        drop(live);
        assert_eq!(a.software_in_use(), 0);
    }

    /// The producer must not spend the cores a viewer is waiting on — the
    /// same preemption rule as hardware, now covering the pool software
    /// starts used to bypass.
    #[test]
    fn background_software_work_yields_to_a_queuing_start() {
        let a = Admissions::new();
        assert!(
            a.try_admit_software(6, 3, Priority::Background).is_some(),
            "spare capacity is anyone's"
        );
        let queued = a.wait_for_slot();
        assert!(
            a.try_admit_software(6, 1, Priority::Background).is_none(),
            "a queuing viewer parks background work"
        );
        assert!(
            a.try_admit_software(6, 1, Priority::Live).is_some(),
            "and never the viewer"
        );
        drop(queued);
    }

    /// The thread budget scales with the encode and pays the 4K decode
    /// surcharge — the same source-vs-output asymmetry as the class key.
    #[test]
    fn software_threads_follow_the_work() {
        assert_eq!(work(1080, "h264", None, 480).software_threads(), 2);
        assert_eq!(work(1080, "h264", None, 720).software_threads(), 3);
        assert_eq!(work(1080, "h264", None, 1080).software_threads(), 4);
        assert_eq!(
            work(2160, "hevc", Some("hdr10"), 1080).software_threads(),
            6,
            "the decode and tone-map happen at source resolution"
        );
        assert!(software_budget() >= 2, "the floor holds on any machine");
    }
}

#[cfg(test)]
mod copy_memory_tests {
    use super::{CopyMemoryPool, CopyPriority};
    use std::time::Duration;
    use tokio::time::Instant;

    const MIB: u64 = 1 << 20;

    /// A lone copy whose bound exceeds the whole budget runs on an idle
    /// node; a second large copy queues behind it, is answered busy at its
    /// deadline, and runs once the first copy's memory comes back.
    #[tokio::test(start_paused = true)]
    async fn an_oversized_copy_runs_alone_and_the_next_one_waits_for_it() {
        let pool = CopyMemoryPool::new(100 * MIB);
        let alone = pool
            .acquire(150 * MIB, CopyPriority::Live, Instant::now())
            .await
            .expect("an idle node grants any copy");
        assert_eq!(pool.usage(), (150 * MIB, 100 * MIB));
        let began = Instant::now();
        assert!(pool
            .acquire(80 * MIB, CopyPriority::Live, began + Duration::from_secs(5))
            .await
            .is_err());
        assert_eq!(
            began.elapsed(),
            Duration::from_secs(5),
            "it queued, then was busy"
        );
        let waiting = {
            let pool = std::sync::Arc::clone(&pool);
            tokio::spawn(async move {
                pool.acquire(
                    80 * MIB,
                    CopyPriority::Live,
                    Instant::now() + Duration::from_secs(60),
                )
                .await
            })
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!waiting.is_finished());
        drop(alone);
        let next = waiting.await.expect("waiter").expect("granted once freed");
        assert_eq!(pool.usage(), (80 * MIB, 100 * MIB));
        drop(next);
        assert_eq!(pool.usage(), (0, 100 * MIB));
    }

    /// Waiters are served in arrival order: a small copy that would fit
    /// does not pass a large one that arrived first.
    #[tokio::test(start_paused = true)]
    async fn a_small_copy_does_not_pass_a_large_one_waiting_first() {
        let pool = CopyMemoryPool::new(100 * MIB);
        let held = pool
            .acquire(60 * MIB, CopyPriority::Live, Instant::now())
            .await
            .expect("held");
        let deadline = Instant::now() + Duration::from_secs(60);
        let large = {
            let pool = std::sync::Arc::clone(&pool);
            tokio::spawn(async move { pool.acquire(60 * MIB, CopyPriority::Live, deadline).await })
        };
        tokio::time::sleep(Duration::from_millis(10)).await;
        let small = {
            let pool = std::sync::Arc::clone(&pool);
            tokio::spawn(async move { pool.acquire(10 * MIB, CopyPriority::Live, deadline).await })
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!small.is_finished(), "the small copy waits its turn");
        assert!(!large.is_finished());
        drop(held);
        let large = large.await.expect("large").expect("served first");
        let small = small.await.expect("small").expect("then served");
        assert_eq!(pool.usage(), (70 * MIB, 100 * MIB));
        drop((large, small));
        assert_eq!(pool.usage(), (0, 100 * MIB));
    }

    /// A live start waiting for memory is served before a gap fill that
    /// arrived first, which still runs once the live copy has its share.
    #[tokio::test(start_paused = true)]
    async fn a_live_copy_is_served_before_waiting_background_work() {
        let pool = CopyMemoryPool::new(100 * MIB);
        let held = pool
            .acquire(90 * MIB, CopyPriority::Live, Instant::now())
            .await
            .expect("held");
        let deadline = Instant::now() + Duration::from_secs(60);
        let background = {
            let pool = std::sync::Arc::clone(&pool);
            tokio::spawn(async move {
                pool.acquire(60 * MIB, CopyPriority::Background, deadline)
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(10)).await;
        let live = {
            let pool = std::sync::Arc::clone(&pool);
            tokio::spawn(async move { pool.acquire(60 * MIB, CopyPriority::Live, deadline).await })
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
        drop(held);
        let live = live.await.expect("live").expect("served first");
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(
            !background.is_finished(),
            "background waits behind the viewer"
        );
        drop(live);
        let background = background.await.expect("background").expect("then served");
        drop(background);
    }

    /// Once admitted, a viewer's copy grows to what it holds at once, past
    /// the budget if it must: it never pauses on another copy's hold.
    #[tokio::test(start_paused = true)]
    async fn a_live_copy_grows_past_the_budget() {
        let pool = CopyMemoryPool::with_ceiling(100 * MIB, 1000 * MIB);
        let other = pool
            .acquire(60 * MIB, CopyPriority::Live, Instant::now())
            .await
            .expect("other");
        let copy = pool
            .acquire(30 * MIB, CopyPriority::Live, Instant::now())
            .await
            .expect("copy");
        // Bounded: a live copy's growth that waited would hang here.
        tokio::time::timeout(Duration::from_secs(1), copy.resize(150 * MIB))
            .await
            .expect("granted at once, without waiting")
            .expect("granted");
        assert_eq!(pool.usage(), (210 * MIB, 100 * MIB));
        // And returns what it no longer holds, at once.
        copy.resize(20 * MIB).await.expect("shrunk");
        assert_eq!(pool.usage(), (80 * MIB, 100 * MIB));
        drop((other, copy));
        assert_eq!(pool.usage(), (0, 100 * MIB));
    }

    /// A gap fill's growth waits while it does not fit, and, even when it
    /// fits, while a viewer waits to be admitted. Alone in the pool it always
    /// grows, past the budget if need be.
    #[tokio::test(start_paused = true)]
    async fn background_growth_waits_and_yields_to_live() {
        let pool = CopyMemoryPool::with_ceiling(100 * MIB, 1000 * MIB);
        let fill = std::sync::Arc::new(
            pool.acquire(20 * MIB, CopyPriority::Background, Instant::now())
                .await
                .expect("fill"),
        );
        let viewer = pool
            .acquire(70 * MIB, CopyPriority::Live, Instant::now())
            .await
            .expect("viewer");
        let too_much = {
            let fill = std::sync::Arc::clone(&fill);
            tokio::spawn(async move { fill.resize(40 * MIB).await })
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!too_much.is_finished(), "40 + 70 does not fit");
        too_much.abort();
        let _ = too_much.await;
        // A viewer arrives and waits for room the first viewer holds.
        let arriving = {
            let pool = std::sync::Arc::clone(&pool);
            tokio::spawn(async move {
                pool.acquire(
                    20 * MIB,
                    CopyPriority::Live,
                    Instant::now() + Duration::from_secs(60),
                )
                .await
            })
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!arriving.is_finished(), "70 + 20 + 20 does not fit");
        let fitting = {
            let fill = std::sync::Arc::clone(&fill);
            tokio::spawn(async move { fill.resize(25 * MIB).await })
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(
            !fitting.is_finished(),
            "75 + 20 fits the budget, but the waiting viewer goes first"
        );
        drop(viewer);
        let second = arriving.await.expect("arrival").expect("viewer");
        fitting.await.expect("grow").expect("then the fill grows");
        assert_eq!(pool.usage(), (45 * MIB, 100 * MIB));
        drop(second);
        // Alone, it grows past the budget.
        fill.resize(300 * MIB)
            .await
            .expect("a sole holder always grows");
        assert_eq!(pool.usage(), (300 * MIB, 100 * MIB));
    }

    /// A gap fill whose wait to grow is abandoned (its phase stopped) leaves
    /// no claim behind that would hold back later background arrivals.
    #[tokio::test(start_paused = true)]
    async fn an_abandoned_growth_releases_its_place() {
        let pool = CopyMemoryPool::with_ceiling(100 * MIB, 1000 * MIB);
        let viewer = pool
            .acquire(90 * MIB, CopyPriority::Live, Instant::now())
            .await
            .expect("viewer");
        let fill = std::sync::Arc::new(
            pool.acquire(10 * MIB, CopyPriority::Background, Instant::now())
                .await
                .expect("fill"),
        );
        let stop = tokio_util::sync::CancellationToken::new();
        let growing = {
            let (fill, stop) = (std::sync::Arc::clone(&fill), stop.clone());
            tokio::spawn(async move {
                tokio::select! {
                    () = stop.cancelled() => None,
                    grown = fill.resize(50 * MIB) => Some(grown),
                }
            })
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
        stop.cancel();
        assert!(growing.await.expect("grow").is_none(), "stop ends the wait");
        drop((viewer, fill));
        assert!(pool
            .acquire(10 * MIB, CopyPriority::Background, Instant::now())
            .await
            .is_ok());
    }

    /// Nothing is charged past the node's own memory: such a copy cannot run
    /// here at all, which is the input limit, not busy.
    #[tokio::test(start_paused = true)]
    async fn a_copy_over_the_node_ceiling_is_refused_as_too_large() {
        use super::CopyMemoryRefusal;
        let pool = CopyMemoryPool::with_ceiling(100 * MIB, 200 * MIB);
        assert_eq!(
            pool.acquire(300 * MIB, CopyPriority::Live, Instant::now())
                .await
                .err(),
            Some(CopyMemoryRefusal::OverCeiling)
        );
        let copy = pool
            .acquire(50 * MIB, CopyPriority::Live, Instant::now())
            .await
            .expect("copy");
        assert_eq!(
            copy.resize(300 * MIB).await,
            Err(CopyMemoryRefusal::OverCeiling)
        );
        assert_eq!(pool.usage(), (50 * MIB, 100 * MIB));
    }

    /// Two gap fills that each hold memory and each need more than fits
    /// would wait on each other forever: a fill frees memory only by reading
    /// more. When every holder waits to grow, the oldest grower goes; the
    /// other grows once it finishes.
    #[tokio::test(start_paused = true)]
    async fn two_growing_fills_cannot_deadlock() {
        let pool = CopyMemoryPool::with_ceiling(100 * MIB, 1000 * MIB);
        let first = std::sync::Arc::new(
            pool.acquire(40 * MIB, CopyPriority::Background, Instant::now())
                .await
                .expect("first"),
        );
        let second = std::sync::Arc::new(
            pool.acquire(40 * MIB, CopyPriority::Background, Instant::now())
                .await
                .expect("second"),
        );
        let older = {
            let first = std::sync::Arc::clone(&first);
            tokio::spawn(async move { first.resize(80 * MIB).await })
        };
        tokio::time::sleep(Duration::from_millis(10)).await;
        let newer = {
            let second = std::sync::Arc::clone(&second);
            tokio::spawn(async move { second.resize(80 * MIB).await })
        };
        tokio::time::timeout(Duration::from_secs(1), older)
            .await
            .expect("the oldest grower is not left waiting")
            .expect("grow")
            .expect("grown");
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!newer.is_finished(), "the other waits for room");
        drop(first);
        tokio::time::timeout(Duration::from_secs(1), newer)
            .await
            .expect("then the other grows")
            .expect("grow")
            .expect("grown");
    }

    /// A viewer's copy always grows, but never past what the node holds in
    /// all: growth that would push the total past the node's memory waits for
    /// another copy to finish, rather than exhaust the node. Only a copy that
    /// could not fit the node even alone is too large.
    #[tokio::test(start_paused = true)]
    async fn live_growth_is_bounded_by_the_nodes_total_memory() {
        use super::CopyMemoryRefusal;
        let pool = CopyMemoryPool::with_ceiling(100 * MIB, 300 * MIB);
        let other = pool
            .acquire(90 * MIB, CopyPriority::Live, Instant::now())
            .await
            .expect("other");
        let copy = std::sync::Arc::new(
            pool.acquire(10 * MIB, CopyPriority::Live, Instant::now())
                .await
                .expect("copy"),
        );
        copy.resize(200 * MIB)
            .await
            .expect("past the budget, within the node");
        let growing = {
            let copy = std::sync::Arc::clone(&copy);
            tokio::spawn(async move { copy.resize(250 * MIB).await })
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(
            !growing.is_finished(),
            "200 + 90 + 50 would pass the node's 300: it waits"
        );
        assert_eq!(pool.usage(), (290 * MIB, 100 * MIB));
        drop(other);
        tokio::time::timeout(Duration::from_secs(1), growing)
            .await
            .expect("once the node has room")
            .expect("grow")
            .expect("grown");
        assert_eq!(
            copy.resize(301 * MIB).await,
            Err(CopyMemoryRefusal::OverCeiling),
            "more than the node holds even alone"
        );
    }

    /// A node whose memory cannot be read bounds its copies by the budget's
    /// own source, eight times the budget, never by nothing; a budget
    /// override above the node's memory is held to it.
    #[test]
    fn the_ceiling_is_the_node_or_the_budgets_own_share() {
        use super::{node_ceiling, NODE_SHARE};
        assert_eq!(node_ceiling(Some(64 * MIB), 8 * MIB), (64 * MIB, true));
        assert_eq!(node_ceiling(None, 8 * MIB), (8 * MIB * NODE_SHARE, false));
        let unread = CopyMemoryPool::on_node(8 * MIB, None);
        assert_eq!(unread.usage(), (0, 8 * MIB));
        assert_eq!(unread.ceiling, 8 * MIB * NODE_SHARE);
        let clamped = CopyMemoryPool::on_node(512 * MIB, Some(256 * MIB));
        assert_eq!(clamped.usage(), (0, 256 * MIB));
        assert_eq!(clamped.ceiling, 256 * MIB);
    }

    #[test]
    fn an_override_names_its_unit() {
        use super::parse_bytes;
        assert_eq!(parse_bytes("2147483648"), Some(2 << 30));
        assert_eq!(parse_bytes(" 2G "), Some(2 << 30));
        assert_eq!(parse_bytes("2GiB"), Some(2 << 30));
        assert_eq!(parse_bytes("512m"), Some(512 << 20));
        assert_eq!(parse_bytes("2GB"), Some(2_000_000_000));
        assert_eq!(parse_bytes("0"), None);
        assert_eq!(parse_bytes("2 gigs"), None);
        assert_eq!(parse_bytes(""), None);
    }

    /// Accounting cannot drift: a copy that dies returns its memory, and a
    /// waiter whose start was abandoned gives up its place in line.
    #[tokio::test(start_paused = true)]
    async fn a_dead_copy_and_an_abandoned_wait_leave_nothing_behind() {
        let pool = CopyMemoryPool::new(100 * MIB);
        let held = pool
            .acquire(90 * MIB, CopyPriority::Live, Instant::now())
            .await
            .expect("held");
        let abandoned = {
            let pool = std::sync::Arc::clone(&pool);
            tokio::spawn(async move {
                pool.acquire(
                    50 * MIB,
                    CopyPriority::Live,
                    Instant::now() + Duration::from_secs(600),
                )
                .await
            })
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
        abandoned.abort();
        let _ = abandoned.await;
        // The copy dies: its permit is dropped with its mux.
        let copy = std::thread::spawn(move || drop(held));
        copy.join().expect("copy ended");
        assert_eq!(pool.usage(), (0, 100 * MIB));
        // Nothing still waits ahead of a new copy.
        let next = pool
            .acquire(50 * MIB, CopyPriority::Live, Instant::now())
            .await
            .expect("the line is empty");
        assert_eq!(pool.usage(), (50 * MIB, 100 * MIB));
        drop(next);
    }
}
