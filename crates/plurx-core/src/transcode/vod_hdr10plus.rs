//! A source's HDR10+ (SMPTE ST 2094-40) metadata, carried into a VOD encode.
//!
//! No FFmpeg encoder wrapper hands per-frame dynamic metadata to its encoder,
//! so plurx reads each source picture's ST 2094-40 message itself and writes
//! it into the encoded picture that shows it ([`crate::fmp4::hdr10plus`]).
//!
//! **The source read.** Two stream-copy reads of the same span, with the
//! producer's own input clock (`-copyts -itsoffset <film origin>`), so every
//! timestamp they print is already film time in the source stream's time
//! base. Neither decodes anything.
//!
//! - The *listing* writes one `framecrc` line per source picture, and one per
//!   packet of the same stream filtered down to its metadata units (HEVC SEI
//!   NAL units, or AV1 metadata OBUs).
//! - The *payload* read writes those filtered packets' bytes, back to back.
//!
//! Demuxing is deterministic, so the payload read's packets are the
//! listing's filtered packets in the same order: the listed sizes cut the
//! bytes apart, and their sum must equal the byte count or the read is
//! refused. Pictures that carry no SEI are absent from the filtered stream,
//! which is why every picture is listed separately: a picture without a
//! payload is recorded as one, not mistaken for no picture at all.
//!
//! Timestamps were measured exact this way on Matroska and MP4 sources, with
//! negative film times (B-frame decode delay, a positive origin) intact. An
//! MP4 or NUT stream-copy output was not: both muxers shift timestamps.
//!
//! **The output mapping.** The VOD filter graph is `trim=start=T` then
//! `fps=<grid>:start_time=T`, so an encoded frame shows the picture FFmpeg's
//! `fps` filter chose for it ([`Hdr10PlusFrames::for_rate_grid`]).
use std::sync::Arc;

use crate::fmp4::{annexb_st2094_40, av1_st2094_40, Hdr10PlusFrames, Hdr10PlusTimeline};

use super::{VodFrameGrid, VodSourceClock};

/// Hashed into an encoding's identity when it carries HDR10+. Segments that
/// carry the metadata and segments that do not never share a URI.
pub const HDR10PLUS_CARRIAGE_IDENTITY: &[u8] = b"plurx.vod.hdr10plus-carriage.v1\0";

/// Seconds of film each source read covers.
pub const HDR10PLUS_SPAN_SECONDS: f64 = 30.0;
/// Seconds a read starts before its span: the `fps` filter can show a
/// picture from before an output frame's instant, and a keyframe seek lands
/// at or before the requested time anyway.
pub const HDR10PLUS_SPAN_LEAD_SECONDS: f64 = 2.0;
/// Seconds a read continues past its span, for pictures presenting inside it
/// that a B-frame structure decodes after it.
pub const HDR10PLUS_SPAN_TAIL_SECONDS: f64 = 3.0;

/// The source codec, which decides how its metadata is found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hdr10PlusCodec {
    /// Prefix and suffix SEI NAL units, read as Annex B.
    Hevc,
    /// Metadata OBUs, in the low-overhead format packets already use.
    Av1,
}

impl Hdr10PlusCodec {
    /// The codec named by a scanned `video_codec`, if its metadata is read.
    pub fn from_scan(video_codec: Option<&str>) -> Option<Self> {
        match video_codec? {
            "hevc" => Some(Self::Hevc),
            "av1" => Some(Self::Av1),
            _ => None,
        }
    }

    /// The bitstream filter that keeps only the metadata-carrying units.
    fn metadata_only(self) -> &'static str {
        match self {
            Self::Hevc => "hevc_mp4toannexb,filter_units=pass_types=39-40",
            Self::Av1 => "filter_units=pass_types=5",
        }
    }

    fn payload(self, unit: &[u8]) -> Result<Option<Vec<u8>>, String> {
        match self {
            Self::Hevc => annexb_st2094_40(unit),
            Self::Av1 => av1_st2094_40(unit),
        }
        .map_err(|error| error.to_string())
    }
}

/// Both reads of one span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hdr10PlusSpanReads {
    pub listing: Vec<String>,
    pub payloads: Vec<String>,
}

/// The two reads covering film seconds `[start, start + duration)` of the
/// video stream at absolute index `stream` of `input` (a path, inherited
/// descriptor or loopback URL: whatever the producer reads).
pub fn hdr10plus_span_reads(
    input: &str,
    codec: Hdr10PlusCodec,
    source_clock: VodSourceClock,
    stream: usize,
    start: f64,
    duration: f64,
) -> Hdr10PlusSpanReads {
    metadata_span_reads(
        input,
        codec.metadata_only(),
        source_clock,
        stream,
        start,
        duration,
    )
}

