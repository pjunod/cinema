//! What a producer should be doing right now.
//!
//! Companion to [`crate::titlestore`] (what exists) — this decides what to
//! make next, and it is deliberately pure: a function of the attached readers'
//! demand and the manifest, with no processes, no clock, and no disk. The loop
//! that carries the decision out lives in the transcode manager, and it does
//! nothing this module has not already decided.
//!
//! Purity is the point rather than a style preference. Today's equivalent —
//! `apply_ahead_window` — reads demand from a per-session *fetch ratchet*,
//! which means the answer depends on what a client happened to have downloaded,
//! and the awkward cases (two readers, one far behind; a seek past the
//! frontier; a reader that stopped fetching because it is paused) are only
//! reachable through a live session. Under the VOD presentation demand comes
//! from *requests* against film-time indexes, which is a small enough thing to
//! decide in one place and test exhaustively.
//!
//! Plan §2.4 is the contract: produce while `materialized_through <
//! max(attached demand frontiers) + AHEAD_HORIZON`, suspend beyond it, and
//! reposition when a demanded segment is more than `REPOSITION_GAP` ahead of
//! where the producer is — closer than that, catching up at ≥2× realtime is
//! cheaper than a pipeline restart.
//!
//! One rule sits above all of that, and it is the one review caught this
//! module getting wrong: **a blocked request outranks the ahead window.**
//! Under §2.3 a segment GET blocks until the bytes exist or the client's own
//! first-byte deadline fires, so a reader waiting on a segment is the only
//! demand here with a clock running against it. The first cut of this module
//! served the lowest hole at or above any reader's back-window floor, which is
//! a segment nobody had asked for — so a reader blocked at index 200 could
//! watch the producer walk backwards to refill an evicted index 5 it might
//! rewind into some day, and time out while it did.

use crate::titlestore::{Manifest, ReaderWindow};

/// How far ahead of the furthest demand a producer may run before it is
/// suspended. Today's ahead-window value in film-time terms; ledger D9 keeps
/// the number so the M7 comparison is not confounded by a retune.
pub const AHEAD_HORIZON_SECONDS: u32 = 180;

/// Once stopped for [`Hold::Ahead`], resume only after the lead has drained
/// to this low-water mark. This turns per-segment stop/resume churn into a
/// useful burst while preserving the original 180-second entry line.
pub const AHEAD_RESUME_SECONDS: u32 = 90;

/// How far past [`AHEAD_RESUME_SECONDS`] a running encoder's lead must reach
/// before it gives its permit to a queued live start.
///
/// The hysteresis that keeps an early yield from churning. A yielded producer
/// re-admits at the low-water mark, so without the margin it would be
/// yieldable again one segment after it resumed; with it, every early yield
/// is paid for by at least this much film produced since the last restart.
pub const AHEAD_YIELD_MARGIN_SECONDS: u32 = 30;

/// Beyond this, restarting the pipeline at the demanded boundary beats letting
/// it read forward. Under it, a copy pipe running at several times realtime
/// closes the gap faster than a process can start.
pub const REPOSITION_GAP_SECONDS: u32 = 60;

/// One attached reader's demand, in plan indexes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Demand {
    /// The segment this reader's in-flight GET or admitted, bounded quality
    /// preparation request is waiting on, if it has one.
    ///
    /// This is a *request*, not a guess about what it might want: the
    /// connection is open, the response has not started, and the client's
    /// first-byte deadline is counting down. It is the only field here that
    /// can make a producer move against the ahead window, and the only one
    /// that can make it move backwards.
    pub blocked_on: Option<u32>,
    /// The reader's current playback anchor. Accepted control owns this
    /// position; GET order and speculative prefetch do not advance it.
    pub frontier: u32,
    /// This admitted request is nearest to the reader's accepted playback or
    /// preparation anchor inside its current buffer window.
    /// Other admitted GETs remain owed, but cannot make an abandoned seek
    /// destination outrank the one the viewer has just selected.
    pub foreground: bool,
    /// A bounded, admitted quality preparation needs this boundary directly;
    /// it cannot spend the ordinary copy restart horizon encoding old gaps.
    pub bounded_preparation: bool,
    pub arrival_order: Option<u64>,
    /// This reader's player is waiting for the rendition's init object, which
    /// comes before any segment it could ask for. No index names that wait,
    /// so it moves no producer; it does make a full working set somebody's
    /// problem now, exactly as a blocked segment GET does.
    pub opening: bool,
}

impl Demand {
    /// A reader that is ahead-filling: it has everything it has asked for and
    /// is not waiting on anything.
    pub fn idle_at(frontier: u32) -> Demand {
        Demand {
            blocked_on: None,
            frontier,
            foreground: false,
            bounded_preparation: false,
            arrival_order: None,
            opening: false,
        }
    }

    /// A reader whose open GET is waiting on `index`.
    pub fn waiting_on(index: u32) -> Demand {
        Demand {
            blocked_on: Some(index),
            frontier: index,
            foreground: false,
            bounded_preparation: false,
            arrival_order: None,
            opening: false,
        }
    }
}

/// What the producer should do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Nothing is attached and nothing is owed. The producer may be reclaimed
    /// after its grace period.
    Idle,
    /// Keep producing forward from where it is.
    Produce { next: u32 },
    /// Stop until something changes. `reason` says which bound is holding it
    /// and what would release it, because the two are cleared by entirely
    /// different events and a log line saying only "suspended" cannot be acted
    /// on.
    Suspend { produced_through: u32, reason: Hold },
    /// A demanded segment is too far ahead to reach by reading forward.
    Reposition { to: u32 },
    /// Over the working-set budget with a reader waiting. Free `wanted` bytes
    /// before producing anything else.
    ///
    /// Distinct from [`Action::Suspend`] on purpose. Suspending here would
    /// park the producer against a bound that only *it* can clear, with a
    /// reader blocked on a segment behind it: eviction is what makes room, and
    /// nothing else is going to run it.
    ///
    /// `wanted` clears the hold in one sweep. It is measured to the *release*
    /// line, not to the line that was crossed — freeing back to the budget
    /// leaves the producer exactly on it, and the next decision asks for the
    /// other half anyway. One round trip, not two, and no chance of a
    /// free-one-produce-one cycle that runs for the length of a film.
    MakeRoom { wanted: u64 },
}

