//! How fast bytes are actually reaching a viewer, measured where they leave.
//!
//! The stats overlay used to source its bandwidth line from hls.js's own
//! estimator, which meant the number existed only when hls.js happened to be
//! the transport. It is not: Safari plays HEVC through native HLS, and Chrome
//! plays a remux as a progressive fMP4 straight off `video.src`. On both of
//! those the line simply vanished — and those are exactly the sessions whose
//! delivery anyone wants to see, because they are the big ones.
//!
//! The server is the one place every path has in common. It knows what it
//! handed over and when, so it can answer for all of them with one number that
//! means the same thing everywhere.

use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::time::Instant;

/// A rate is only meaningful over a window; shorter than this and one segment
/// arriving reads as an enormous link, because a 40 MB fetch that took 300ms
/// off a warm page cache says nothing about the next one.
const WINDOW_MIN_MS: i64 = 1_500;
/// Re-baseline past this. A viewer whose buffer is full stops fetching, and
/// dividing zero bytes by a minute of idling would report a dead link — when
/// the truth is that nothing needed delivering.
const WINDOW_MAX_MS: i64 = 12_000;

/// Bytes delivered to one playback, and the recent rate they arrived at.
///
/// Sampling is deliberately window-based rather than exponential: delivery is
/// bursty by construction. A player fetches a segment flat-out, then waits.
/// Averaging *bursts* answers the wrong question ("how fast is one fetch") —
/// what matters is bytes per second of elapsed viewing, across the gaps.
#[derive(Debug)]
pub struct Meter {
    started: Instant,
    /// Everything handed over since this meter began.
    total: AtomicI64,
    /// Start of the open window: wall ms since `started`, and the byte count
    /// at that moment.
    window_at_ms: AtomicI64,
    window_bytes: AtomicI64,
    /// Bytes per second over the last closed window; `-1` until one closes.
    recent_bps: AtomicI64,
    /// The delivery method every byte noted here is credited to in
    /// `plurx_delivered_bytes_total{method}`. Fixed at construction because a
    /// meter belongs to one delivery.
    method: &'static str,
}

impl Default for Meter {
    fn default() -> Self {
        Meter::new()
    }
}

impl Meter {
    pub fn new() -> Meter {
        Meter::for_method("unknown")
    }

    /// A meter whose bytes are credited to one delivery method (one of the
    /// playback vocabulary's values; anything else renders as `unknown`).
    pub fn for_method(method: &'static str) -> Meter {
        Meter {
            started: Instant::now(),
            total: AtomicI64::new(0),
            window_at_ms: AtomicI64::new(0),
            window_bytes: AtomicI64::new(0),
            recent_bps: AtomicI64::new(-1),
            method,
        }
    }

