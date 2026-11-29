//! A rolling re-encode's clock back to its source pictures, for carrying an
//! HDR10+ title's own messages (E-3EDECE2CA6 AC-8).
//!
//! A rolling re-encode seeks with an input `-ss` and copies no timestamps, so
//! FFmpeg subtracts the file's start time and the seek from every timestamp
//! before decoding and filtering ([`RollingReencodeClock::new`]). Each output
//! picture is then either a source picture (no `fps` filter) or the picture
//! the `fps` filter shows at a grid instant
//! ([`crate::fmp4::Hdr10PlusFrames::for_shifted_rate_grid`]). What the muxer
//! adds on top, such as the B-frame shift an MP4 without an edit list takes,
//! is measured on the first fragment, never assumed
//! ([`RollingReencodeClock::bind`]). Every later picture must then land on a
//! source picture or on the grid, or the clock refuses it.
use std::sync::Arc;

use crate::fmp4::Hdr10PlusFrames;

/// Why a rolling re-encode's picture could not be given its source message.
pub type ClockRefusal = &'static str;

#[derive(Debug, Clone)]
pub struct RollingReencodeClock {
    track_timescale: u32,
    source_time_base: (u32, u32),
    /// Source ticks FFmpeg subtracts from every timestamp.
    shift: i64,
    /// The `fps` filter's rate, when the encode has one.
    rate: Option<(u32, u32)>,
    /// Track ticks the muxer adds on top, measured on the first fragment.
    anchor: Option<i128>,
}

impl RollingReencodeClock {
    /// The clock of a re-encode that seeks to `seek_ms` (the `-ss` it was
    /// given, to the millisecond it prints) in a file whose format starts at
    /// `format_start_seconds`, writing a video track of `track_timescale`.
    pub fn new(
        track_timescale: u32,
        source_time_base: (u32, u32),
        seek_ms: i64,
        format_start_seconds: f64,
        rate: Option<(u32, u32)>,
    ) -> Result<Self, ClockRefusal> {
        let (num, den) = source_time_base;
        if track_timescale == 0 || num == 0 || den == 0 || !format_start_seconds.is_finite() {
            return Err("hdr10plus_rolling_clock_unknown");
        }
        if rate.is_some_and(|(rate_num, rate_den)| rate_num == 0 || rate_den == 0) {
            return Err("hdr10plus_rolling_rate_unknown");
        }
        let seconds = seek_ms as f64 / 1000.0 + format_start_seconds;
        let shift = (seconds * f64::from(den) / f64::from(num)).round();
        if !(i64::MIN as f64..=i64::MAX as f64).contains(&shift) {
            return Err("hdr10plus_rolling_clock_overflow");
        }
        Ok(Self {
            track_timescale,
            source_time_base,
            shift: shift as i64,
            rate,
            anchor: None,
        })
    }

    /// Source ticks FFmpeg subtracts.
    pub fn shift(&self) -> i64 {
        self.shift
    }

    /// Whether the first fragment has bound the muxer's offset.
    pub fn bound(&self) -> bool {
        self.anchor.is_some()
    }

    /// Bind the muxer's offset from the first fragment's earliest presented
    /// picture, which shows the first source picture the seek kept. An offset
    /// beyond a second either way is not a muxer shift, and is refused.
    pub fn bind(
        &mut self,
        frames: &Hdr10PlusFrames,
        first_presentation: i128,
    ) -> Result<(), ClockRefusal> {
        let first = frames
            .first_at_or_after(self.shift)
            .ok_or("hdr10plus_rolling_no_kept_picture")?;
        let expected = match self.rate {
            None => self.source_to_track(first - self.shift),
            Some(rate) => {
                let index = self.grid_index_of_source(first - self.shift, rate);
                self.grid_to_track(index, rate)
            }
        };
        let anchor = first_presentation - expected;
        if anchor.abs() > i128::from(self.track_timescale) {
            return Err("hdr10plus_rolling_offset_implausible");
        }
        self.anchor = Some(anchor);
        Ok(())
    }

    /// The source message for the output picture presenting at
    /// `presentation` (track ticks).
    pub fn payload<'a>(
        &self,
        frames: &'a Hdr10PlusFrames,
        presentation: i128,
    ) -> Result<Option<&'a Arc<[u8]>>, ClockRefusal> {
        let anchor = self.anchor.ok_or("hdr10plus_rolling_clock_unbound")?;
        let at = presentation - anchor;
        let (num, den) = self.source_time_base;
        let scale = i128::from(num) * i128::from(self.track_timescale);
        match self.rate {
            None => {
                // The output picture is a source picture: it must land on one,
                // within a track tick and a source tick of rounding.
                let source = div_round(at * i128::from(den), scale);
                let source =
                    i64::try_from(source).map_err(|_| "hdr10plus_rolling_overflow")? + self.shift;
                let (pts, payload) = frames
                    .nearest(source)
                    .ok_or("hdr10plus_rolling_no_picture")?;
                let tolerance = 1 + div_round(i128::from(den), scale).max(1);
                if i128::from((pts - source).abs()) > tolerance {
                    return Err("hdr10plus_rolling_off_picture");
                }
                Ok(payload)
            }
            Some(rate) => {
                // The output picture sits on the `fps` grid: within a
                // hundredth of a frame of an instant.
                let (rate_num, rate_den) = (i128::from(rate.0), i128::from(rate.1));
                let frame = rate_den * i128::from(self.track_timescale);
                let index = div_round(at * rate_num, frame);
                if (at * rate_num - index * frame).abs() * 100 > frame {
                    return Err("hdr10plus_rolling_off_grid");
                }
                let index = i64::try_from(index).map_err(|_| "hdr10plus_rolling_overflow")?;
                // Past the last picture read by more than a second: the read
                // did not cover it, and a neighbour's message would be wrong.
                let at_source = div_round(
                    at * i128::from(den),
                    i128::from(num) * i128::from(self.track_timescale),
                ) + i128::from(self.shift);
                let second = i128::from(den) / i128::from(num).max(1);
                if frames
                    .last_pts()
                    .is_none_or(|last| at_source > i128::from(last) + second)
                {
                    return Err("hdr10plus_rolling_uncovered");
                }
                Ok(frames.for_shifted_rate_grid(index, rate, self.shift, self.shift))
            }
        }
    }

    fn source_to_track(&self, shifted: i64) -> i128 {
        let (num, den) = self.source_time_base;
        div_round(
            i128::from(shifted) * i128::from(num) * i128::from(self.track_timescale),
            i128::from(den),
        )
    }

    fn grid_index_of_source(&self, shifted: i64, rate: (u32, u32)) -> i128 {
        let (num, den) = self.source_time_base;
        div_round(
            i128::from(shifted) * i128::from(num) * i128::from(rate.0),
            i128::from(den) * i128::from(rate.1),
        )
    }

    fn grid_to_track(&self, index: i128, rate: (u32, u32)) -> i128 {
        div_round(
            index * i128::from(rate.1) * i128::from(self.track_timescale),
            i128::from(rate.0),
        )
    }
}

/// `numerator / denominator` rounded to nearest, halves away from zero.
fn div_round(numerator: i128, denominator: i128) -> i128 {
    let doubled = 2 * numerator;
    if (doubled >= 0) == (denominator > 0) {
        (doubled + denominator) / (2 * denominator)
    } else {
        (doubled - denominator) / (2 * denominator)
    }
}

#[cfg(test)]
#[path = "rolling_hdr10plus_tests.rs"]
mod tests;