/// Why a producer is stopped, and what would start it again.
///
/// The reason is not decoration. The two holds are cleared by entirely
/// different events — a reader advancing, or somebody else on the node
/// releasing bytes — so a caller that waits on the wrong one waits forever,
/// and a log line saying only "suspended" cannot be acted on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Far enough ahead of every reader. Cleared by a reader advancing.
    Ahead { horizon: u32 },
    /// The node's working set is full and nobody here is waiting on a
    /// segment, so there is nothing to make room *for*. Cleared by another
    /// rendition releasing bytes, or by a reader arriving and turning this
    /// into [`Action::MakeRoom`].
    ///
    /// `free_bytes` is an amount to free, in the same units and measured the
    /// same way as [`Action::MakeRoom`]'s `wanted` — not a level to get under.
    /// Two adjacent answers from one function handing a caller two different
    /// meanings under names that both read as byte counts is how a caller
    /// frees five gigabytes of a hundred and wonders why the hold stands.
    WorkingSetFull { free_bytes: u64 },
    /// Over the budget with a reader waiting and **nothing evictable** — every
    /// remaining segment is either inside a reader's window or belongs to an
    /// admitted rendition, which by rule never gives one up.
    ///
    /// A real stall, and the reason [`Action::MakeRoom`] is not simply
    /// repeated: asking again with identical inputs gets the identical answer
    /// while the blocked reader's deadline runs out. Only something outside
    /// this rendition clears it, and somebody has to be told.
    NoRoom { wanted: u64 },
}

/// Everything the decision needs that is not the manifest.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    /// The highest index this producer has materialized in its current run.
    /// `None` before it has produced anything.
    pub produced_through: Option<u32>,
    /// Where the current process was started or repositioned to, if there is
    /// one at all.
    ///
    /// Not the same fact as `produced_through`, and conflating the two is an
    /// infinite loop rather than an inaccuracy. A producer repositioned to 300
    /// has produced nothing *yet*, so a scheduler reading only
    /// `produced_through` sees a producer that has never made anything, tells
    /// it to reposition to 300, and gets back a producer that has produced
    /// nothing and is positioned at 300 — forever, killing and respawning
    /// ffmpeg in a tight loop while a reader waits on a segment nobody is
    /// making.
    pub positioned_at: Option<u32>,
    /// Segments per second of film, used only to turn the two horizons from
    /// seconds into indexes. Taken from the plan rather than assumed, because
    /// a copy rendition's segments are 6–15 s and a transcode rendition's are
    /// 2 s, and a horizon expressed in segments would mean two different
    /// things on the two paths.
    pub seconds_per_segment: f64,
    /// The rendition is latched in an ahead hold. This is deliberately not
    /// [`WorkingSet::held`]: an ahead stop must not lower the disk-pressure
    /// entry line, and the latch survives a process yielded to a live waiter.
    pub ahead_held: bool,
    /// A new viewer's live start is queued for capacity the encoder permit
    /// this producer holds would satisfy.
    ///
    /// Viewers come first and speculative ahead-fill is the lowest-priority
    /// work on the node, so while such a start waits, a running producer whose
    /// lead is past [`AHEAD_RESUME_SECONDS`] plus [`AHEAD_YIELD_MARGIN_SECONDS`]
    /// reaches its ahead hold now rather than at the horizon, and
    /// `prodexec::yield_step` turns that stop into a yield. Its reader keeps
    /// the lead it has; the latch then re-admits it at the low-water mark like
    /// any yielded producer. False for a producer that holds no permit, for a
    /// waiter the release would not admit, and for another yielded
    /// producer's re-admission — those wait for the horizon, as before.
    pub permit_wanted: bool,
    /// The node's working set, across every rendition — not this one's.
    ///
    /// A producer inside its ahead horizon can still be the one filling the
    /// disk, and a bound only this rendition can see would let it. The same
    /// reasoning `transcode`'s global scratch cap is built on.
    pub working_set: WorkingSet,
}

/// The node-wide working-set budget, and where it currently stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorkingSet {
    pub used_bytes: u64,
    /// The node-wide budget. **Zero means not configured**, and therefore
    /// never holds anything.
    ///
    /// This repo's idiom — `playback.vod_index_mins` reads 0 as off — and the
    /// only safe reading here: taking a zero as "no bytes allowed" stops every
    /// producer on the node the moment a setting is missing or misparsed.
    ///
    /// Carries one obligation into M3. When this is exposed through
    /// `/api/v1/settings`, validation must refuse a parsed zero from an
    /// operator who meant "no working set" and offer a small floor instead, so
    /// the config error stays impossible rather than merely documented. The
    /// two zeroes mean opposite things and only the caller knows which it got.
    pub budget_bytes: u64,
    /// Whether the producer is already stopped for this bound.
    ///
    /// Load-bearing, and the reason this is not simply `used > budget`.
    /// Entering at the budget and leaving at half of it is what stops a
    /// producer sitting exactly on the line from suspending and resuming once
    /// per segment for the length of a film — the same hysteresis
    /// `transcode::ahead_hold` applies to the scratch caps, for the same
    /// reason.
    pub held: bool,
}

impl WorkingSet {
    /// Bytes that must be freed to clear the hold, or `None` when there is
    /// room.
    ///
    /// Two lines, not one. Whether the producer is *over* is judged against
    /// the budget when it is running and against half the budget once it is
    /// held — that hysteresis is what stops a producer sitting on the line
    /// from suspending and resuming once per segment for the length of a film.
    /// But the amount to free is always measured to the *release* line, so one
    /// sweep clears the hold: freeing back to the budget lands exactly on it,
    /// and the very next decision asks for the other half.
    fn over_by(&self) -> Option<u64> {
        if self.budget_bytes == 0 {
            return None;
        }
        let release = self.release_limit();
        let enter = if self.held {
            release
        } else {
            self.budget_bytes
        };
        (self.used_bytes > enter).then(|| self.used_bytes.saturating_sub(release))
    }

    pub fn release_limit(&self) -> u64 {
        self.budget_bytes / 2
    }
}

impl Position {
    /// The next index this process will write if it is simply left alone.
    ///
    /// `None` means there is no process. This is the quantity every
    /// reposition decision is actually about: whether the segment that is
    /// wanted can be arrived at by carrying on, or whether the pipeline has to
    /// move.
    fn reach(&self) -> Option<u32> {
        match self.produced_through {
            Some(through) => Some(through.saturating_add(1)),
            None => self.positioned_at,
        }
    }

    fn horizon_segments(&self, seconds: u32) -> u32 {
        let per = if self.seconds_per_segment > 0.0 {
            self.seconds_per_segment
        } else {
            1.0
        };
        ((f64::from(seconds) / per).ceil() as u32).max(1)
    }
}