/// [`hdr10plus_span_reads`] keeping whichever units `metadata_only` (a
/// bitstream filter chain) passes.
pub fn metadata_span_reads(
    input: &str,
    metadata_only: &str,
    source_clock: VodSourceClock,
    stream: usize,
    start: f64,
    duration: f64,
) -> Hdr10PlusSpanReads {
    let read_start = (start - HDR10PLUS_SPAN_LEAD_SECONDS).max(0.0);
    let read_duration = duration + (start - read_start) + HDR10PLUS_SPAN_TAIL_SECONDS;
    let map = format!("0:{stream}");
    let input_args = |args: &mut Vec<String>| {
        args.extend(
            [
                "-hide_banner",
                "-nostdin",
                "-loglevel",
                "error",
                "-copyts",
                "-noaccurate_seek",
                "-itsoffset",
            ]
            .map(str::to_owned),
        );
        args.push(source_clock.input_offset());
        args.extend([
            "-ss".to_owned(),
            format!("{read_start:.6}"),
            "-t".to_owned(),
            format!("{read_duration:.6}"),
            "-i".to_owned(),
            input.to_owned(),
        ]);
    };
    let mut listing = Vec::new();
    input_args(&mut listing);
    listing.extend(
        [
            "-map",
            &map,
            "-map",
            &map,
            "-c:v",
            "copy",
            "-bsf:v:1",
            metadata_only,
            "-f",
            "framecrc",
            "pipe:1",
        ]
        .map(str::to_owned),
    );
    let mut payloads = Vec::new();
    input_args(&mut payloads);
    payloads.extend(
        [
            "-map",
            &map,
            "-c:v",
            "copy",
            "-bsf:v",
            metadata_only,
            "-f",
            "data",
            "pipe:1",
        ]
        .map(str::to_owned),
    );
    Hdr10PlusSpanReads { listing, payloads }
}

/// What a listing read printed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hdr10PlusListing {
    pub time_base: (u32, u32),
    /// Every picture's presentation time.
    pub pictures: Vec<i64>,
    /// Each SEI-only packet's presentation time and size, in read order.
    pub sei_packets: Vec<(i64, usize)>,
}

/// Parse a listing read's `framecrc`: stream 0 is every picture, stream 1
/// the SEI-only packets. Both are copies of one stream, so one time base.
pub fn parse_hdr10plus_listing(framecrc: &str) -> Result<Hdr10PlusListing, String> {
    let mut time_bases = [None, None];
    let mut listing = Hdr10PlusListing::default();
    for line in framecrc.lines() {
        if let Some(rest) = line.strip_prefix("#tb ") {
            let (stream, base) = rest
                .split_once(':')
                .ok_or_else(|| format!("unreadable time base {line:?}"))?;
            let stream: usize = stream
                .trim()
                .parse()
                .map_err(|_| format!("unreadable {line:?}"))?;
            let (num, den) = base
                .trim()
                .split_once('/')
                .ok_or_else(|| format!("unreadable time base {line:?}"))?;
            let base = (
                num.trim()
                    .parse::<u32>()
                    .map_err(|_| format!("unreadable {line:?}"))?,
                den.trim()
                    .parse::<u32>()
                    .map_err(|_| format!("unreadable {line:?}"))?,
            );
            if base.0 == 0 || base.1 == 0 || stream > 1 {
                return Err(format!("unexpected time base {line:?}"));
            }
            time_bases[stream] = Some(base);
            continue;
        }
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        let number = |at: usize| -> Result<i64, String> {
            fields
                .get(at)
                .and_then(|field| field.parse::<i64>().ok())
                .ok_or_else(|| format!("unreadable packet line {line:?}"))
        };
        let pts = number(2)?;
        if pts == i64::MIN {
            return Err(format!("a packet has no presentation time: {line:?}"));
        }
        match number(0)? {
            0 => listing.pictures.push(pts),
            1 => {
                let size = usize::try_from(number(4)?)
                    .map_err(|_| format!("unreadable packet size {line:?}"))?;
                listing.sei_packets.push((pts, size));
            }
            _ => return Err(format!("unexpected stream in {line:?}")),
        }
    }
    match time_bases {
        [Some(pictures), Some(sei)] if pictures == sei => listing.time_base = pictures,
        [Some(pictures), None] if listing.sei_packets.is_empty() => listing.time_base = pictures,
        [None, _] if listing.pictures.is_empty() => {}
        _ => return Err("the listing's two copies disagree on their time base".into()),
    }
    Ok(listing)
}

