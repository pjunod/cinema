//! Streaming proof of independent cut points in a held 48 kHz TrueHD track.
//!
//! Major sync identifies a legal cut. The verified decoded sample clock
//! chooses its position and timestamps the output. Native increments are
//! retained separately because they can differ within a major-sync interval.

use std::io::{self, Read, Seek, SeekFrom};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::fmp4::{self, Fragment, Init, Run, Sample, Segment, TrackFragment};
use crate::segplan::{FragmentIndex, PlanCut, PlanEntry, PlanEntryKind, SegmentPlan};

const TRUEHD_SYNC: [u8; 4] = [0xf8, 0x72, 0x6f, 0xba];
const SAMPLES_PER_UNIT: u64 = 40;
const MAX_UNIT_BYTES: usize = 0x0fff * 2;

/// Sample flags for one copied access unit: only a major sync is a sync
/// sample. The decoder recognizes a major sync by this word alone.
pub(crate) fn access_unit_sample_flags(unit: &[u8]) -> u32 {
    if unit.get(4..8) == Some(&TRUEHD_SYNC[..]) {
        0x0200_0000
    } else {
        0x0101_0000
    }
}

#[derive(Debug, thiserror::Error)]
#[error("TrueHD interval differs from its frozen source")]
pub struct TrueHdIntervalDigestMismatch;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrueHdInterval {
    pub native_start_ticks: u64,
    pub decoded_start_ticks: u64,
    pub decoded_ticks: u64,
    pub first_byte: u64,
    pub byte_len: u64,
    pub encoded_sha256: [u8; 32],
}

impl TrueHdInterval {
    /// Regenerate an independently decodable interval from a held elementary
    /// spool. Container positions and shared file offsets cannot prove this.
    pub fn read_verified(
        &self,
        mut spool: impl Read + Seek,
        max_bytes: usize,
    ) -> io::Result<Vec<u8>> {
        let length = usize::try_from(self.byte_len)
            .ok()
            .filter(|&length| (8..=max_bytes).contains(&length))
            .ok_or_else(|| invalid("TrueHD interval exceeds its read allowance"))?;
        spool.seek(SeekFrom::Start(self.first_byte))?;
        let mut bytes = vec![0_u8; length];
        spool.read_exact(&mut bytes)?;
        if <[u8; 32]>::from(Sha256::digest(&bytes)) != self.encoded_sha256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                TrueHdIntervalDigestMismatch,
            ));
        }
        Ok(bytes)
    }

    /// Produce one independent fMP4 segment directly from the held elementary
    /// bytes. The FFmpeg-generated init is frozen for the title and verified
    /// against this interval's opening major sync. The shared container writer
    /// emits the requested absolute decode time and copies every access unit.
    pub fn materialize(
        &self,
        spool: impl Read + Seek,
        init: &Init,
        decode_time: u64,
        sequence: u32,
        max_segment_bytes: usize,
    ) -> io::Result<Segment> {
        let config = fmp4::truehd_sample_entry_config(init)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if self.decoded_ticks == 0 || !self.decoded_ticks.is_multiple_of(SAMPLES_PER_UNIT) {
            return Err(invalid("invalid TrueHD interval duration"));
        }
        let count = usize::try_from(self.decoded_ticks / SAMPLES_PER_UNIT)
            .map_err(|_| invalid("TrueHD sample count exceeds its allowance"))?;
        // The existing writer emits at most four words per sample, plus a
        // single sidx, moof headers and the mdat header for this audio track.
        let overhead = count
            .checked_mul(16)
            .and_then(|bytes| bytes.checked_add(2048))
            .ok_or_else(|| invalid("TrueHD fragment overhead overflows"))?;
        let allowance = max_segment_bytes
            .checked_sub(overhead)
            .ok_or_else(|| invalid("TrueHD fragment exceeds its byte allowance"))?;
        let bytes = self.read_verified(spool, allowance)?;
        if count > bytes.len() / 8 {
            return Err(invalid("TrueHD fragment has too few access-unit bytes"));
        }

        let mut samples = Vec::with_capacity(count);
        let mut remaining = bytes.as_slice();
        for index in 0..count {
            let unit = remaining
                .get(..8)
                .ok_or_else(|| invalid("truncated TrueHD access unit"))?;
            let size = usize::from(u16::from_be_bytes([unit[0], unit[1]]) & 0x0fff) * 2;
            let (unit, tail) = remaining
                .split_at_checked(size)
                .filter(|(unit, _)| unit.len() >= 8)
                .ok_or_else(|| invalid("invalid TrueHD access-unit size"))?;
            let sync = major_sync(unit)?;
            if (index == 0 && !sync) || (sync && unit[8..12] != config[..4]) {
                return Err(invalid(
                    "TrueHD interval lacks the frozen decoder configuration",
                ));
            }
            samples.push(Sample {
                duration: SAMPLES_PER_UNIT as u32,
                size: size as u32,
                size_at: None,
                flags: if sync { 0x0200_0000 } else { 0x0101_0000 },
                cto: 0,
            });
            remaining = tail;
        }
        if !remaining.is_empty() || decode_time.checked_add(self.decoded_ticks).is_none() {
            return Err(invalid(
                "TrueHD fragment does not end on its frozen boundary",
            ));
        }
        let fragment = Fragment {
            mdat_payload: 0..bytes.len(),
            bytes,
            tracks: vec![TrackFragment {
                track_id: init.tracks[0].id,
                base_decode_time: decode_time,
                runs: vec![Run {
                    version: 0,
                    composition_offsets_present: false,
                    data_offset: 0,
                    data_offset_at: None,
                    samples,
                }],
            }],
        };
        fmp4::merge(&[fragment], init, sequence)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn major_sync(unit: &[u8]) -> io::Result<bool> {
    if unit[4..8] != TRUEHD_SYNC {
        return Ok(false);
    }
    let header = unit
        .get(4..)
        .filter(|header| header.len() >= 28)
        .ok_or_else(|| invalid("truncated TrueHD major sync"))?;
    let size = if header[25] & 1 != 0 {
        30 + 2 * usize::from(header[26] >> 4)
    } else {
        28
    };
    let header = header
        .get(..size)
        .ok_or_else(|| invalid("truncated TrueHD major sync extension"))?;
    if header[4] >> 4 != 0 {
        return Err(invalid("TrueHD track is not 48 kHz"));
    }

    // The checksum excludes the last four bytes from the polynomial pass.
    // Its two trailing words are stored little-endian.
    let mut crc = 0_u16;
    for byte in &header[..size - 4] {
        crc ^= u16::from(*byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 == 0 {
                crc << 1
            } else {
                (crc << 1) ^ 0x002d
            };
        }
    }
    let correction = u16::from_le_bytes([header[size - 4], header[size - 3]]);
    let stored = u16::from_le_bytes([header[size - 2], header[size - 1]]);
    if crc.swap_bytes() ^ correction != stored {
        return Err(invalid("TrueHD major sync checksum mismatch"));
    }
    Ok(true)
}

/// A presentation observation from the held demuxer's rational stream clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackHeadPts {
    pub pts: i64,
    pub time_base_num: u32,
    pub time_base_den: u32,
}