/// Decide what one producer should do.
///
/// `demands` is every attached reader. An empty slice means nothing is
/// attached, which is [`Action::Idle`] however much of the rendition exists —
/// a producer with no reader is spending the machine on nobody.
pub fn decide(
    manifest: &Manifest,
    demands: &[Demand],
    position: Position,
    readers: &[ReaderWindow],
) -> Action {
    if demands.is_empty() {
        return Action::Idle;
    }
    let Some(furthest) = demands.iter().map(|demand| demand.frontier).max() else {
        return Action::Idle;
    };
    let horizon = position.horizon_segments(AHEAD_HORIZON_SECONDS);
    let resume = position.horizon_segments(AHEAD_RESUME_SECONDS);
    let reposition = position.horizon_segments(REPOSITION_GAP_SECONDS);
    // The line above which an ahead-fill producer stops short of the
    // horizon: the low-water mark once latched, the low-water mark plus the
    // yield margin while a new start wants this permit.
    let early_line = if position.ahead_held {
        Some(resume)
    } else if position.permit_wanted {
        Some(resume.saturating_add(position.horizon_segments(AHEAD_YIELD_MARGIN_SECONDS)))
    } else {
        None
    };

    // Owed right now: the segments open requests are waiting on and the store
    // does not have. An index off the end of the plan is dropped rather than
    // chased — that request is a 404 the reader is owed instead of bytes, and
    // it is the delivery path's answer to give, not the producer's.
    let mut owed: Vec<u32> = demands
        .iter()
        .filter_map(|demand| demand.blocked_on)
        .filter(|index| {
            manifest
                .state(*index)
                .is_some_and(|state| !state.is_materialized())
        })
        .collect();
    owed.sort_unstable();
    owed.dedup();

    // The working set is a disk, and a full one cannot be produced into for
    // whoever is waiting. It outranks the blocked reader for that reason and
    // no other — so it gates *work*, and only work. A producer with nothing to
    // do is not the one holding the bytes, and holding its process open
    // against a bound it cannot clear is the same mistake as suspending a
    // producer with no readers.
    let pressure = position.working_set.over_by();

    if !owed.is_empty() {
        if let Some(wanted) = pressure {
            // Somebody is blocked, so suspending parks the producer against a
            // bound only it can clear while a reader waits on a segment behind
            // it. Eviction is what makes room and nothing else will run it —
            // unless there is nothing to evict, which is a stall and has to be
            // said rather than spun on.
            return make_room_for(manifest, &owed, position, readers, wanted);
        }
        let mut foreground = demands
            .iter()
            .filter(|demand| demand.foreground)
            .filter_map(|demand| demand.blocked_on)
            .filter(|index| owed.binary_search(index).is_ok())
            .collect::<Vec<_>>();
        foreground.sort_unstable();
        foreground.dedup();
        // Keep every admitted request in `owed` for capacity protection. Only
        // select the next producer move from the current playback windows;
        // old requests resume when these are served or end by their deadline.
        let candidates = if foreground.is_empty() {
            &owed
        } else {
            &foreground
        };
        if let Some(oldest) = demands
            .iter()
            .filter(|demand| {
                demand
                    .blocked_on
                    .is_some_and(|index| candidates.binary_search(&index).is_ok())
            })
            .filter_map(|demand| Some((demand.arrival_order?, demand.blocked_on?)))
            .min()
        {
            // Each current viewer's nearest GET competes in admission order.
            // Opportunistic production near the current cursor must not let
            // one viewer's continuing prefetch starve a rewind by another.
            let restart_gap = if demands
                .iter()
                .any(|demand| demand.bounded_preparation && demand.blocked_on == Some(oldest.1))
            {
                0
            } else {
                reposition
            };
            return serve_blocked(manifest, &[oldest.1], position, restart_gap);
        }
        let selected = if foreground.is_empty() {
            &owed
        } else {
            &foreground
        };
        let restart_gap = if demands
            .iter()
            .any(|demand| demand.bounded_preparation && demand.blocked_on == Some(selected[0]))
        {
            0
        } else {
            reposition
        };
        return serve_blocked(manifest, selected, position, restart_gap);
    }

    // Nothing is blocked, so this is ahead-fill, and it runs *forward from the
    // producer* rather than from the lowest hole in the rendition. A hole
    // behind the producer that nobody is waiting on is not its business:
    // blocking GETs turn that hole into a request the instant anybody wants
    // it, and running backwards for it on spec is exactly what starved the
    // reader above.
    //
    // Unless that run is over and every reader is well past it. A run outlives
    // its viewer: the next one attaches to the same rendition further on, and
    // carrying on from where the last one stopped reads film no reader is
    // near, only to be killed by the new viewer's first request. Then it
    // starts at the nearest reader instead, as if that run had not happened.
    // A live run keeps its place: a viewer who has just gone back asks for one
    // segment at a time, and their frontier follows only later.
    let nearest = demands
        .iter()
        .map(|demand| demand.frontier)
        .min()
        .unwrap_or(furthest);
    let away = position.positioned_at.is_none()
        && position
            .reach()
            .is_some_and(|reach| nearest > reach.saturating_add(reposition));
    let (from, produced_through) = if away {
        (nearest, None)
    } else {
        (
            position.reach().unwrap_or(furthest),
            position.produced_through,
        )
    };
    let Some(gap) = manifest.next_gap(from) else {
        // Everything in front of every reader exists. Whether to stop depends
        // on how far past the furthest demand the producer has already run —
        // and not at all on the working set, which this producer is not adding
        // to.
        return stop(produced_through, furthest, horizon, early_line);
    };

    // A gap beyond the ahead horizon is not owed yet — that is what the
    // horizon means. Suspend rather than run to the end of a two-hour film for
    // a reader who has watched four minutes.
    if gap > furthest.saturating_add(horizon)
        || early_line.is_some_and(|line| {
            produced_through.is_some_and(|through| through > furthest.saturating_add(line))
        })
    {
        return stop(produced_through, furthest, horizon, early_line);
    }

    // A player waiting for the init is waiting for this very run to start,
    // though it has no segment to name yet. It is owed room like any other
    // blocked reader; treating it as ahead-fill starts nothing, frees nothing
    // and leaves its deadline to expire with no reason recorded.
    if let Some(wanted) = pressure.filter(|_| demands.iter().any(|demand| demand.opening)) {
        return make_room_for(manifest, &[gap], position, readers, wanted);
    }

    // There is real ahead-fill to do and no room to do it in. Nobody is
    // waiting, so the honest answer is to stop and let the bytes go to the
    // renditions that have readers blocked on them.
    if let Some(free_bytes) = pressure {
        return match position.produced_through {
            Some(through) => Action::Suspend {
                produced_through: through,
                reason: Hold::WorkingSetFull { free_bytes },
            },
            // Never produced anything, so there is no progress to report and
            // nothing of this rendition's to give up. `stop` answers `Idle`
            // for the same state and the same reason.
            None => Action::Idle,
        };
    }

    match position.reach() {
        // No process at all: it starts where it is needed, and starting is a
        // reposition whenever that is not the beginning.
        None => {
            if gap == 0 {
                Action::Produce { next: 0 }
            } else {
                Action::Reposition { to: gap }
            }
        }
        Some(reach) => {
            // `from` put the gap at or ahead of where this process will write
            // next, so the only question left is whether reading to it beats
            // restarting there.
            if gap > reach.saturating_add(reposition) {
                Action::Reposition { to: gap }
            } else {
                Action::Produce { next: gap }
            }
        }
    }
}

/// Over the budget with somebody waiting: sweep this rendition's own media if
/// any can go, and otherwise say that nothing here can. `owed` is non-empty.
fn make_room_for(
    manifest: &Manifest,
    owed: &[u32],
    position: Position,
    readers: &[ReaderWindow],
    wanted: u64,
) -> Action {
    if manifest.has_evictable(owed, readers) {
        Action::MakeRoom { wanted }
    } else {
        Action::Suspend {
            produced_through: position.produced_through.unwrap_or(owed[0]),
            reason: Hold::NoRoom { wanted },
        }
    }
}

