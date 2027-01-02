//! Where a split rendition's object render starts.
//!
//! The renderer's PCM has no clock, so its first frame is put on the decode
//! time of the first picture the copy writes. That picture is the keyframe a
//! seek lands on, before the requested start, and its decode time can precede
//! the film's zero. Both tracks then open together and neither is stretched.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use plurx_core::segplan::packet_clock::{PictureClockParser, SourcePictureObservation};
use plurx_core::transcode::VodSourceClock;

const RATE: i128 = 48_000;
const CLOCK_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ObjectRenderOpening {
    dts: i64,
    duration: u64,
    tick: (u32, u32),
    format_start_us: i64,
    seek_us: i64,
}

impl ObjectRenderOpening {
    fn new(
        first: &SourcePictureObservation,
        clock: VodSourceClock,
        start_seconds: f64,
    ) -> Result<Self, String> {
        if first.time_base_num == 0 || first.time_base_den == 0 {
            return Err("the first copied picture has no clock".into());
        }
        Ok(Self {
            dts: first.dts,
            duration: first.duration,
            tick: (first.time_base_num, first.time_base_den),
            format_start_us: clock.origin_microseconds(),
            // FFmpeg is told whole milliseconds.
            seek_us: (start_seconds.max(0.0) * 1_000.0).round() as i64 * 1_000,
        })
    }

    /// `normalized` copies give their first picture three durations of extra
    /// lead (`normalize_cra_decode_prefix`).
    fn decode_time(self, normalized: bool, scale: i128) -> i128 {
        let lead = if normalized {
            3 * i128::from(self.duration)
        } else {
            0
        };
        round_div(
            (i128::from(self.dts) - lead) * i128::from(self.tick.0) * scale,
            i128::from(self.tick.1),
        )
    }

    /// The PCM's first output sample. A `source_clock` producer (`-copyts`)
    /// keeps the container's own times; any other counts from its seek.
    pub(super) fn first_sample(self, normalized: bool, source_clock: bool) -> i64 {
        let zero = if source_clock {
            0
        } else {
            round_div(
                i128::from(self.format_start_us + self.seek_us) * RATE,
                1_000_000,
            )
        };
        (self.decode_time(normalized, RATE) - zero) as i64
    }

    /// The same instant on the source timeline, where the renderer starts.
    pub(super) fn start_seconds(self, normalized: bool) -> f64 {
        (self.decode_time(normalized, 1_000_000) - i128::from(self.format_start_us)) as f64
            / 1_000_000.0
    }
}

fn round_div(value: i128, by: i128) -> i128 {
    (value * 2 + by).div_euclid(by * 2)
}

/// Read the first packet a copy from `start_seconds` writes.
pub(super) async fn measure(
    file: &plurx_core::domain::MediaFile,
    start_seconds: f64,
    probe_json: Option<&str>,
    timeout: std::time::Duration,
) -> Result<ObjectRenderOpening, String> {
    let clock = super::source_preparation::held_source_clock(
        probe_json.ok_or("the source has no stored clock")?,
    )?;
    let mut command = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin());
    command
        .args(plurx_core::transcode::copy_opening_clock_args(
            file,
            start_seconds,
        ))
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = plurx_core::process::bounded::output_command(
        &mut command,
        timeout,
        CLOCK_BYTES,
        crate::process_control::ChildWork::realtime("object render opening clock"),
    )
    .await
    .map_err(|error| format!("reading the first copied picture: {error}"))?;
    if !out.status.success() {
        return Err("reading the first copied picture failed".into());
    }
    let first = first_picture(&out.stdout)?;
    ObjectRenderOpening::new(&first, clock, start_seconds)
}

fn first_picture(clock: &[u8]) -> Result<SourcePictureObservation, String> {
    let mut parser = PictureClockParser::default();
    for line in std::str::from_utf8(clock)
        .map_err(|error| error.to_string())?
        .lines()
    {
        if let Some(first) = parser
            .push_line(line)
            .map_err(|error| format!("the first copied picture's clock is invalid: {error:?}"))?
        {
            return Ok(first);
        }
    }
    Err("the copy writes no picture".into())
}

#[cfg(test)]
#[path = "object_render_opening_tests.rs"]
mod tests;