pub const MAX_FRAMECRC_HEAD_BYTES: usize = 64 * 1024;

impl TrackHeadPts {
    /// The selected 48 kHz TrueHD packet is stream zero in the held demux.
    pub fn from_truehd_framecrc(prefix: &str) -> io::Result<Self> {
        Self::from_framecrc(prefix, "0", "audio", Some(("truehd", "48000")))
    }

    /// The selected video packet is stream one in the same held demux, carrying
    /// original presentation time even when its decode clock starts earlier.
    pub fn video_from_framecrc(prefix: &str) -> io::Result<Self> {
        Self::from_framecrc(prefix, "1", "video", None)
    }

    fn from_framecrc(
        prefix: &str,
        stream: &str,
        media_kind: &str,
        audio: Option<(&str, &str)>,
    ) -> io::Result<Self> {
        if prefix.len() > MAX_FRAMECRC_HEAD_BYTES {
            return Err(clock_error());
        }
        let mut time_base = None;
        let mut media_type = None;
        let mut codec = None;
        let mut sample_rate = None;
        for line in prefix.split_inclusive('\n') {
            let line = line.strip_suffix('\n').ok_or_else(clock_error)?;
            if let Some((tag_stream, value)) = line
                .strip_prefix('#')
                .and_then(|tag| tag.split_once(": "))
                .and_then(|(header, value)| header.rsplit_once(' ').map(|head| (head, value)))
                .filter(|((_, ordinal), _)| *ordinal == stream)
            {
                let (tag, _) = tag_stream;
                let slot = match tag {
                    "tb" => &mut time_base,
                    "media_type" => &mut media_type,
                    "codec_id" => &mut codec,
                    "sample_rate" => &mut sample_rate,
                    _ => continue,
                };
                if slot.replace(value).is_some() {
                    return Err(clock_error());
                }
            } else if !line.starts_with('#') {
                let mut values = line.split(',').map(str::trim);
                if values.next() != Some(stream) {
                    continue;
                }
                if media_type != Some(media_kind)
                    || codec.is_none()
                    || audio.is_some_and(|(name, rate)| {
                        codec != Some(name) || sample_rate != Some(rate)
                    })
                {
                    return Err(clock_error());
                }
                let pts = values
                    .nth(1)
                    .ok_or_else(clock_error)?
                    .parse()
                    .map_err(|_| clock_error())?;
                let size = values
                    .nth(1)
                    .ok_or_else(clock_error)?
                    .parse::<usize>()
                    .map_err(|_| clock_error())?;
                if size == 0
                    || (audio.is_some() && size < 8)
                    || !values.next().is_some_and(|sum| sum.starts_with("0x"))
                {
                    return Err(clock_error());
                }
                let (num, den) = time_base
                    .and_then(|raw| raw.split_once('/'))
                    .ok_or_else(clock_error)?;
                let time_base_num = num.parse().map_err(|_| clock_error())?;
                let time_base_den = den.parse().map_err(|_| clock_error())?;
                if time_base_num == 0 || time_base_den == 0 {
                    return Err(clock_error());
                }
                return Ok(Self {
                    pts,
                    time_base_num,
                    time_base_den,
                });
            }
        }
        Err(clock_error())
    }
}

