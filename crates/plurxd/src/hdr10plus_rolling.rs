//! Generated HDR10+ in stripped rolling copies (E-3EDECE2CA6 AC-4).
//!
//! A rolling copy restarts its timestamps at zero per FFmpeg process, so a
//! sample's source picture is not known from the copy alone. The process's
//! picture clock (`copyseg::CopyPicturePipe`) proves the first fragment's
//! samples against FFmpeg's own record of the pictures it copied, and the
//! translation it measures holds for the whole process
//! ([`plurx_core::fmp4::video_splice::CopiedPictureClock::source_pts`]).
//! This writer then puts each sample's shot message into it before the
//! segmenter, for as long as the fragments follow one another. Anything it
//! cannot prove stops it for good, and the copy goes on as plain HDR10:
//! generated HDR10+ never fails or delays playback beyond its first
//! fragment, and the session's start says whether it is carried.
use std::sync::Arc;

use plurx_core::fmp4::{self, video_splice::CopiedPictureClock, Fragment, Init};
use plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration;

/// Whether a rolling copy carries generated HDR10+, as its start reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RollingHdr10PlusState {
    /// Nothing carrying it has been published yet.
    Pending,
    /// A published segment carries it, and so does every later fragment
    /// written.
    Carrying,
    /// It was never carried, or stopped; the reason is logged.
    NotCarried(&'static str),
}

/// The report a rolling start waits on.
pub(crate) fn report() -> (
    tokio::sync::watch::Sender<RollingHdr10PlusState>,
    tokio::sync::watch::Receiver<RollingHdr10PlusState>,
) {
    tokio::sync::watch::channel(RollingHdr10PlusState::Pending)
}

/// Wait at most until `deadline` for the first fragment's outcome. Anything
/// but a bound clock reads as not carried, so the start never claims it.
pub(crate) async fn carried_by(
    mut report: tokio::sync::watch::Receiver<RollingHdr10PlusState>,
    deadline: tokio::time::Instant,
) -> bool {
    matches!(
        tokio::time::timeout_at(
            deadline,
            report.wait_for(|state| *state != RollingHdr10PlusState::Pending),
        )
        .await,
        Ok(Ok(state)) if *state == RollingHdr10PlusState::Carrying
    )
}

enum Clock {
    Unbound,
    Bound {
        clock: CopiedPictureClock,
        /// Where the next fragment's video must start, once one is written.
        next_decode: Option<u64>,
    },
    Stopped,
}

/// One rolling copy process's writer of generated HDR10+.
pub(crate) struct RollingGeneratedHdr10Plus {
    generation: Arc<Hdr10PlusGeneration>,
    clock: Clock,
    report: tokio::sync::watch::Sender<RollingHdr10PlusState>,
}

impl RollingGeneratedHdr10Plus {
    pub(crate) fn new(
        generation: Arc<Hdr10PlusGeneration>,
        report: tokio::sync::watch::Sender<RollingHdr10PlusState>,
    ) -> Self {
        Self {
            generation,
            clock: Clock::Unbound,
            report,
        }
    }

    /// Whether the first fragment still needs a clock.
    pub(crate) fn needs_clock(&self) -> bool {
        matches!(self.clock, Clock::Unbound)
    }

    /// Bind the clock the first fragment proved.
    pub(crate) fn bind(&mut self, clock: CopiedPictureClock) {
        if !matches!(self.clock, Clock::Unbound) {
            return;
        }
        if clock.source_tick() != self.generation.time_base {
            return self.stop("hdr10plus_scan_time_base");
        }
        self.clock = Clock::Bound {
            clock,
            next_decode: None,
        };
    }

    /// Stop for good: the copy goes on as plain HDR10.
    pub(crate) fn stop(&mut self, reason: &'static str) {
        if matches!(self.clock, Clock::Stopped) {
            return;
        }
        let first = matches!(
            self.clock,
            Clock::Unbound
                | Clock::Bound {
                    next_decode: None,
                    ..
                }
        );
        self.clock = Clock::Stopped;
        tracing::info!(
            target: "plurxd::hdr10plus",
            reason,
            first_fragment = first,
            "rolling copy stopped carrying generated HDR10+"
        );
        self.report.send_if_modified(|state| {
            if *state == RollingHdr10PlusState::NotCarried(reason) {
                return false;
            }
            *state = RollingHdr10PlusState::NotCarried(reason);
            true
        });
    }

    /// A segment holding written fragments has been published: from here
    /// the start may say the copy carries generated HDR10+. Said only once,
    /// and never after a stop, so a copy that failed before publishing
    /// anything (and retried on another muxer) is never claimed.
    pub(crate) fn published(&mut self) {
        if matches!(
            self.clock,
            Clock::Bound {
                next_decode: Some(_),
                ..
            }
        ) {
            self.report.send_if_modified(|state| {
                let first = *state == RollingHdr10PlusState::Pending;
                if first {
                    *state = RollingHdr10PlusState::Carrying;
                }
                first
            });
        }
    }

    /// Write each video sample's shot message into `fragment`, or stop. A
    /// refused write leaves the fragment exactly as it was.
    pub(crate) fn write(&mut self, fragment: &mut Fragment, init: &Init) {
        let (clock, next_decode) = match &mut self.clock {
            Clock::Stopped => return,
            Clock::Unbound => return self.stop("hdr10plus_clock_unbound"),
            Clock::Bound { clock, next_decode } => (clock, next_decode),
        };
        let Some(video) = init.video() else {
            return self.stop("hdr10plus_no_video_track");
        };
        let Some(track) = fragment.track(video.id) else {
            return self.stop("hdr10plus_no_video_fragment");
        };
        // The translation holds only across fragments that follow one
        // another on the process's own decode clock.
        if next_decode.is_some_and(|next| next != track.base_decode_time) {
            return self.stop("hdr10plus_decode_gap");
        }
        let first_fragment = next_decode.is_none();
        let Some(end) = track
            .samples()
            .try_fold(track.base_decode_time, |dts, sample| {
                (sample.duration != 0)
                    .then(|| dts.checked_add(u64::from(sample.duration)))
                    .flatten()
            })
        else {
            return self.stop("hdr10plus_sample_duration");
        };
        let generation = &self.generation;
        let mut first_sample = first_fragment;
        let written = fmp4::write_st2094_40_fragment(fragment, init, |time| {
            let first = std::mem::take(&mut first_sample);
            let pts = u64::try_from(time.presentation())
                .ok()
                .and_then(|media| clock.source_pts(media, first))
                .ok_or_else(|| fmp4::Fmp4Error::Unsupported("source time overflows".into()))?;
            Ok(crate::hdr10plus_copy_serving::payload_at(generation, pts))
        });
        match written {
            Ok(_) => *next_decode = Some(end),
            Err(error) => {
                tracing::info!(target: "plurxd::hdr10plus", %error,
                    "a rolling fragment refused its generated HDR10+");
                self.stop("hdr10plus_write_refused");
            }
        }
    }
}

#[cfg(test)]
#[path = "hdr10plus_rolling_tests.rs"]
mod tests;