/// Which owed segment this producer goes after, given where it is.
///
/// `owed` is sorted, deduplicated, and non-empty.
///
/// When the producer cannot reach any owed segment by reading forward, it
/// repositions to the *lowest* one rather than the nearest. That is the only
/// single move that can serve every waiting reader without a second restart:
/// producing forward from the lowest sweeps through the rest, while starting
/// anywhere else strands everyone below it indefinitely. A spread too wide for
/// one producer to close is a signal to admission (ledger D12) that the
/// rendition needs a second one — it is not a reason for this one to thrash
/// between two readers, serving neither.
fn serve_blocked(manifest: &Manifest, owed: &[u32], position: Position, reposition: u32) -> Action {
    let lowest = owed[0];
    let Some(reach) = position.reach() else {
        // No process at all. Starting anywhere but the beginning is itself a
        // reposition.
        return if lowest == 0 {
            Action::Produce { next: 0 }
        } else {
            Action::Reposition { to: lowest }
        };
    };
    match owed.iter().copied().find(|index| *index >= reach) {
        // Near enough ahead that a copy pipe at several times realtime gets
        // there before a new process finishes starting. What it produces
        // *next* is still its own next gap — reading forward to the target
        // means making everything on the way, minus whatever already exists.
        Some(target) if target <= reach.saturating_add(reposition) => {
            let next = manifest.next_gap(reach).unwrap_or(target).min(target);
            Action::Produce { next }
        }
        // Everything owed is behind the producer, or further ahead than a
        // restart costs. Either way the pipeline moves.
        _ => Action::Reposition { to: lowest },
    }
}