/// Streaming packet-clock evidence from the same held demux as the spool.
/// Packet sizes are proved against elementary access-unit boundaries after EOF.
#[derive(Default)]
pub struct TrueHdPacketClock {
    time_base: Option<(u32, u32)>,
    first_pts: Option<i64>,
    last_pts: Option<i64>,
    packets: u64,
    sizes: Sha256,
}

impl TrueHdPacketClock {
    pub fn observe(&mut self, line: &str) -> io::Result<()> {
        if let Some(raw) = line.strip_prefix("#tb 0: ") {
            let (num, den) = raw.split_once('/').ok_or_else(clock_error)?;
            let num = num.parse::<u32>().map_err(|_| clock_error())?;
            let den = den.parse::<u32>().map_err(|_| clock_error())?;
            if num == 0 || den == 0 || self.time_base.replace((num, den)).is_some() {
                return Err(clock_error());
            }
        } else if !line.starts_with('#') {
            let mut fields = line.split(',').map(str::trim);
            if fields.next() != Some("0") {
                return Ok(());
            }
            let pts = fields
                .nth(1)
                .ok_or_else(clock_error)?
                .parse::<i64>()
                .map_err(|_| clock_error())?;
            let size = fields
                .nth(1)
                .ok_or_else(clock_error)?
                .parse::<u32>()
                .map_err(|_| clock_error())?;
            if size < 8 || self.last_pts.is_some_and(|previous| pts < previous) {
                return Err(clock_error());
            }
            let first = *self.first_pts.get_or_insert(pts);
            let (num, den) = self.time_base.ok_or_else(clock_error)?;
            let source_quantum = i128::from(num) * 48_000;
            let observed = (i128::from(pts) - i128::from(first)) * source_quantum;
            let expected =
                i128::from(self.packets) * i128::from(SAMPLES_PER_UNIT) * i128::from(den);
            // A container may round the head and later packets differently.
            // One source clock tick accounts for both rounding errors.
            if observed.abs_diff(expected) > source_quantum.unsigned_abs() {
                return Err(invalid("TrueHD packet clock has a discontinuity"));
            }
            self.last_pts = Some(pts);
            self.packets = self.packets.checked_add(1).ok_or_else(clock_error)?;
            self.sizes.update(size.to_be_bytes());
        }
        Ok(())
    }
}