/// Cut the payload read's bytes by the listing and record every picture.
pub fn assemble_hdr10plus_span(
    codec: Hdr10PlusCodec,
    listing: &Hdr10PlusListing,
    payloads: &[u8],
) -> Result<Hdr10PlusTimeline, String> {
    let mut timeline = Hdr10PlusTimeline::new(listing.time_base);
    for pts in &listing.pictures {
        timeline.picture(*pts);
    }
    for (pts, unit) in split_span_units(listing, payloads)? {
        if let Some(payload) = codec.payload(unit)? {
            timeline
                .insert(pts, &payload)
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(timeline)
}

/// The payload read's bytes cut into its listed packets, each with its
/// presentation time, refused when the two reads disagree.
pub fn split_span_units<'a>(
    listing: &Hdr10PlusListing,
    payloads: &'a [u8],
) -> Result<Vec<(i64, &'a [u8])>, String> {
    let total: usize = listing.sei_packets.iter().map(|(_, size)| size).sum();
    if total != payloads.len() {
        return Err(format!(
            "the payload read wrote {} bytes and its listing describes {total}",
            payloads.len()
        ));
    }
    let mut at = 0;
    Ok(listing
        .sei_packets
        .iter()
        .map(|(pts, size)| {
            let unit = &payloads[at..at + size];
            at += size;
            (*pts, unit)
        })
        .collect())
}

/// A span's timeline from generated HDR10+: every listed picture (film time,
/// as [`hdr10plus_span_reads`] lists them under `source_clock`) takes the
/// message of the shot its source time falls in, `[first_pts, end_pts)` in
/// the scan's own source time base.
pub fn generated_span_timeline(
    listing: &Hdr10PlusListing,
    source_clock: VodSourceClock,
    time_base: (u32, u32),
    shots: &[super::hdr10plus_scan::GeneratedShot],
) -> Result<Hdr10PlusTimeline, String> {
    if !listing.pictures.is_empty() && listing.time_base != time_base {
        return Err(format!(
            "the scan is in {time_base:?} and the title now lists {:?}",
            listing.time_base
        ));
    }
    // The input offset FFmpeg applied, in stream ticks, rounded as it
    // rescales -itsoffset (nearest).
    let (num, den) = (i128::from(time_base.0), i128::from(time_base.1));
    let micros = i128::from(source_clock.origin_microseconds());
    let scaled = micros * den;
    let divisor = 1_000_000 * num;
    let origin = if scaled >= 0 {
        (2 * scaled + divisor) / (2 * divisor)
    } else {
        (2 * scaled - divisor) / (2 * divisor)
    } as i64;
    let mut timeline = Hdr10PlusTimeline::new(time_base);
    for &film in &listing.pictures {
        let source = film + origin;
        let shot = shots
            .partition_point(|shot| shot.first_pts <= source)
            .checked_sub(1)
            .map(|index| &shots[index])
            .filter(|shot| source < shot.end_pts);
        match shot {
            Some(shot) => timeline
                .insert(film, &shot.payload)
                .map_err(|error| error.to_string())?,
            None => timeline.picture(film),
        }
    }
    Ok(timeline)
}

/// The payload for the encoded frame presenting at `film_ticks` (grid
/// ticks, `grid.numerator` per second) of a generation whose trim started at
/// `first_film_ticks`.
pub fn vod_hdr10plus_payload(
    frames: &Hdr10PlusFrames,
    grid: VodFrameGrid,
    film_ticks: u64,
    first_film_ticks: u64,
) -> Result<Option<Arc<[u8]>>, String> {
    if !film_ticks.is_multiple_of(u64::from(grid.denominator)) {
        return Err(format!(
            "encoded frame at {film_ticks} ticks is off its grid"
        ));
    }
    let index = i64::try_from(film_ticks / u64::from(grid.denominator))
        .map_err(|_| "encoded frame index overflows".to_owned())?;
    let (num, den) = frames.time_base();
    if num == 0 || den == 0 || grid.numerator == 0 {
        return Err("the HDR10+ source timeline has no time base".into());
    }
    let first = trim_start_ticks(first_film_ticks, grid.numerator, (num, den))
        .ok_or_else(|| "trim start overflows".to_owned())?;
    // A frame more than a second past the last picture the reads recorded is
    // past what they covered (a container duration shorter than the stream,
    // a truncated read): it gets no message rather than the last picture's.
    let at =
        i128::from(film_ticks) * i128::from(den) / (i128::from(grid.numerator) * i128::from(num));
    let second = i128::from(den) / i128::from(num).max(1);
    if frames
        .last_pts()
        .is_none_or(|last| at > i128::from(last) + second)
    {
        return Ok(None);
    }
    Ok(frames
        .for_rate_grid(index, (grid.numerator, grid.denominator), first)
        .cloned())
}

/// The first source tick `trim=start=` keeps, as FFmpeg computes it: the
/// start is printed to nine decimals (`vod.rs`), parsed to whole
/// microseconds (truncating), and rescaled to the stream's time base to the
/// nearest tick; a picture at or after that tick is kept.
fn trim_start_ticks(film_ticks: u64, timescale: u32, time_base: (u32, u32)) -> Option<i64> {
    let nanos = (i128::from(film_ticks) * 1_000_000_000 * 2 + i128::from(timescale))
        / (2 * i128::from(timescale));
    let micros = nanos / 1_000;
    let (num, den) = (i128::from(time_base.0), i128::from(time_base.1));
    let scaled = micros * den;
    let divisor = 1_000_000 * num;
    i64::try_from((2 * scaled + divisor) / (2 * divisor)).ok()
}

#[cfg(test)]
#[path = "vod_hdr10plus_tests.rs"]
mod tests;