    /// The method this meter credits. Tests pin each construction site's
    /// choice with it, since the `{method}` split is only as right as those.
    #[cfg(test)]
    pub fn method(&self) -> &'static str {
        self.method
    }

    /// Record bytes on their way out. Cheap enough to call per chunk.
    pub fn note(&self, bytes: u64) {
        self.note_at(bytes, self.started.elapsed().as_millis() as i64);
    }

    /// [`Meter::note`] at `now`, in milliseconds since this meter began. The
    /// clock is read once, by [`Meter::note`], so a test can hand it an exact
    /// instant instead of racing the wall clock between its setup and the note.
    fn note_at(&self, bytes: u64, now: i64) {
        crate::telemetry::record_delivered_bytes(self.method, bytes);
        let total = self.total.fetch_add(bytes as i64, Relaxed) + bytes as i64;
        let opened = self.window_at_ms.load(Relaxed);
        if now - opened < WINDOW_MIN_MS {
            return;
        }
        // Close the window and open the next one from here. Racing writers can
        // both pass the check; the loser's window is simply a hair short, which
        // is not worth a lock on a per-chunk path.
        let base = self.window_bytes.swap(total, Relaxed);
        self.window_at_ms.store(now, Relaxed);
        let span = now - opened;
        if span <= WINDOW_MAX_MS {
            self.recent_bps
                .store(((total - base).max(0) * 1000) / span, Relaxed);
        }
    }

    pub fn total_bytes(&self) -> i64 {
        self.total.load(Relaxed)
    }

    /// The recent delivery rate in bytes per second, once a window has closed.
    ///
    /// Goes stale rather than wrong: a viewer who has stopped fetching keeps
    /// the last real rate instead of decaying toward zero, because zero would
    /// read as a broken link when it means a full buffer. [`Meter::idle_for_ms`]
    /// is what tells the two apart.
    pub fn recent_bps(&self) -> Option<i64> {
        Some(self.recent_bps.load(Relaxed)).filter(|v| *v >= 0)
    }

    /// Wall time since the open window began — i.e. how long since the rate was
    /// last recomputed. A caller that wants to hide a stale number can.
    pub fn idle_for_ms(&self) -> i64 {
        (self.started.elapsed().as_millis() as i64 - self.window_at_ms.load(Relaxed)).max(0)
    }

    /// Backdate the open window so this meter reports `ms` of idleness.
    ///
    /// For tests about what a long-idle delivery means, which would otherwise
    /// have to sleep for the threshold they are testing. Takes `&self` because
    /// the sessions those tests build are already behind an `Arc`.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn idle_for_test(&self, ms: i64) {
        self.window_at_ms
            .store(self.started.elapsed().as_millis() as i64 - ms, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The window arithmetic is tested at exact instants through `note_at`:
    // backdating `started` and then calling `note` let a loaded runner add
    // whatever it spent between the two to the window, so 8 MB "over two
    // seconds" was sometimes 8 MB over 2.009 s.

    #[test]
    fn a_rate_needs_a_window_to_measure_over() {
        let m = Meter::new();
        m.note_at(1_000_000, 0);
        assert_eq!(m.total_bytes(), 1_000_000);
        // One fetch is not a rate. Reporting 1 MB "per" the instant it landed
        // is how you get a bandwidth readout of several gigabits.
        assert_eq!(m.recent_bps(), None);
    }

    #[test]
    fn the_rate_is_bytes_over_elapsed_including_the_gaps() {
        // 8 MB handed over across a two-second window → 4 MB/s. The point is
        // that the idle time between segment fetches is *in* the denominator:
        // this is delivery to a viewer, not the speed of one download.
        let m = Meter::new();
        m.note_at(8_000_000, 2_000);
        assert_eq!(m.recent_bps(), Some(4_000_000));
    }

    #[test]
    fn an_idle_stretch_re_baselines_instead_of_reporting_a_dead_link() {
        let m = Meter::new();
        m.note_at(8_000_000, 2_000);
        assert_eq!(m.recent_bps(), Some(4_000_000));

        // The viewer's buffer fills and fetching stops for half a minute. That
        // is a healthy session, and the last real rate is the honest thing to
        // keep showing — recomputing over the idle stretch would print a link
        // speed of nearly nothing for a stream that is doing fine.
        m.note_at(4_000, 32_000);
        assert_eq!(m.recent_bps(), Some(4_000_000), "kept the last real rate");
        assert_eq!(
            m.window_at_ms.load(Relaxed),
            32_000,
            "but the window restarted here"
        );
    }

    /// The production entry point reads the meter's own clock: a note made
    /// once the minimum window has passed closes it against the real elapsed
    /// time, however long that turned out to be.
    #[test]
    fn a_note_reads_the_meters_own_clock() {
        let m = Meter {
            started: Instant::now() - std::time::Duration::from_millis(2_000),
            ..Meter::new()
        };
        m.note(8_000_000);
        let rate = m
            .recent_bps()
            .expect("a window of at least two seconds closed");
        assert!(
            rate > 0 && rate <= 4_000_000,
            "8 MB over at least two seconds is at most 4 MB/s: {rate}"
        );
        assert!(m.window_at_ms.load(Relaxed) >= 2_000);
    }

    /// `plurx_delivered_bytes_total{method}` is fed by the same call that
    /// feeds a session's rate, so the two can never disagree about what left.
    #[test]
    fn a_meter_credits_its_method_in_the_delivered_bytes_family() {
        let before = crate::telemetry::delivered_bytes_for_test("transcode");
        let meter = Meter::for_method("transcode");
        meter.note(7_777_777_777);
        let after = crate::telemetry::delivered_bytes_for_test("transcode");
        assert!(
            after - before >= 7_777_777_777,
            "noted bytes did not reach the family: {before} -> {after}"
        );
    }
}