#[derive(Debug)]
struct ScannedIntervals {
    intervals: Vec<TrueHdInterval>,
    format_info: [u8; 4],
    sizes_sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrueHdVideoTiming {
    /// First audio access unit in the video output's 48 kHz clock. Retain a
    /// negative value so the muxer can shift both tracks by a common amount.
    pub audio_start_ticks: i64,
    pub audio_leads_video: bool,
    /// Desired native audio cut points relative to the first access unit.
    pub cut_ticks: Vec<u64>,
}

fn clock_error() -> io::Error {
    invalid("TrueHD and video lack a representable common presentation clock")
}

/// Convert the frozen video plan's decode boundaries to presentation time.
/// Each cut uses its indexed composition offset. A nonmonotonic or missing
/// presentation clock cannot describe a continuous independent soundtrack.
pub fn align_truehd_to_video(
    index: &FragmentIndex,
    plan: &SegmentPlan,
    video_head: TrackHeadPts,
    audio_head: TrackHeadPts,
) -> io::Result<TrueHdVideoTiming> {
    let scale = i128::from(index.timescale);
    if scale == 0
        || index.timescale != plan.timescale
        || video_head.time_base_num == 0
        || video_head.time_base_den == 0
        || audio_head.time_base_num == 0
        || audio_head.time_base_den == 0
    {
        return Err(clock_error());
    }
    let video_source_den = i128::from(video_head.time_base_den);
    let audio_source_den = i128::from(audio_head.time_base_den);
    let video_source_pts =
        i128::from(video_head.pts) * i128::from(video_head.time_base_num) * audio_source_den;
    let audio_source_pts =
        i128::from(audio_head.pts) * i128::from(audio_head.time_base_num) * video_source_den;
    let delta_source = video_source_pts
        .checked_sub(audio_source_pts)
        .ok_or_else(clock_error)?;
    let source_den = video_source_den * audio_source_den;
    let common_den = source_den * scale;
    let source_offset = delta_source.checked_mul(scale).ok_or_else(clock_error)?;

    let first = index.rows.first().ok_or_else(clock_error)?;
    let first_entry = plan.entries.first().ok_or_else(clock_error)?;
    if first_entry.kind != PlanEntryKind::Video || first_entry.start_ticks != first.dts {
        return Err(clock_error());
    }
    let first_cto = i128::from(first.first_cto.ok_or_else(clock_error)?);
    let audio_start_num = first_cto
        .checked_mul(source_den)
        .and_then(|first_visible| first_visible.checked_sub(source_offset))
        .and_then(|audio_start| audio_start.checked_mul(48_000))
        .ok_or_else(clock_error)?;
    // Quantize only once into the output audio track's 48 kHz timescale.
    let audio_start_ticks = i64::try_from(
        audio_start_num
            .checked_add(common_den / 2)
            .ok_or_else(clock_error)?
            .div_euclid(common_den),
    )
    .map_err(|_| clock_error())?;

    let mut rows = index.rows.iter();
    let mut cut_ticks = Vec::with_capacity(plan.entries.len() - 1);
    let mut last_presentation = 0;
    for entry in plan.entries.iter().skip(1) {
        if entry.kind != PlanEntryKind::Video {
            return Err(clock_error());
        }
        let row = rows
            .find(|row| row.dts >= entry.start_ticks)
            .filter(|row| row.dts == entry.start_ticks)
            .ok_or_else(clock_error)?;
        let presentation = i128::from(row.dts) - i128::from(first.dts)
            + i128::from(row.first_cto.ok_or_else(clock_error)?)
            - first_cto;
        if presentation <= last_presentation {
            return Err(clock_error());
        }
        last_presentation = presentation;
        let cut_num = presentation
            .checked_mul(source_den)
            .and_then(|boundary| boundary.checked_add(source_offset))
            .and_then(|boundary| boundary.checked_mul(48_000))
            .ok_or_else(clock_error)?;
        // Choose the first access unit at or after the desired boundary.
        let cut = cut_num.div_euclid(common_den) + i128::from(cut_num.rem_euclid(common_den) != 0);
        let cut = u64::try_from(cut).map_err(|_| clock_error())?;
        if cut <= cut_ticks.last().copied().unwrap_or(0) {
            return Err(clock_error());
        }
        cut_ticks.push(cut);
    }
    Ok(TrueHdVideoTiming {
        audio_start_ticks,
        audio_leads_video: delta_source > 0,
        cut_ticks,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct TrueHdCutBounds {
    pub max_delay_ticks: u64,
    pub max_interval_ticks: u64,
    pub max_interval_bytes: u64,
}

/// Fully scanned audio intervals on the frozen video presentation timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedTrueHdTimeline {
    // Existing copy artifacts are also bound to the exact plan by the
    // enclosing demand key. Keep those readable across upgrades.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    video_clock: Option<[u8; 32]>,
    audio_start_ticks: i64,
    audio_leads_video: bool,
    intervals: Vec<TrueHdInterval>,
    format_info: [u8; 4],
    sizes_sha256: [u8; 32],
}

// Segment count alone cannot establish that two video grids share
// presentation boundaries. Admission estimates do not affect the clock.
fn video_clock_digest(plan: &SegmentPlan) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"truehd-video-clock-v1");
    hash.update(plan.version.to_le_bytes());
    hash.update(plan.timescale.to_le_bytes());
    for entry in &plan.entries {
        hash.update(entry.index.to_le_bytes());
        hash.update([u8::from(entry.kind == PlanEntryKind::Video)]);
        hash.update(entry.start_ticks.to_le_bytes());
        hash.update(entry.duration_ticks.to_le_bytes());
    }
    hash.finalize().into()
}

impl PreparedTrueHdTimeline {
    pub fn from_held_spool(
        spool: impl Read,
        framecrc_head: &str,
        video_index: &FragmentIndex,
        video_plan: &SegmentPlan,
        video_head: TrackHeadPts,
        bounds: TrueHdCutBounds,
    ) -> io::Result<Self> {
        let audio_head = TrackHeadPts::from_truehd_framecrc(framecrc_head)?;
        let timing = align_truehd_to_video(video_index, video_plan, video_head, audio_head)?;
        let scanned = scan_intervals(
            spool,
            &timing.cut_ticks,
            bounds.max_delay_ticks,
            bounds.max_interval_ticks,
            bounds.max_interval_bytes,
        )?;
        Ok(Self {
            video_clock: Some(video_clock_digest(video_plan)),
            audio_start_ticks: timing.audio_start_ticks,
            audio_leads_video: timing.audio_leads_video,
            intervals: scanned.intervals,
            format_info: scanned.format_info,
            sizes_sha256: scanned.sizes_sha256,
        })
    }

