//! Whether a start's whole-track packet read can still finish in its window.
//!
//! The read has to reach the end of the file, so on a full-length source it
//! almost never fits the two seconds a fresh start allows it. Its own pace
//! says so within a few hundred milliseconds, and a start that can deliver
//! another form should not spend the rest of the window learning it again.
use crate::ffmpeg::HeldPacketProbeError;
use std::{
    sync::{Mutex, PoisonError},
    time::Duration,
};
use tokio::time::Instant;

/// How long packets must have been arriving before their pace is judged.
const SETTLE: Duration = Duration::from_millis(250);
const CHECK_EVERY: Duration = Duration::from_millis(50);
/// The read is stopped only when it is this many times too slow, so one that
/// speeds up as readahead fills still gets its whole window.
const MARGIN: f64 = 4.0;

/// The packets a track of this length holds, or `None` when that is unknown.
pub(crate) fn expected_packets(duration_ms: Option<i64>, rate: u32, ticks: u32) -> Option<u64> {
    let duration_ms = u64::try_from(duration_ms?).ok()?;
    duration_ms
        .checked_mul(u64::from(rate))?
        .checked_div(u64::from(ticks) * 1_000)
        .filter(|packets| *packets > 0)
}

/// `reading` is the time since the first packet arrived. No packet yet says
/// nothing about the pace, only that the source is slow to open.
fn cannot_finish(expected: u64, seen: u64, reading: Duration, left: Duration) -> bool {
    if seen == 0 || reading < SETTLE {
        return false;
    }
    let needed = expected.saturating_sub(seen) as f64 * reading.as_secs_f64() / seen as f64;
    needed > MARGIN * left.as_secs_f64()
}

#[derive(Default)]
struct Seen {
    document: Vec<u8>,
    /// Opening braces: the document's own, then one for each packet.
    braces: u64,
    first: Option<Instant>,
    overflowed: bool,
}

/// The document one read has printed so far.
pub(crate) struct PacketScan {
    max_bytes: usize,
    seen: Mutex<Seen>,
}

impl PacketScan {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            seen: Mutex::default(),
        }
    }

    pub(crate) fn push(&self, chunk: &[u8]) {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if seen.overflowed || seen.document.len() + chunk.len() > self.max_bytes {
            seen.overflowed = true;
            return;
        }
        seen.braces += chunk.iter().filter(|byte| **byte == b'{').count() as u64;
        if seen.braces > 1 && seen.first.is_none() {
            seen.first = Some(Instant::now());
        }
        seen.document.extend_from_slice(chunk);
    }

    /// The whole document, once its read has ended cleanly.
    pub(crate) fn finish(&self) -> Result<Vec<u8>, HeldPacketProbeError> {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if seen.overflowed {
            return Err(HeldPacketProbeError::OutputLimit);
        }
        Ok(std::mem::take(&mut seen.document))
    }

    /// Returns once the read is not worth continuing, with the reason. The
    /// read's own deadline ends it otherwise.
    pub(crate) async fn stopped(&self, expected: u64, deadline: Instant) -> HeldPacketProbeError {
        loop {
            tokio::time::sleep(CHECK_EVERY).await;
            let now = Instant::now();
            let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
            if seen.overflowed {
                return HeldPacketProbeError::OutputLimit;
            }
            if seen.first.is_some_and(|first| {
                cannot_finish(
                    expected,
                    seen.braces - 1,
                    now.duration_since(first),
                    deadline.saturating_duration_since(now),
                )
            }) {
                return HeldPacketProbeError::Timeout;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Duration = Duration::from_secs(2);

    #[test]
    fn a_track_length_is_counted_in_packets() {
        // A 46-minute E-AC-3 episode at 48 kHz.
        assert_eq!(
            expected_packets(Some(2_796_800), 48_000, 1536),
            Some(87_400)
        );
        assert_eq!(expected_packets(None, 48_000, 1536), None);
        assert_eq!(expected_packets(Some(-1), 48_000, 1536), None);
        assert_eq!(expected_packets(Some(0), 48_000, 1536), None);
    }

    #[test]
    fn only_a_read_far_too_slow_for_its_window_is_stopped() {
        let left = WINDOW - SETTLE;
        // The measured episode: 2,468 of 87,400 packets in two seconds.
        assert!(cannot_finish(87_400, 308, SETTLE, left));
        // On course, and twice too slow but possibly still speeding up.
        assert!(!cannot_finish(8_000, 1_000, SETTLE, left));
        assert!(!cannot_finish(16_000, 1_000, SETTLE, left));
        // Nothing to judge yet.
        assert!(!cannot_finish(87_400, 0, WINDOW, left));
        assert!(!cannot_finish(87_400, 1, SETTLE / 2, left));
        // A longer track than expected has nothing left to wait for.
        assert!(!cannot_finish(100, 200, SETTLE, left));
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_scan_stops_early_and_a_quick_one_is_kept_whole() {
        let start = Instant::now();
        let slow = PacketScan::new(1024);
        slow.push(b"{ \"packets\": [ {");
        slow.push(b"}, {");
        let reason = slow.stopped(87_400, start + WINDOW).await;
        assert!(matches!(reason, HeldPacketProbeError::Timeout));
        assert!(start.elapsed() < Duration::from_millis(400));

        let quick = PacketScan::new(1024);
        quick.push(b"{ \"packets\": [ {}, {}, {}, {");
        let deadline = Instant::now() + WINDOW;
        assert!(
            tokio::time::timeout(WINDOW - CHECK_EVERY, quick.stopped(4, deadline))
                .await
                .is_err()
        );
        quick.push(b"} ] }");
        assert_eq!(
            quick.finish().expect("whole document"),
            b"{ \"packets\": [ {}, {}, {}, {} ] }"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_document_over_its_limit_is_refused() {
        let scan = PacketScan::new(8);
        scan.push(b"{ {");
        scan.push(b"0123456789");
        let deadline = Instant::now() + WINDOW;
        assert!(matches!(
            scan.stopped(10, deadline).await,
            HeldPacketProbeError::OutputLimit
        ));
        assert!(matches!(
            scan.finish(),
            Err(HeldPacketProbeError::OutputLimit)
        ));
    }
}