/// Suspend if the producer has run past the ahead horizon — or past the
/// earlier line, when one applies — idle if it simply has nothing to do.
fn stop(
    produced_through: Option<u32>,
    furthest: u32,
    horizon: u32,
    early_line: Option<u32>,
) -> Action {
    match produced_through {
        Some(through)
            if through >= furthest.saturating_add(horizon)
                || early_line.is_some_and(|line| through > furthest.saturating_add(line)) =>
        {
            Action::Suspend {
                produced_through: through,
                reason: Hold::Ahead { horizon },
            }
        }
        _ => Action::Idle,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plurx_core::fmp4::{CutClass, CutPolicy};
    use plurx_core::segplan::{plan_copy, FragmentIndex, IndexRow, SourceIdentity, TrackDurations};

    /// 7 s segments, so the 180 s horizon is 26 of them and the 60 s
    /// reposition gap is 9 — numbers small enough to reason about and unequal
    /// enough that a test cannot pass by confusing the two.
    fn manifest(entries: usize) -> Manifest {
        let mut rows = Vec::new();
        let mut dts = 0u64;
        for i in 0..entries * 4 {
            let duration = if i % 2 == 0 { 28_016 } else { 28_032 };
            rows.push(IndexRow {
                dts,
                first_cto: None,
                duration,
                bytes: 100_000,
                video_bytes: 99_400,
                class: CutClass::CleanIdr,
            });
            dts += duration;
        }
        let index = FragmentIndex::new(
            16_000,
            rows,
            "sha",
            SourceIdentity::new(1, 1, "fingerprint"),
        );
        let policy = CutPolicy::new(6, 2, 64 * 1024 * 1024, 15, 16_000);
        let ms = (dts * 1000 / 16_000) as i64;
        Manifest::new(plan_copy(
            &index,
            &policy,
            &TrackDurations {
                video_ms: ms,
                audio_ms: ms,
                audio_bits_per_second: 256_000,
            },
        ))
    }

    fn position(through: Option<u32>) -> Position {
        Position {
            produced_through: through,
            // A producer that has produced something is positioned where it
            // started; the tests that care about the distinction set this
            // themselves.
            positioned_at: through.map(|_| 0),
            seconds_per_segment: 7.0,
            ahead_held: false,
            permit_wanted: false,
            working_set: WorkingSet::default(),
        }
    }

    /// A process that exists and is positioned at `at`, having produced
    /// nothing yet — what a freshly repositioned producer actually looks like.
    fn positioned(at: u32) -> Position {
        Position {
            produced_through: None,
            positioned_at: Some(at),
            ..position(None)
        }
    }

    #[test]
    fn bounded_quality_preparation_repositions_an_already_running_producer() {
        let manifest = manifest(200);
        let mut preparation = Demand::waiting_on(15);
        preparation.foreground = true;
        let active = positioned(10);
        assert_eq!(
            decide(&manifest, &[preparation], active, &[]),
            Action::Produce { next: 10 },
            "ordinary nearby GET reads forward"
        );
        preparation.bounded_preparation = true;
        assert_eq!(
            decide(&manifest, &[waiting(3), preparation], active, &[]),
            Action::Reposition { to: 15 },
            "bounded preparation starts at its own boundary"
        );
        assert_eq!(
            decide(&manifest, &[preparation], positioned(15), &[]),
            Action::Produce { next: 15 },
            "a repositioned producer is not restarted repeatedly"
        );
        let mut foreign = Demand::waiting_on(12);
        foreign.foreground = true;
        foreign.arrival_order = Some(1);
        assert_eq!(
            decide(&manifest, &[preparation, foreign], active, &[]),
            Action::Produce { next: 10 },
            "another viewer keeps ordinary policy and ordered priority"
        );
        preparation.bounded_preparation = false;
        assert_eq!(
            decide(&manifest, &[preparation], active, &[]),
            Action::Produce { next: 10 },
            "settled preparation restores ordinary policy"
        );
    }

    #[test]
    fn current_playback_beats_both_an_old_low_wait_and_later_far_prefetch() {
        let manifest = manifest(200);
        let mut current = Demand::waiting_on(90);
        current.foreground = true;
        assert_eq!(
            decide(
                &manifest,
                &[waiting(3), current, waiting(180)],
                position(None),
                &[]
            ),
            Action::Reposition { to: 90 }
        );
        // A backward seek is equally authoritative; no numeric or arrival
        // ordering heuristic can substitute for accepted playback intent.
        current.blocked_on = Some(3);
        current.frontier = 3;
        assert_eq!(
            decide(
                &manifest,
                &[waiting(90), current, waiting(180)],
                positioned(90),
                &[]
            ),
            Action::Reposition { to: 3 }
        );
        // The old admitted requests remain owed once current work settles.
        assert_eq!(
            decide(&manifest, &[waiting(90), waiting(180)], position(None), &[]),
            Action::Reposition { to: 90 }
        );
    }

    #[test]
    fn continuing_forward_fetches_cannot_starve_another_viewers_rewind() {
        let manifest = manifest(200);
        let first_viewer = Demand {
            blocked_on: Some(90),
            frontier: 90,
            foreground: true,
            bounded_preparation: false,
            arrival_order: Some(1),
            opening: false,
        };
        let rewind_viewer = Demand {
            blocked_on: Some(3),
            frontier: 3,
            foreground: true,
            bounded_preparation: false,
            arrival_order: Some(2),
            opening: false,
        };
        assert_eq!(
            decide(
                &manifest,
                &[first_viewer, rewind_viewer],
                positioned(90),
                &[]
            ),
            Action::Produce { next: 90 }
        );
        let next_forward_get = Demand {
            blocked_on: Some(91),
            frontier: 91,
            foreground: true,
            bounded_preparation: false,
            arrival_order: Some(3),
            opening: false,
        };
        assert_eq!(
            decide(
                &manifest,
                &[next_forward_get, rewind_viewer],
                positioned(90),
                &[]
            ),
            Action::Reposition { to: 3 }
        );
    }

    /// The same position, under a working set of `used` against `budget`.
    fn under_pressure(through: Option<u32>, used: u64, budget: u64, held: bool) -> Position {
        Position {
            working_set: WorkingSet {
                used_bytes: used,
                budget_bytes: budget,
                held,
            },
            ..position(through)
        }
    }

    /// A reader that has everything it has asked for.
    fn demand(frontier: u32) -> Demand {
        Demand::idle_at(frontier)
    }

    /// A reader with an open GET waiting on `index`.
    fn waiting(index: u32) -> Demand {
        Demand::waiting_on(index)
    }

    #[test]
    fn no_readers_means_no_production_however_empty_the_rendition_is() {
        let manifest = manifest(40);
        assert_eq!(decide(&manifest, &[], position(None), &[]), Action::Idle);
        assert_eq!(decide(&manifest, &[], position(Some(3)), &[]), Action::Idle);
    }

    #[test]
    fn a_fresh_rendition_starts_at_the_beginning() {
        let manifest = manifest(40);
        assert_eq!(
            decide(&manifest, &[demand(0)], position(None), &[]),
            Action::Produce { next: 0 }
        );
    }

    #[test]
    fn a_producer_fills_the_next_gap_forward() {
        let mut manifest = manifest(40);
        for index in 0..5 {
            manifest.materialize(index, 1_000, 0);
        }
        assert_eq!(
            decide(&manifest, &[demand(6)], position(Some(4)), &[]),
            Action::Produce { next: 5 }
        );
    }

    #[test]
    fn demand_is_the_furthest_of_every_attached_reader() {
        let mut manifest = manifest(40);
        for index in 0..5 {
            manifest.materialize(index, 1_000, 0);
        }
        // One reader at the start, one well ahead: the near one does not hold
        // the producer back, and the far one does not strand the near one.
        let action = decide(&manifest, &[demand(0), demand(20)], position(Some(4)), &[]);
        assert_eq!(action, Action::Produce { next: 5 });
    }

    #[test]
    fn a_producer_far_past_every_reader_suspends() {
        let mut manifest = manifest(60);
        for index in 0..40 {
            manifest.materialize(index, 1_000, 0);
        }
        // 180 s at 7 s a segment is 26 segments; a reader at 2 with the
        // producer through 40 is past the horizon.
        match decide(&manifest, &[demand(2)], position(Some(40)), &[]) {
            Action::Suspend {
                produced_through,
                reason: Hold::Ahead { horizon },
            } => {
                assert_eq!(produced_through, 40);
                assert_eq!(horizon, 26);
            }
            other => panic!("expected suspension, got {other:?}"),
        }
    }

    #[test]
    fn a_producer_stopped_for_ahead_does_not_resume_one_segment_later() {
        let mut manifest = manifest(80);
        for index in 0..=25 {
            manifest.materialize(index, 1_000, 0);
        }
        assert!(matches!(
            decide(
                &manifest,
                &[demand(0)],
                Position {
                    ahead_held: true,
                    ..position(Some(25))
                },
                &[]
            ),
            Action::Suspend {
                reason: Hold::Ahead { .. },
                ..
            }
        ));
    }

    #[test]
    fn a_producer_stopped_for_ahead_resumes_at_the_low_water_mark() {
        let mut manifest = manifest(80);
        for index in 0..=13 {
            manifest.materialize(index, 1_000, 0);
        }
        assert_eq!(
            decide(
                &manifest,
                &[demand(0)],
                Position {
                    ahead_held: true,
                    ..position(Some(13))
                },
                &[]
            ),
            Action::Produce { next: 14 }
        );
    }

    #[test]
    fn the_first_stop_is_still_at_the_horizon() {
        let mut manifest = manifest(80);
        for index in 0..=25 {
            manifest.materialize(index, 1_000, 0);
        }
        assert_eq!(
            decide(&manifest, &[demand(0)], position(Some(25)), &[]),
            Action::Produce { next: 26 }
        );
        manifest.materialize(26, 1_000, 0);
        assert!(matches!(
            decide(&manifest, &[demand(0)], position(Some(26)), &[]),
            Action::Suspend {
                reason: Hold::Ahead { .. },
                ..
            }
        ));
    }

    #[test]
    fn a_blocked_request_ignores_the_low_water_mark() {
        let mut manifest = manifest(80);
        for index in 0..=25 {
            manifest.materialize(index, 1_000, 0);
        }
        manifest.evict(1);
        assert_eq!(
            decide(
                &manifest,
                &[waiting(1)],
                Position {
                    ahead_held: true,
                    ..position(Some(25))
                },
                &[]
            ),
            Action::Reposition { to: 1 }
        );
    }

    /// Lab F5 (2026-10-11): on a node whose budget fits one encode, a live
    /// start waited for the running producer's whole session, because a
    /// running producer only stops at the horizon. With a new start queued
    /// for its permit it stops at the low-water mark plus the yield margin.
    #[test]
    fn a_queued_live_start_brings_the_ahead_hold_down_to_the_yield_line() {
        // 7 s segments: low-water 13, margin 5, so the yield line is 18 and
        // the horizon 26.
        let mut manifest = manifest(80);
        for index in 0..=19 {
            manifest.materialize(index, 1_000, 0);
        }
        assert_eq!(
            decide(&manifest, &[demand(0)], position(Some(19)), &[]),
            Action::Produce { next: 20 },
            "nobody waiting: the producer runs on towards the horizon"
        );
        assert!(matches!(
            decide(
                &manifest,
                &[demand(0)],
                Position {
                    permit_wanted: true,
                    ..position(Some(19))
                },
                &[]
            ),
            Action::Suspend {
                produced_through: 19,
                reason: Hold::Ahead { .. },
            }
        ));
    }

    /// The hysteresis: a producer re-admitted at the low-water mark is not
    /// yieldable again until it has rebuilt the margin, so two viewers on one
    /// encoder cannot hand the permit back and forth a segment at a time.
    #[test]
    fn a_queued_live_start_waits_for_the_margin_and_never_takes_the_runway() {
        for through in [13, 14, 18] {
            let mut manifest = manifest(80);
            for index in 0..=through {
                manifest.materialize(index, 1_000, 0);
            }
            assert_eq!(
                decide(
                    &manifest,
                    &[demand(0)],
                    Position {
                        permit_wanted: true,
                        ..position(Some(through))
                    },
                    &[]
                ),
                Action::Produce { next: through + 1 },
                "a lead of {through} is inside the margin"
            );
        }
        // And a blocked request outranks it, as it outranks every hold.
        let mut manifest = manifest(80);
        for index in 0..=18 {
            manifest.materialize(index, 1_000, 0);
        }
        manifest.evict(1);
        assert_eq!(
            decide(
                &manifest,
                &[waiting(1)],
                Position {
                    permit_wanted: true,
                    ..position(Some(18))
                },
                &[]
            ),
            Action::Reposition { to: 1 }
        );
    }

    #[test]
    fn ahead_held_does_not_lower_the_working_set_line() {
        let manifest = manifest(80);
        let position = Position {
            ahead_held: true,
            ..under_pressure(None, 7_500, 10_000, false)
        };
        assert_eq!(
            decide(&manifest, &[demand(0)], position, &[]),
            Action::Produce { next: 0 }
        );
    }

    #[test]
    fn the_resume_line_is_seconds_not_segments() {
        let short = Position {
            seconds_per_segment: 2.0,
            ..position(None)
        };
        let long = Position {
            seconds_per_segment: 7.0,
            ..position(None)
        };
        assert_eq!(short.horizon_segments(AHEAD_RESUME_SECONDS), 45);
        assert_eq!(long.horizon_segments(AHEAD_RESUME_SECONDS), 13);
    }

    #[test]
    fn a_repositioned_producer_is_not_told_to_reposition_again() {
        // The respawn loop from the scheduler's side. A producer sent to 34
        // has produced nothing yet, and a `Position` that cannot tell that
        // from "never started" answers `Reposition { to: 34 }` to a producer
        // already sitting at 34 -- so the executor kills it, spawns an
        // identical one, and asks again. Forever, while the reader that
        // triggered the seek waits on a segment nobody is making.
        let mut manifest = manifest(80);
        for index in 0..30 {
            manifest.materialize(index, 1_000, i64::from(index));
        }
        assert_eq!(
            decide(&manifest, &[Demand::waiting_on(34)], positioned(34), &[]),
            Action::Produce { next: 34 }
        );
    }

    #[test]
    fn a_producer_positioned_short_of_what_is_owed_still_moves() {
        // The other half: `positioned_at` must not become a reason to leave a
        // producer where it cannot reach what is owed.
        let manifest = manifest(80);
        assert_eq!(
            decide(&manifest, &[Demand::waiting_on(70)], positioned(4), &[]),
            Action::Reposition { to: 70 }
        );
    }

    #[test]
    fn a_far_seek_repositions_rather_than_reading_forward() {
        let mut manifest = manifest(80);
        // Everything up to 34 exists — a second reader watched it, or an
        // earlier pass made it — so the only thing owed really is the far one.
        for index in 0..35 {
            manifest.materialize(index, 1_000, 0);
        }
        // The producer sits at 4. The request at 35 is 31 segments ahead, over
        // the 9-segment reposition gap, so a restart at the boundary beats
        // reading there.
        match decide(&manifest, &[waiting(35)], position(Some(4)), &[]) {
            Action::Reposition { to } => assert_eq!(to, 35),
            other => panic!("expected a reposition, got {other:?}"),
        }
    }

    #[test]
    fn a_near_seek_catches_up_rather_than_restarting() {
        let mut manifest = manifest(80);
        for index in 0..5 {
            manifest.materialize(index, 1_000, 0);
        }
        // Six segments ahead is inside the 9-segment gap: a copy pipe running
        // at several times realtime gets there before a new process would
        // finish starting.
        assert_eq!(
            decide(&manifest, &[waiting(10)], position(Some(4)), &[]),
            Action::Produce { next: 5 }
        );
    }

    #[test]
    fn a_rewind_into_an_evicted_stretch_repositions_backwards() {
        let mut manifest = manifest(60);
        for index in 0..30 {
            manifest.materialize(index, 1_000, 0);
        }
        manifest.evict(3);
        // Reading forward from 29 can never reach 3. This is the case a
        // fetch-ratchet demand model cannot express at all, which is why the
        // decision moved to requests — and note that it takes an actual
        // request to move the producer backwards, not merely a back window
        // that reaches down there.
        let readers = [Demand {
            blocked_on: Some(3),
            frontier: 30,
            foreground: false,
            bounded_preparation: false,
            arrival_order: None,
            opening: false,
        }];
        match decide(&manifest, &readers, position(Some(29)), &[]) {
            Action::Reposition { to } => assert_eq!(to, 3),
            other => panic!("expected a backwards reposition, got {other:?}"),
        }
    }

    #[test]
    fn a_hole_nobody_is_waiting_on_does_not_pull_the_producer_backwards() {
        // The regression this module was rewritten for. A reader is blocked at
        // 30 with its first-byte deadline running; an old segment at 3 was
        // evicted and is inside the same reader's back window, so it is a
        // segment the reader *could* ask for and has not.
        let mut manifest = manifest(60);
        for index in 0..30 {
            manifest.materialize(index, 1_000, 0);
        }
        manifest.evict(3);
        assert_eq!(
            decide(&manifest, &[waiting(30)], position(Some(29)), &[]),
            Action::Produce { next: 30 },
            "the open request outranks a hole nobody has asked for; serving \
             the hole first is how the waiting reader times out"
        );
    }

    /// A run that ended, or was reclaimed, having written through `through`.
    fn ended(through: u32) -> Position {
        Position {
            positioned_at: None,
            ..position(Some(through))
        }
    }

    #[test]
    fn a_viewer_past_the_last_run_is_not_filled_from_where_it_stopped() {
        // Measured in production: a film watched to 324 was resumed at 488.
        // Until the player's first request the new viewer was only a frontier,
        // so a producer was started at 325, and killed again for the request.
        let mut manifest = manifest(600);
        for index in 320..325 {
            manifest.materialize(index, 1_000, 0);
        }
        assert_eq!(
            decide(&manifest, &[demand(488)], ended(324), &[]),
            Action::Reposition { to: 488 }
        );
        // What the new viewer already has is not made again.
        for index in 488..491 {
            manifest.materialize(index, 1_000, 0);
        }
        assert_eq!(
            decide(&manifest, &[demand(488)], ended(324), &[]),
            Action::Reposition { to: 491 }
        );
        for index in 491..530 {
            manifest.materialize(index, 1_000, 0);
        }
        assert_eq!(
            decide(&manifest, &[demand(488)], ended(324), &[]),
            Action::Idle
        );
    }

    #[test]
    fn a_live_run_behind_a_stale_frontier_keeps_its_place() {
        // A viewer at 488 goes back to 300. The producer moved there for their
        // request, which is now served, and their frontier still says 488.
        // Between that segment and the next request nothing else holds the
        // producer there, and moving it away would restart it once a segment.
        let mut manifest = manifest(600);
        manifest.materialize(300, 1_000, 0);
        for index in 488..530 {
            manifest.materialize(index, 1_000, 0);
        }
        for live in [position(Some(300)), positioned(301)] {
            assert_eq!(
                decide(&manifest, &[demand(488)], live, &[]),
                Action::Produce { next: 301 },
                "{live:?}"
            );
        }
    }

    #[test]
    fn a_viewer_near_the_last_run_or_sharing_it_keeps_it() {
        let mut manifest = manifest(600);
        for index in 300..325 {
            manifest.materialize(index, 1_000, 0);
        }
        // Reading a few segments forward beats a restart.
        assert_eq!(
            decide(&manifest, &[demand(330)], position(Some(324)), &[]),
            Action::Produce { next: 325 }
        );
        // Somebody is still watching here; the far viewer asks when it needs to.
        assert_eq!(
            decide(
                &manifest,
                &[demand(310), demand(488)],
                position(Some(324)),
                &[]
            ),
            Action::Produce { next: 325 }
        );
    }

    #[test]
    fn a_run_that_ended_ahead_of_everyone_is_still_ahead() {
        // Two distant readers, each with a full window. The run stopped a
        // horizon past the further one; its end does not make the film between
        // them owed.
        let mut manifest = manifest(600);
        for index in (40..76).chain(200..231) {
            manifest.materialize(index, 1_000, 0);
        }
        assert!(matches!(
            decide(&manifest, &[demand(40), demand(200)], ended(230), &[]),
            Action::Idle | Action::Suspend { .. }
        ));
    }

    #[test]
    fn a_blocked_request_outranks_the_ahead_window() {
        // Two readers on one rendition: one ahead-filling near the start, one
        // blocked far ahead in a stretch an earlier pass already made — except
        // for the segment it is actually waiting on.
        let mut manifest = manifest(80);
        for index in 0..40 {
            manifest.materialize(index, 1_000, 0);
        }
        manifest.evict(38);
        // The ahead-fill reader at 2 puts the horizon at 28, so 38 is well
        // outside it. It is still owed: somebody is holding a connection open
        // for it.
        match decide(
            &manifest,
            &[demand(2), waiting(38)],
            position(Some(39)),
            &[],
        ) {
            Action::Reposition { to } => assert_eq!(to, 38),
            other => panic!("expected the blocked request to win, got {other:?}"),
        }
    }

    #[test]
    fn the_lowest_owed_segment_wins_when_no_single_move_serves_everyone() {
        // Readers blocked at 5 and at 60, producer at 30. Neither is reachable
        // by reading forward inside the reposition gap. Going to 5 is the only
        // move that can still sweep through both; going to 60 strands the
        // reader at 5 for good.
        let mut manifest = manifest(80);
        for index in 0..40 {
            manifest.materialize(index, 1_000, 0);
        }
        manifest.evict(5);
        match decide(
            &manifest,
            &[waiting(5), waiting(60)],
            position(Some(30)),
            &[],
        ) {
            Action::Reposition { to } => assert_eq!(to, 5),
            other => panic!("expected a reposition to the lowest owed, got {other:?}"),
        }
    }

    #[test]
    fn a_request_for_a_segment_that_already_exists_is_not_demand() {
        // A reader can be recorded as blocked a tick after the bytes landed.
        // That is a response about to be written, not work.
        let mut manifest = manifest(40);
        for index in 0..10 {
            manifest.materialize(index, 1_000, 0);
        }
        assert_eq!(
            decide(&manifest, &[waiting(4)], position(Some(9)), &[]),
            Action::Produce { next: 10 },
            "an already-materialized request must not drag the producer back"
        );
    }

    #[test]
    fn a_request_past_the_end_of_the_plan_is_not_the_producers_problem() {
        let mut manifest = manifest(20);
        let len = manifest.len() as u32;
        for index in 0..len {
            manifest.materialize(index, 1_000, 0);
        }
        // Off the end of the film: the delivery path owes that reader a 404,
        // and the producer must not go chasing an index that has no plan
        // entry.
        assert_eq!(
            decide(&manifest, &[waiting(len + 5)], position(Some(len - 1)), &[]),
            Action::Idle
        );
    }

    #[test]
    fn a_gap_past_the_horizon_is_not_owed_yet() {
        let mut manifest = manifest(80);
        for index in 0..5 {
            manifest.materialize(index, 1_000, 0);
        }
        manifest.evict(4);
        // Reader at 2, horizon 26, so nothing past 28 is owed. The gap at 4 is
        // owed; make it exist and the next gap is past the horizon.
        manifest.materialize(4, 1_000, 0);
        for index in 5..40 {
            manifest.materialize(index, 1_000, 0);
        }
        match decide(&manifest, &[demand(2)], position(Some(39)), &[]) {
            Action::Suspend { .. } => {}
            other => panic!("expected suspension past the horizon, got {other:?}"),
        }
    }

    #[test]
    fn a_complete_rendition_with_a_reader_inside_the_horizon_is_idle() {
        let mut manifest = manifest(20);
        for index in 0..manifest.len() as u32 {
            manifest.materialize(index, 1_000, 0);
        }
        assert_eq!(
            decide(&manifest, &[demand(2)], position(Some(3)), &[]),
            Action::Idle
        );
    }

    // ---- the working set -------------------------------------------------

    #[test]
    fn a_full_working_set_with_a_reader_waiting_makes_room_rather_than_stopping() {
        // Suspending here parks the producer against a bound only it can
        // clear, with a reader blocked on a segment behind it. Eviction is
        // what makes room and nothing else is going to run it.
        let mut manifest = manifest(80);
        // Something to evict. Without it the honest answer is `NoRoom`, which
        // the test below covers.
        for index in 0..4 {
            manifest.materialize(index, 1_000, i64::from(index));
        }
        let action = decide(
            &manifest,
            &[Demand::waiting_on(4)],
            under_pressure(Some(3), 12_000, 10_000, false),
            &[],
        );
        assert_eq!(
            action,
            Action::MakeRoom { wanted: 7_000 },
            "measured to the release line, so one sweep clears the hold"
        );
    }

    /// A working set held entirely inside live reader windows is a stall, and
    /// has to say so rather than ask for a sweep that cannot free anything.
    ///
    /// `has_evictable` used to answer without looking at what was protected,
    /// so it said yes, `decide` returned `MakeRoom`, the sweep skipped every
    /// index a reader covers and freed zero bytes, and the driver then
    /// terminated the producer as one that had made no progress. The viewer's
    /// control plane saw a producer stop; it never saw `no_room`, which is the
    /// one fact that explains why nothing is arriving.
    #[test]
    fn a_working_set_locked_inside_reader_windows_is_no_room_not_a_sweep() {
        let mut manifest = manifest(80);
        for index in 0..4u32 {
            manifest.materialize(index, 1_000, 1);
        }
        let demands = [waiting(9)];
        let position = under_pressure(Some(3), 12_000, 10_000, false);

        // Nothing protected: the old answer, and still the right one.
        assert!(
            matches!(
                decide(&manifest, &demands, position, &[]),
                Action::MakeRoom { .. }
            ),
            "with nothing protected there is room to make"
        );

        // A reader parked across the whole materialized run protects all of it.
        let covering = [ReaderWindow {
            back: 2,
            playhead: 2,
            frontier: 2,
            ahead: 2,
        }];
        assert!(
            (0..4u32).all(|index| covering.iter().any(|window| window.covers(index))),
            "the fixture window must actually cover the materialized run"
        );
        match decide(&manifest, &demands, position, &covering) {
            Action::Suspend {
                reason: Hold::NoRoom { .. },
                ..
            } => {}
            other => panic!(
                "every materialized segment is protected, so waiting cannot \
                 help and the answer is the stall, not a sweep: got {other:?}"
            ),
        }
    }

    /// 2026-12-30: a film never started because its player was still waiting
    /// for the init, which no segment index names. The full budget read as
    /// ahead-fill nobody wanted and the answer was a silent `Idle`.
    #[test]
    fn a_player_waiting_for_the_init_is_owed_room_like_a_blocked_reader() {
        let mut manifest = manifest(80);
        let opening = Demand {
            opening: true,
            ..Demand::idle_at(9)
        };
        let full = under_pressure(None, 12_000, 10_000, false);
        assert_eq!(
            decide(&manifest, &[opening], full, &[]),
            Action::Suspend {
                produced_through: 9,
                reason: Hold::NoRoom { wanted: 7_000 },
            },
            "nothing of its own to give up, so the stall is reported"
        );
        assert_eq!(
            decide(&manifest, &[Demand::idle_at(9)], full, &[]),
            Action::Idle,
            "a reader waiting for nothing still asks for nothing"
        );

        // With room, the wait moves nothing: the start is the reader's own.
        let room = under_pressure(None, 1_000, 10_000, false);
        assert_eq!(
            decide(&manifest, &[opening], room, &[]),
            decide(&manifest, &[Demand::idle_at(9)], room, &[]),
        );
        assert_eq!(
            decide(&manifest, &[opening], positioned(3), &[]),
            Action::Produce { next: 3 },
            "a producer on its way is not repositioned for the init"
        );

        manifest.materialize(0, 1_000, 1);
        assert_eq!(
            decide(&manifest, &[opening], full, &[]),
            Action::MakeRoom { wanted: 7_000 }
        );
    }

    #[test]
    fn a_full_working_set_with_nothing_evictable_is_a_stall_and_says_so() {
        // Asking for room again with identical inputs gets the identical
        // answer while the blocked reader's deadline runs out. Only something
        // outside this rendition clears it, and somebody has to be told.
        let manifest = manifest(80);
        match decide(
            &manifest,
            &[Demand::waiting_on(4)],
            under_pressure(Some(3), 12_000, 10_000, false),
            &[],
        ) {
            Action::Suspend {
                reason: Hold::NoRoom { wanted },
                ..
            } => assert_eq!(wanted, 7_000),
            other => panic!("expected a stall, got {other:?}"),
        }
    }

    #[test]
    fn a_producer_sitting_on_the_budget_line_does_not_thrash() {
        // The whole reason `held` exists. Without hysteresis a producer at the
        // line frees one segment, drops under, produces one, crosses again,
        // and does that once per segment for the length of a film.
        let mut manifest = manifest(80);
        for index in 0..4 {
            manifest.materialize(index, 1_000, i64::from(index));
        }
        let just_under_the_line = 9_999;
        assert_eq!(
            decide(
                &manifest,
                &[Demand::waiting_on(4)],
                under_pressure(Some(3), just_under_the_line, 10_000, false),
                &[],
            ),
            Action::Produce { next: 4 },
            "under the budget and not held: serve the blocked reader"
        );
        // Now held. It must keep making room until it is under HALF, not
        // until it is back under the line it just crossed.
        assert_eq!(
            decide(
                &manifest,
                &[Demand::waiting_on(4)],
                under_pressure(Some(3), just_under_the_line, 10_000, true),
                &[],
            ),
            Action::MakeRoom { wanted: 4_999 },
            "held and above half: free to the release line in one sweep"
        );
        assert_eq!(
            decide(
                &manifest,
                &[Demand::waiting_on(4)],
                under_pressure(Some(3), 4_999, 10_000, true),
                &[],
            ),
            Action::Produce { next: 4 },
            "held and under half: released"
        );
    }

    #[test]
    fn an_unset_budget_never_holds_anything() {
        // A zero budget is "not configured", not "no bytes allowed". Reading
        // it the other way stops every producer on the node.
        let mut manifest = manifest(80);
        manifest.materialize(0, 1_000, 0);
        assert_eq!(
            decide(
                &manifest,
                &[Demand::waiting_on(4)],
                under_pressure(Some(3), u64::MAX, 0, false),
                &[],
            ),
            Action::Produce { next: 4 }
        );
    }

    #[test]
    fn nothing_attached_is_still_idle_however_full_the_disk_is() {
        // A producer with no reader is reclaimed, not suspended: suspending
        // holds the process open against a bound it is not going to clear.
        let manifest = manifest(80);
        assert_eq!(
            decide(
                &manifest,
                &[],
                under_pressure(Some(3), 12_000, 10_000, false),
                &[]
            ),
            Action::Idle
        );
    }

    #[test]
    fn the_horizons_are_segments_derived_from_seconds_not_a_segment_count() {
        // A transcode rendition's 2 s segments must give a horizon three and a
        // half times the size of a 7 s copy rendition's, or 180 seconds means
        // two different things on the two paths.
        let short = Position {
            produced_through: Some(0),
            positioned_at: Some(0),
            seconds_per_segment: 2.0,
            ahead_held: false,
            permit_wanted: false,
            working_set: WorkingSet::default(),
        };
        let long = Position {
            produced_through: Some(0),
            positioned_at: Some(0),
            seconds_per_segment: 7.0,
            ahead_held: false,
            permit_wanted: false,
            working_set: WorkingSet::default(),
        };
        assert_eq!(short.horizon_segments(AHEAD_HORIZON_SECONDS), 90);
        assert_eq!(long.horizon_segments(AHEAD_HORIZON_SECONDS), 26);
        assert_eq!(short.horizon_segments(REPOSITION_GAP_SECONDS), 30);
        assert_eq!(long.horizon_segments(REPOSITION_GAP_SECONDS), 9);
    }

    #[test]
    fn a_zero_length_segment_never_divides_by_zero() {
        let broken = Position {
            produced_through: Some(0),
            positioned_at: Some(0),
            seconds_per_segment: 0.0,
            ahead_held: false,
            permit_wanted: false,
            working_set: WorkingSet::default(),
        };
        assert!(broken.horizon_segments(AHEAD_HORIZON_SECONDS) >= 1);
    }
}