    pub fn verify_packet_clock(&self, clock: TrueHdPacketClock) -> io::Result<()> {
        let decoded_samples = self.intervals.iter().try_fold(0_u64, |total, interval| {
            total
                .checked_add(interval.decoded_ticks)
                .ok_or_else(clock_error)
        })?;
        if clock.packets == 0
            || clock.packets.checked_mul(SAMPLES_PER_UNIT) != Some(decoded_samples)
            || <[u8; 32]>::from(clock.sizes.finalize()) != self.sizes_sha256
        {
            return Err(invalid(
                "TrueHD packet boundaries differ from its held elementary spool",
            ));
        }
        Ok(())
    }

    pub fn verify_init(&self, init: &Init) -> io::Result<()> {
        let config = fmp4::truehd_sample_entry_config(init).map_err(io::Error::other)?;
        if config[..4] != self.format_info {
            return Err(invalid(
                "TrueHD init and elementary stream use different decoder configurations",
            ));
        }
        Ok(())
    }

    pub fn audio_start_ticks(&self) -> i64 {
        self.audio_start_ticks
    }

    pub fn intervals(&self) -> &[TrueHdInterval] {
        &self.intervals
    }

    /// The current split video has a zero-based decode clock. Retain its
    /// clock and every audio access unit whenever the shared origin fits it.
    pub fn plan_on_unshifted_video(&self, video: &SegmentPlan) -> io::Result<SegmentPlan> {
        // On the current HLS path mpv discards initial TrueHD bursts when
        // an alternate begins before the first displayed video frame.
        if self.audio_leads_video {
            return Err(invalid(
                "split TrueHD starts before the first displayed video frame",
            ));
        }
        let start = u64::try_from(self.audio_start_ticks).map_err(|_| clock_error())?;
        if self.intervals.len() != video.entries.len() || self.intervals.is_empty() {
            return Err(clock_error());
        }
        if self
            .video_clock
            .is_some_and(|clock| clock != video_clock_digest(video))
        {
            return Err(invalid(
                "TrueHD was prepared for different video boundaries",
            ));
        }
        let mut entries = Vec::with_capacity(self.intervals.len());
        let mut max_duration = 0;
        for (video_entry, interval) in video.entries.iter().zip(&self.intervals) {
            let start_ticks = start
                .checked_add(interval.decoded_start_ticks)
                .ok_or_else(clock_error)?;
            let previous_end = entries.last().map_or(start, PlanEntry::end_ticks);
            if start_ticks != previous_end
                || interval.decoded_ticks == 0
                || start_ticks.checked_add(interval.decoded_ticks).is_none()
            {
                return Err(clock_error());
            }
            max_duration = max_duration.max(interval.decoded_ticks);
            entries.push(PlanEntry {
                index: video_entry.index,
                kind: PlanEntryKind::AudioTail,
                start_ticks,
                duration_ticks: interval.decoded_ticks,
                est_bytes: interval.byte_len.saturating_add(
                    (interval.decoded_ticks / SAMPLES_PER_UNIT)
                        .saturating_mul(16)
                        .saturating_add(2048),
                ),
                cut: PlanCut::Clean,
                fragments: 0,
            });
        }
        let target_duration =
            u32::try_from(max_duration.div_ceil(48_000)).map_err(|_| clock_error())?;
        Ok(SegmentPlan {
            version: video.version,
            timescale: 48_000,
            entries,
            target_duration,
        })
    }

    /// Materialize an interval using the shift shared with the frozen video
    /// presentation. A true leading audio interval requires the same shift
    /// for both tracks, so no sample or timestamp is silently clamped.
    pub fn materialize(
        &self,
        index: u32,
        spool: impl Read + Seek,
        init: &Init,
        shared_shift_ticks: u64,
        max_segment_bytes: usize,
    ) -> io::Result<Segment> {
        let interval = self
            .intervals
            .get(index as usize)
            .ok_or_else(|| invalid("unknown TrueHD interval"))?;
        let start = i128::from(interval.decoded_start_ticks)
            + i128::from(shared_shift_ticks)
            + i128::from(self.audio_start_ticks);
        let start = u64::try_from(start).map_err(|_| clock_error())?;
        let sequence = index.checked_add(1).ok_or_else(clock_error)?;
        interval.materialize(spool, init, start, sequence, max_segment_bytes)
    }
}

/// Snap desired film-time starts forward to verified major syncs. The stream
/// is read once and only one digest per interval is kept. The start at zero is
/// implicit. Bounds come from the caller's existing segment publication plan.
pub fn truehd_intervals(
    input: impl Read,
    requested_ticks: &[u64],
    max_cut_delay_ticks: u64,
    max_interval_ticks: u64,
    max_interval_bytes: u64,
) -> io::Result<Vec<TrueHdInterval>> {
    scan_intervals(
        input,
        requested_ticks,
        max_cut_delay_ticks,
        max_interval_ticks,
        max_interval_bytes,
    )
    .map(|scanned| scanned.intervals)
}

fn scan_intervals(
    mut input: impl Read,
    requested_ticks: &[u64],
    max_cut_delay_ticks: u64,
    max_interval_ticks: u64,
    max_interval_bytes: u64,
) -> io::Result<ScannedIntervals> {
    if requested_ticks.first() == Some(&0)
        || !requested_ticks.windows(2).all(|pair| pair[0] < pair[1])
    {
        return Err(invalid(
            "TrueHD starts must be positive and strictly ordered",
        ));
    }

    let mut intervals = Vec::new();
    let mut unit = [0_u8; MAX_UNIT_BYTES];
    let mut previous_raw_time: Option<u16> = None;
    let mut format_info = None;
    let (mut native_tick, mut decoded_tick, mut byte_offset) = (0_u64, 0_u64, 0_u64);
    let (mut first_native, mut first_decoded, mut first_byte) = (0_u64, 0_u64, 0_u64);
    let mut digest = Sha256::new();
    let mut sizes = Sha256::new();
    loop {
        match input.read(&mut unit[..1]) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
        input.read_exact(&mut unit[1..4])?;
        let size = usize::from(u16::from_be_bytes([unit[0], unit[1]]) & 0x0fff) * 2;
        if size < 8 {
            return Err(invalid("invalid TrueHD access-unit size"));
        }
        input.read_exact(&mut unit[4..size])?;
        let sync = major_sync(&unit[..size])?;
        if sync {
            let format: [u8; 4] = unit[8..12].try_into().expect("validated major sync");
            if *format_info.get_or_insert(format) != format {
                return Err(invalid(
                    "TrueHD decoder configuration changes within the source",
                ));
            }
        }
        let raw_time = u16::from_be_bytes([unit[2], unit[3]]);
        if let Some(previous) = previous_raw_time.replace(raw_time) {
            let delta = raw_time.wrapping_sub(previous);
            if delta == 0 {
                return Err(invalid("TrueHD access-unit clock did not advance"));
            }
            native_tick = native_tick
                .checked_add(u64::from(delta))
                .ok_or_else(|| invalid("TrueHD native clock overflow"))?;
        } else if !sync {
            return Err(invalid("TrueHD source must begin at a major sync"));
        }

        if let Some(&target) = requested_ticks
            .get(intervals.len())
            .filter(|&&target| sync && decoded_tick >= target)
        {
            if decoded_tick - target > max_cut_delay_ticks
                || requested_ticks
                    .get(intervals.len() + 1)
                    .is_some_and(|&next| next <= decoded_tick)
            {
                return Err(invalid(
                    "TrueHD major sync lies outside the requested cut window",
                ));
            }
            intervals.push(TrueHdInterval {
                native_start_ticks: first_native,
                decoded_start_ticks: first_decoded,
                decoded_ticks: decoded_tick - first_decoded,
                first_byte,
                byte_len: byte_offset - first_byte,
                encoded_sha256: std::mem::take(&mut digest).finalize().into(),
            });
            (first_native, first_decoded, first_byte) = (native_tick, decoded_tick, byte_offset);
        }

        digest.update(&unit[..size]);
        sizes.update((size as u32).to_be_bytes());
        byte_offset = byte_offset
            .checked_add(size as u64)
            .ok_or_else(|| invalid("TrueHD byte count overflow"))?;
        decoded_tick = decoded_tick
            .checked_add(SAMPLES_PER_UNIT)
            .ok_or_else(|| invalid("TrueHD decoded clock overflow"))?;
        if byte_offset - first_byte > max_interval_bytes
            || decoded_tick - first_decoded > max_interval_ticks
        {
            return Err(invalid("TrueHD interval exceeds its publication allowance"));
        }
    }
    if intervals.len() != requested_ticks.len() || byte_offset == 0 {
        return Err(invalid("TrueHD source lacks all requested major syncs"));
    }
    intervals.push(TrueHdInterval {
        native_start_ticks: first_native,
        decoded_start_ticks: first_decoded,
        decoded_ticks: decoded_tick - first_decoded,
        first_byte,
        byte_len: byte_offset - first_byte,
        encoded_sha256: digest.finalize().into(),
    });
    let format_info = format_info.ok_or_else(|| invalid("TrueHD has no decoder configuration"))?;
    Ok(ScannedIntervals {
        intervals,
        format_info,
        sizes_sha256: sizes.finalize().into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fmp4::CutClass;
    use crate::segplan::{IndexRow, SourceIdentity};

    fn major_access_unit(tick: u16, format: [u8; 4]) -> [u8; 32] {
        let mut unit = [0; 32];
        unit[..2].copy_from_slice(&16_u16.to_be_bytes());
        unit[2..4].copy_from_slice(&tick.to_be_bytes());
        unit[4..8].copy_from_slice(&TRUEHD_SYNC);
        unit[8..12].copy_from_slice(&format);
        let crc = unit[4..28].iter().fold(0_u16, |crc, &byte| {
            (0..8).fold(crc ^ (u16::from(byte) << 8), |crc, _| {
                (crc << 1) ^ if crc & 0x8000 == 0 { 0 } else { 0x002d }
            })
        });
        unit[30..32].copy_from_slice(&crc.swap_bytes().to_le_bytes());
        unit
    }

    #[test]
    fn scan_rejects_a_new_decoder_configuration_after_an_independent_cut() {
        let first = major_access_unit(0, [0, 0, 0, 1]);
        let same = major_access_unit(40, [0, 0, 0, 1]);
        let different = major_access_unit(80, [0, 0, 0, 2]);
        let unchanged = [first, same].concat();
        let changed = [first, same, different].concat();
        let scanned = scan_intervals(unchanged.as_slice(), &[40], 0, 120, 128)
            .expect("unchanged major sync configuration");
        assert_eq!(
            (scanned.intervals.len(), scanned.format_info),
            (2, [0, 0, 0, 1])
        );
        let error = scan_intervals(changed.as_slice(), &[40], 0, 120, 128)
            .expect_err("changed major sync configuration");
        assert!(error.to_string().contains("configuration changes"));
    }

    #[test]
    fn native_clock_drift_cannot_shift_a_cut_on_the_decoded_timeline() {
        let access_units = [0, 80, 160].map(|tick| major_access_unit(tick, [0, 0, 0, 1]));
        let intervals = truehd_intervals(access_units.concat().as_slice(), &[80], 0, 120, 128)
            .expect("decoded cut follows the sample clock");
        assert_eq!(intervals[0].decoded_ticks, 80);
        assert_eq!(intervals[1].decoded_start_ticks, 80);
        assert_eq!(intervals[1].native_start_ticks, 160);
        assert_eq!(intervals[1].first_byte, 64);
    }

    #[test]
    fn variable_native_ticks_can_wrap_at_an_exact_decoded_cut() {
        let access_units = [65_520, 23, 63, 120].map(|tick| major_access_unit(tick, [0, 0, 0, 1]));
        let intervals = truehd_intervals(access_units.concat().as_slice(), &[40], 0, 160, 128)
            .expect("native clock wraps at the decoded cut");
        assert_eq!(intervals[0].decoded_ticks, 40);
        assert_eq!(intervals[1].decoded_start_ticks, 40);
        assert_eq!(intervals[1].native_start_ticks, 39);
        assert_eq!(intervals[1].first_byte, 32);
    }

    #[test]
    fn truehd_framecrc_head_keeps_the_source_rational_pts() {
        let prefix = "#software: Lavf62.12.103\n#tb 0: 1/1000\n#media_type 0: audio\n\
            #codec_id 0: truehd\n#sample_rate 0: 48000\n#channel_layout_name 0: 5.1(side)\n\
            0, -126, -125, 1, 520, 0xf0c6f673\n";
        assert_eq!(
            TrackHeadPts::from_truehd_framecrc(prefix).expect("selected audio head timestamp"),
            TrackHeadPts {
                pts: -125,
                time_base_num: 1,
                time_base_den: 1_000
            },
        );
        for unrelated in ["0/1000", "1/0", "48/0"] {
            assert!(
                TrackHeadPts::from_truehd_framecrc(&prefix.replace("1/1000", unrelated)).is_err()
            );
        }
        assert!(TrackHeadPts::from_truehd_framecrc(&prefix.replace("48000", "96000")).is_err());
        assert!(TrackHeadPts::from_truehd_framecrc(prefix.trim_end()).is_err());
    }

    #[test]
    fn truehd_packet_clock_rejects_gap_after_a_quantized_prefix() {
        let mut clock = TrueHdPacketClock::default();
        clock.observe("#tb 0: 1/1000").expect("audio time base");
        for pts in [0, 1, 2] {
            clock
                .observe(&format!("0, {pts}, {pts}, 1, 520, 0x0"))
                .expect("contiguous quantized timestamp");
        }
        let error = clock
            .observe("0, 5, 5, 1, 520, 0x0")
            .expect_err("discontinuous timestamp");
        assert!(error.to_string().contains("clock has a discontinuity"));
    }

    #[test]
    fn held_demux_keeps_selected_video_and_audio_clocks_in_one_origin() {
        let prefix = concat!(
            "#tb 0: 1/1000\n#media_type 0: audio\n#codec_id 0: truehd\n#sample_rate 0: 48000\n",
            "#tb 1: 1/1000\n#media_type 1: video\n#codec_id 1: h264\n",
            "1, -83, 0, 41, 748, 0x8eb501db\n",
            "1, -42, 125, 41, 16, 0x226404bd, F=0x0\n",
            "0, -1, 6, 1, 520, 0xf0c6f673\n",
        );
        assert_eq!(
            TrackHeadPts::video_from_framecrc(prefix)
                .expect("selected video head timestamp")
                .pts,
            0
        );
        assert_eq!(
            TrackHeadPts::from_truehd_framecrc(prefix)
                .expect("selected audio head timestamp")
                .pts,
            6
        );
    }

    #[test]
    fn prepared_truehd_rejects_shifted_video_cuts_with_the_same_segment_count() {
        let spool = [0, 40, 80]
            .map(|tick| major_access_unit(tick, [0, 0, 0, 1]))
            .concat();
        let index = FragmentIndex::new(
            48_000,
            [0, 40]
                .into_iter()
                .map(|dts| IndexRow {
                    dts,
                    first_cto: Some(0),
                    duration: if dts == 0 { 40 } else { 80 },
                    bytes: 400,
                    video_bytes: 300,
                    class: CutClass::CleanIdr,
                })
                .collect(),
            "init",
            SourceIdentity::new(800, 0, "copy"),
        );
        let mut plan = SegmentPlan {
            version: index.version,
            timescale: index.timescale,
            entries: index
                .rows
                .iter()
                .enumerate()
                .map(|(i, row)| PlanEntry {
                    index: i as u32,
                    kind: PlanEntryKind::Video,
                    start_ticks: row.dts,
                    duration_ticks: row.duration,
                    est_bytes: 400,
                    cut: PlanCut::Clean,
                    fragments: 1,
                })
                .collect(),
            target_duration: 1,
        };
        let timeline = PreparedTrueHdTimeline::from_held_spool(
            spool.as_slice(),
            "#tb 0: 1/48000\n#media_type 0: audio\n#codec_id 0: truehd\n#sample_rate 0: 48000\n0, 0, 0, 40, 32, 0xf0c6f673\n",
            &index, &plan, TrackHeadPts { pts: 0, time_base_num: 1, time_base_den: 48000 },
            TrueHdCutBounds { max_delay_ticks: 0, max_interval_ticks: 120, max_interval_bytes: 128 },
        ).expect("prepare two intervals");
        let bytes = serde_json::to_vec(&timeline).expect("seal timeline");
        let recovered: PreparedTrueHdTimeline = serde_json::from_slice(&bytes).expect("recover");
        plan.entries[0].est_bytes += 1;
        assert!(recovered.plan_on_unshifted_video(&plan).is_ok());
        plan.entries[0].duration_ticks = 80;
        plan.entries[1].start_ticks = 80;
        plan.entries[1].duration_ticks = 40;
        assert!(recovered.plan_on_unshifted_video(&plan).is_err());
    }

    #[test]
    fn split_truehd_cuts_follow_video_pts_on_a_shared_origin() {
        let mut index = FragmentIndex::new(
            16_000,
            [(0, 1_328), (32_000, 800)]
                .into_iter()
                .map(|(dts, cto)| IndexRow {
                    dts,
                    first_cto: Some(cto),
                    duration: 32_000,
                    bytes: 400,
                    video_bytes: 300,
                    class: CutClass::CleanIdr,
                })
                .collect(),
            "init",
            SourceIdentity::new(800, 0, "copy"),
        );
        let plan = SegmentPlan {
            version: index.version,
            timescale: index.timescale,
            entries: index
                .rows
                .iter()
                .enumerate()
                .map(|(i, row)| PlanEntry {
                    index: i as u32,
                    kind: PlanEntryKind::Video,
                    start_ticks: row.dts,
                    duration_ticks: row.duration,
                    est_bytes: u64::from(row.bytes),
                    cut: PlanCut::Clean,
                    fragments: 1,
                })
                .collect(),
            target_duration: 2,
        };
        let origin = TrackHeadPts {
            pts: 0,
            time_base_num: 1,
            time_base_den: 1_000,
        };
        assert_eq!(
            align_truehd_to_video(&index, &plan, origin, origin).expect("shared timestamp origin"),
            TrueHdVideoTiming {
                audio_start_ticks: 3_984,
                audio_leads_video: false,
                cut_ticks: vec![94_416]
            },
        );
        let early_audio = TrackHeadPts {
            pts: -125,
            ..origin
        };
        assert_eq!(
            align_truehd_to_video(&index, &plan, origin, early_audio)
                .expect("audio-leading timestamp origin"),
            TrueHdVideoTiming {
                audio_start_ticks: -2_016,
                audio_leads_video: true,
                cut_ticks: vec![100_416]
            },
        );
        index.rows[1].first_cto = Some(-32_000);
        assert!(align_truehd_to_video(&index, &plan, origin, origin).is_err());
        index.rows[1].first_cto = None;
        assert!(align_truehd_to_video(&index, &plan, origin, origin).is_err());
    }
}
