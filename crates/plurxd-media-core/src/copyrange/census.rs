//! One-packet head census from the same copy recipe and triple-output engine.
//! Its artificial fragment supplies promotion/clocks, never coverage rows.
use super::pipes::{spawn_source_generation, CopyGenerationOwner, CopyPipeEvent, CopyPipeKind};
use crate::{
    prodrun::ProducerSlot,
    source_input::{SealedReadCeiling, SourceInput},
};
use plurx_core::{
    domain::MediaFile,
    fmp4::{Fragment, FragmentReader, Init, Unit},
    segplan::{
        packet_clock::{packet_size_frames_sample, PacketClockParser, SourcePacketObservation},
        ranges::SourceTimestamp,
    },
    transcode::CopyVideoOptions,
};
use std::{path::Path, sync::Arc, time::Instant};
use tokio_util::sync::CancellationToken;
pub(super) const MAX_CENSUS_SOURCE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_HEAD_MP4: usize = 4 * 1024 * 1024;
const MAX_HEAD_CLOCK: usize = 64 * 1024;

pub(crate) struct CopyClockCensus {
    pub(crate) source_object_version: String,
    pub(crate) first_dts: SourceTimestamp,
    pub(crate) first_pts: i64,
    pub(crate) format_start: Option<SourceTimestamp>,
    pub(crate) raw_canonical_init: Init,
    pub(crate) raw_canonical_fragment: Fragment,
    pub(crate) raw_av_init: Init,
}
impl CopyClockCensus {
    pub(crate) fn verify_seek_landing(
        &self,
        packet: SourcePacketObservation,
        wanted_ms: i64,
    ) -> Result<(), String> {
        verify_seek_landing(
            self.first_dts,
            self.first_pts,
            self.format_start,
            packet,
            wanted_ms,
        )
    }
    /// The film time, from the container's format start, of decode time zero
    /// on an output whose sample at `av_dts` is the canonical row at
    /// `canonical_dts`; with `av_dts` 0, that row's own film time. The
    /// canonical row is clock-associated, not a timestamp read from a
    /// rebased output. Keep exact rational arithmetic until the wire's final
    /// millisecond representation. A B-frame head can produce origin -83ms.
    pub(crate) fn media_origin_ms(
        &self,
        canonical_dts: u64,
        canonical_title_start: u64,
        av_dts: u64,
        timescale: u32,
    ) -> Result<i64, String> {
        project_media_origin_ms(
            self.first_dts,
            self.format_start,
            canonical_dts,
            canonical_title_start,
            av_dts,
            timescale,
            (0, 1),
        )
    }
    /// A range's media origin: the film time hls.js puts at its own time
    /// zero. It places the first fragment's earliest decode time, over
    /// all of its tracks, at the playlist's start (hls.js 1.6 sets `initPTS`
    /// from it); a native player puts the first picture there instead,
    /// [`picture_lead_ms`] later, and the playback output keeps the source's clock, so a
    /// seeked range's first fragment begins at its landing, not at zero. The
    /// origin is therefore the film time of that earliest decode time,
    /// `av_start` (ticks, in that track's timescale), not of decode time
    /// zero.
    pub(crate) fn range_origin_ms(
        &self,
        canonical_dts: u64,
        canonical_title_start: u64,
        av_dts: u64,
        timescale: u32,
        av_start: (u64, u32),
    ) -> Result<i64, String> {
        project_media_origin_ms(
            self.first_dts,
            self.format_start,
            canonical_dts,
            canonical_title_start,
            av_dts,
            timescale,
            av_start,
        )
    }
}
/// In milliseconds, exact until the final truncation:
///
/// ```text
/// first_dts + (canonical_dts - canonical_title_start - av_dts) / timescale
///           + av_start - format_start
/// ```
pub(crate) fn project_media_origin_ms(
    first_dts: SourceTimestamp,
    format_start: Option<SourceTimestamp>,
    canonical_dts: u64,
    canonical_title_start: u64,
    av_dts: u64,
    timescale: u32,
    av_start: (u64, u32),
) -> Result<i64, String> {
    let (start_ticks, start_timescale) = av_start;
    if timescale == 0 || start_timescale == 0 {
        return Err("copy_clock_invalid".into());
    }
    let format = format_start.ok_or("copy_format_start_unknown")?;
    // Every term over first.den * timescale * format.den * start_timescale.
    let scale = i128::from(start_timescale);
    let source = i128::from(first_dts.dts)
        .checked_mul(i128::from(first_dts.time_base_num))
        .and_then(|value| value.checked_mul(i128::from(timescale)))
        .and_then(|value| value.checked_mul(i128::from(format.time_base_den)))
        .and_then(|value| value.checked_mul(scale))
        .ok_or("copy_clock_overflow")?;
    let delta = i128::from(canonical_dts)
        .checked_sub(i128::from(canonical_title_start))
        .and_then(|value| value.checked_sub(i128::from(av_dts)))
        .and_then(|value| value.checked_mul(i128::from(first_dts.time_base_den)))
        .and_then(|value| value.checked_mul(i128::from(format.time_base_den)))
        .and_then(|value| value.checked_mul(scale))
        .ok_or("copy_clock_overflow")?;
    let start = i128::from(start_ticks)
        .checked_mul(i128::from(first_dts.time_base_den))
        .and_then(|value| value.checked_mul(i128::from(timescale)))
        .and_then(|value| value.checked_mul(i128::from(format.time_base_den)))
        .ok_or("copy_clock_overflow")?;
    let zero = i128::from(format.dts)
        .checked_mul(i128::from(format.time_base_num))
        .and_then(|value| value.checked_mul(i128::from(first_dts.time_base_den)))
        .and_then(|value| value.checked_mul(i128::from(timescale)))
        .and_then(|value| value.checked_mul(scale))
        .ok_or("copy_clock_overflow")?;
    let numerator = source
        .checked_add(delta)
        .and_then(|value| value.checked_add(start))
        .and_then(|value| value.checked_sub(zero))
        .and_then(|value| value.checked_mul(1000))
        .ok_or("copy_clock_overflow")?;
    let denominator = i128::from(first_dts.time_base_den)
        .checked_mul(i128::from(timescale))
        .and_then(|value| value.checked_mul(i128::from(format.time_base_den)))
        .and_then(|value| value.checked_mul(scale))
        .ok_or("copy_clock_overflow")?;
    let millis = numerator
        .checked_div(denominator)
        .ok_or("copy_clock_overflow")?;
    if !(-9_007_199_254_740_991..=9_007_199_254_740_991).contains(&millis) {
        return Err("copy_clock_overflow".into());
    }
    i64::try_from(millis).map_err(|_| "copy_clock_overflow".into())
}

/// How long after a playback output's start its first picture is shown, in
/// milliseconds: the first video sample's presentation time (`av_dts` plus its
/// composition offset, in `timescale` ticks) past `av_start`, the earliest
/// decode time over the first fragment's tracks. A native HLS player calls
/// that picture zero and hls.js that decode time.
pub(crate) fn picture_lead_ms(
    av_dts: u64,
    composition_offset: i64,
    timescale: u32,
    av_start: (u64, u32),
) -> Result<i64, String> {
    let (start_ticks, start_timescale) = av_start;
    if timescale == 0 || start_timescale == 0 {
        return Err("copy_clock_invalid".into());
    }
    let (scale, start_scale) = (i128::from(timescale), i128::from(start_timescale));
    let shown = i128::from(av_dts) + i128::from(composition_offset);
    let lead = shown * start_scale - i128::from(start_ticks) * scale;
    let whole = scale * start_scale;
    // Nearest millisecond; a picture never precedes the output's start.
    let millis = (lead.max(0) * 1000 + whole / 2) / whole;
    i64::try_from(millis).map_err(|_| "copy_clock_overflow".into())
}

fn verify_seek_landing(
    first_dts: SourceTimestamp,
    first_pts: i64,
    format: Option<SourceTimestamp>,
    packet: SourcePacketObservation,
    wanted_ms: i64,
) -> Result<(), String> {
    let failed = || "copy_sync_unverified".to_owned();
    let format = format.ok_or_else(failed)?;
    if wanted_ms < 0
        || packet.flags & 1 == 0
        || packet.time_base_num != first_dts.time_base_num
        || packet.time_base_den != first_dts.time_base_den
        || packet.time_base_num == 0
        || packet.time_base_den == 0
        || format.time_base_num == 0
        || format.time_base_den == 0
    {
        return Err(failed());
    }
    let denominator = i128::from(packet.time_base_den)
        .checked_mul(i128::from(format.time_base_den))
        .ok_or_else(failed)?;
    let film_pts = |pts: i64| -> Result<i128, String> {
        i128::from(pts)
            .checked_mul(i128::from(packet.time_base_num))
            .and_then(|value| value.checked_mul(i128::from(format.time_base_den)))
            .and_then(|value| {
                i128::from(format.dts)
                    .checked_mul(i128::from(format.time_base_num))
                    .and_then(|zero| zero.checked_mul(i128::from(packet.time_base_den)))
                    .and_then(|zero| value.checked_sub(zero))
            })
            .and_then(|value| value.checked_mul(1000))
            .ok_or_else(failed)
    };
    let wanted = i128::from(wanted_ms)
        .checked_mul(denominator)
        .ok_or_else(failed)?;
    if wanted < film_pts(first_pts)? {
        if packet.dts == first_dts.dts && packet.pts == first_pts {
            return Ok(());
        }
        return Err(failed());
    }
    let difference = wanted
        .checked_sub(film_pts(packet.pts)?)
        .ok_or_else(failed)?;
    let maximum = denominator
        .checked_mul(i128::from(plurx_core::transcode::ROLLING_PRESENTATION_TARGET_SECS) * 1000)
        .ok_or_else(failed)?;
    if difference < 0 || difference > maximum {
        return Err(failed());
    }
    Ok(())
}

fn one_fragment(bytes: &[u8]) -> Result<(Init, Fragment), String> {
    let mut reader = FragmentReader::new();
    reader.reject_reinitialization();
    reader.push(bytes);
    let mut init = None;
    let mut fragment = None;
    while let Some(unit) = reader
        .next_unit()
        .map_err(|error| format!("copy_head_mp4_invalid: {error}"))?
    {
        match unit {
            Unit::Init(value) => {
                if init.replace(value).is_some() {
                    return Err("copy_head_init_changed".into());
                }
            }
            Unit::Fragment(value) => {
                if fragment.replace(value).is_some() {
                    return Err("copy_head_packet_limit".into());
                }
            }
            Unit::Trailer => {}
        }
    }
    if reader.buffered() != 0 || !reader.saw_trailer() {
        return Err("copy_head_truncated".into());
    }
    let init = init.ok_or("copy_head_missing_init")?;
    let fragment = fragment.ok_or("copy_head_missing_fragment")?;
    let video = init.video().ok_or("copy_head_missing_video")?;
    if init.tracks.len() != 1
        || fragment.tracks.len() != 1
        || fragment
            .track(video.id)
            .is_none_or(|track| track.sample_count() != 1)
    {
        return Err("copy_head_packet_limit".into());
    }
    Ok((init, fragment))
}
fn one_clock(bytes: &[u8]) -> Result<(SourcePacketObservation, SourceTimestamp), String> {
    if !bytes.ends_with(b"\n") {
        return Err("copy_head_clock_truncated".into());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "copy_head_clock_encoding".to_owned())?;
    let mut parser = PacketClockParser::new();
    let mut packet = None;
    for line in text.lines() {
        if let Some(value) = parser
            .push_line(line)
            .map_err(|_| "copy_head_clock_invalid".to_owned())?
        {
            if packet.replace(value).is_some() {
                return Err("copy_head_packet_limit".into());
            }
        }
    }
    parser
        .finish()
        .map_err(|_| "copy_head_clock_truncated".to_owned())?;
    let packet = packet.ok_or("copy_head_clock_missing")?;
    let origin = head_origin(&packet)?;
    Ok((packet, origin))
}

/// The whole-title clock origin the first selected video packet establishes:
/// packet zero, a sync sample with a duration, at its own decode time. The
/// head census and the content-analysis pass's copy ride-along both take the
/// origin of a title from here.
pub fn head_origin(packet: &SourcePacketObservation) -> Result<SourceTimestamp, String> {
    if packet.sequence != 0 || packet.flags & 1 == 0 || packet.duration == 0 {
        return Err("copy_head_not_sync".into());
    }
    Ok(SourceTimestamp {
        dts: packet.dts,
        time_base_num: packet.time_base_num,
        time_base_den: packet.time_base_den,
    })
}

/// A Source start is bounded by its viewer's startup deadline. An Analysis
/// phase has none: its budget may be paused by foreground pressure for any
/// length of time, and only its lease-loss token ends it.
async fn expired(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await,
        None => std::future::pending().await,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_source_census(
    input: SourceInput,
    object: String,
    file: &MediaFile,
    video: CopyVideoOptions,
    owner: CopyGenerationOwner<'_>,
    slot: Arc<ProducerSlot>,
    runtime_cache: &Path,
    deadline: Option<Instant>,
    stop: &CancellationToken,
) -> Result<CopyClockCensus, String> {
    let ceiling = match input.seal_read_ceiling(MAX_CENSUS_SOURCE_BYTES) {
        Ok(ceiling) => ceiling,
        Err(error) => {
            let _ = input.close_and_wait().await;
            return Err(error);
        }
    };
    input.bound_read_ahead();
    let mut args =
        match plurx_core::transcode::copy_head_census_args(file, video, "pipe:6", "pipe:7") {
            Ok(args) => args,
            Err(error) => {
                let _ = input.close_and_wait().await;
                return Err(error.into());
            }
        };
    // This head-only observation does not change a canonical row recipe.
    // AVFormatContext.start_time is physically printed only at info level.
    if let Some(level) = args.iter().position(|arg| arg == "-loglevel") {
        if let Some(value) = args.get_mut(level + 1) {
            *value = "info".into();
        }
    }
    let mut format = super::census_format::InputFormatStart::new(input.url());
    let mut running =
        spawn_source_generation(input, &file.path, &args, runtime_cache, owner, slot).await?;
    let mut av = Vec::new();
    let mut canonical = Vec::new();
    let mut clock = Vec::new();
    let mut result = {
        let observed = async {
            loop {
                let pipes = running.pipes.as_mut().ok_or("copy_head_missing_readers")?;
                let event = pipes.next().await.ok_or("copy_head_readers_lost")?;
                match event {
                    CopyPipeEvent::Data(kind, bytes) => {
                        let target = match kind {
                            CopyPipeKind::Av => Some((&mut av, MAX_HEAD_MP4)),
                            CopyPipeKind::Canonical => Some((&mut canonical, MAX_HEAD_MP4)),
                            CopyPipeKind::Clock => Some((&mut clock, MAX_HEAD_CLOCK)),
                            CopyPipeKind::Diagnostic => {
                                format.feed(&bytes);
                                None
                            }
                            // The head census writes no source tap: its one
                            // packet is inspected by the range that follows.
                            CopyPipeKind::Tap => return Err("copy_head_unexpected_tap".to_owned()),
                        };
                        if let Some((target, max)) = target {
                            if target.len().saturating_add(bytes.len()) > max {
                                return Err("copy_head_output_limit".to_owned());
                            }
                            target.extend_from_slice(&bytes);
                        }
                    }
                    CopyPipeEvent::Failed(_, error) => return Err(error),
                    CopyPipeEvent::Eof(_) => {
                        if pipes.all_eof() {
                            return Ok::<_, String>(());
                        }
                    }
                }
            }
        };
        tokio::pin!(observed);
        tokio::select! {biased;()=stop.cancelled()=>Err("copy_range_cancelled".to_owned()),()=expired(deadline)=>Err("copy_head_deadline".to_owned()),result=&mut observed=>result}
    };
    if result.is_ok() {
        let _ = running
            .slot
            .request_registered_completion(&running.registration)
            .await;
        let status = tokio::select! {biased;()=stop.cancelled()=>{result=Err("copy_range_cancelled".into());None},()=expired(deadline)=>{result=Err("copy_head_deadline".into());None},status=running.registration.wait_child_exit()=>Some(status)};
        if status.is_some_and(|status| !status.success()) {
            result = Err("copy_head_child_failed".into());
        }
    }
    let receipt = running.settle(result.is_ok()).await?;
    result.map_err(|error| head_failure(&ceiling, error))?;
    if !receipt.exit_success() {
        return Err(head_failure(&ceiling, "copy_head_child_failed".into()));
    }
    read_head(object, &av, &canonical, &clock, format.finish())
        .map_err(|error| head_failure(&ceiling, error))
}

/// FFmpeg whose input was refused at the ceiling can still exit 0, having
/// written an MP4 with no packet and an empty configuration record. What that
/// output fails to be is not the cause; a stop or a deadline still is.
fn head_failure(ceiling: &SealedReadCeiling, error: String) -> String {
    if ceiling.refused_read()
        && !matches!(
            error.as_str(),
            "copy_range_cancelled" | "copy_head_deadline"
        )
    {
        tracing::warn!(target: "plurxd::transcode", %error, "copy head read spent its source ceiling");
        "copy_head_source_ceiling".to_owned()
    } else {
        error
    }
}

fn read_head(
    object: String,
    av: &[u8],
    canonical: &[u8],
    clock: &[u8],
    format_start: Option<SourceTimestamp>,
) -> Result<CopyClockCensus, String> {
    let (raw_canonical_init, raw_canonical_fragment) = one_fragment(canonical)?;
    let (raw_av_init, _) = one_fragment(av)?;
    let (packet, first_dts) = one_clock(clock)?;
    let video_track = raw_canonical_init
        .video()
        .ok_or("copy_head_missing_video")?;
    raw_canonical_fragment
        .track(video_track.id)
        .ok_or("copy_head_missing_video")?;
    if raw_canonical_fragment
        .samples_with_bytes(video_track.id)
        .first()
        .is_none_or(|&(sample, bytes)| {
            !packet_size_frames_sample(packet.size, sample, bytes, video_track)
        })
    {
        return Err("copy_head_clock_sample_mismatch".into());
    }
    Ok(CopyClockCensus {
        source_object_version: object,
        first_dts,
        first_pts: packet.pts,
        format_start,
        raw_canonical_init,
        raw_canonical_fragment,
        raw_av_init,
    })
}

#[cfg(test)]
mod head_failure_tests {
    use super::*;

    #[test]
    fn a_spent_ceiling_is_the_cause_of_whatever_the_output_failed_to_be() {
        let spent = SealedReadCeiling::fixture(true);
        for error in ["copy_head_mp4_invalid: x", "copy_head_missing_fragment"] {
            assert_eq!(
                head_failure(&spent, error.into()),
                "copy_head_source_ceiling"
            );
        }
        for error in ["copy_range_cancelled", "copy_head_deadline"] {
            assert_eq!(head_failure(&spent, error.into()), error);
        }
        let unspent = SealedReadCeiling::fixture(false);
        assert_eq!(
            head_failure(&unspent, "copy_head_missing_fragment".into()),
            "copy_head_missing_fragment"
        );
    }

    #[test]
    fn an_unreadable_head_says_what_is_wrong_with_it() {
        let error = one_fragment(b"\0\0\0\x04ftyp").expect_err("malformed");
        assert!(
            error.starts_with("copy_head_mp4_invalid: malformed fMP4: "),
            "{error}"
        );
    }
}

#[cfg(test)]
mod clock_projection_tests {
    use super::*;
    fn stamp(dts: i64, num: u32, den: u32) -> SourceTimestamp {
        SourceTimestamp {
            dts,
            time_base_num: num,
            time_base_den: den,
        }
    }
    /// Decode time zero of the output, as every caller but a range's origin
    /// asks it.
    const ZERO: (u64, u32) = (0, 1);
    #[test]
    fn signed_origin_uses_container_zero_and_canonical_dts_not_video_pts() {
        assert_eq!(
            project_media_origin_ms(
                stamp(-7500, 1, 90000),
                Some(stamp(0, 1, 1000000)),
                0,
                0,
                0,
                90000,
                ZERO
            )
            .expect("projected media origin"),
            -83
        );
        assert_eq!(
            project_media_origin_ms(
                stamp(-7500, 1, 90000),
                Some(stamp(-21333, 1, 1000000)),
                0,
                0,
                0,
                90000,
                ZERO
            )
            .expect("projected media origin"),
            -62
        );
        assert_eq!(
            project_media_origin_ms(stamp(-7500, 1, 90000), None, 0, 0, 0, 90000, ZERO)
                .expect_err("negative origin without a format start refuses"),
            "copy_format_start_unknown"
        );
    }
    #[test]
    fn nonzero_seek_and_av_tfdt_are_independent_rational_coordinates() {
        let source = stamp(-7500, 1, 90000);
        let format = Some(stamp(0, 1, 1000000));
        assert_eq!(
            project_media_origin_ms(source, format, 486000000, 0, 0, 90000, ZERO)
                .expect("projected media origin"),
            5399916
        );
        assert_eq!(
            project_media_origin_ms(source, format, 486000000, 0, 486000000, 90000, ZERO)
                .expect("projected media origin"),
            -83
        );
        assert!(project_media_origin_ms(source, format, 0, 0, 0, 0, ZERO).is_err());
        assert!(project_media_origin_ms(source, format, 0, 0, 0, 90000, (0, 0)).is_err());
        assert!(project_media_origin_ms(
            stamp(i64::MAX, u32::MAX, u32::MAX),
            Some(stamp(0, 1, u32::MAX)),
            u64::MAX,
            0,
            0,
            u32::MAX,
            ZERO
        )
        .is_err());
    }
    /// Avatar's resume (2026-11-28): the playback output keeps the source's
    /// clock, so a range seeked to 90 minutes begins its first fragment at its
    /// landing. Its origin is that landing, where a player puts time zero,
    /// not the film time of decode time zero (the title's head).
    #[test]
    fn a_seeked_range_origin_is_its_first_fragments_earliest_decode_time() {
        let source = stamp(-7500, 1, 90000);
        let format = Some(stamp(0, 1, 1000000));
        // The landing row and its playback sample: the source's own decode
        // time, 5399.917 s.
        let (canonical, av_video) = (486_000_000, 485_992_500);
        assert_eq!(
            project_media_origin_ms(source, format, canonical, 0, av_video, 90000, ZERO)
                .expect("decode time zero"),
            0,
            "decode time zero of a source-clock output is the head"
        );
        assert_eq!(
            project_media_origin_ms(
                source,
                format,
                canonical,
                0,
                av_video,
                90000,
                (av_video, 90000)
            )
            .expect("range origin"),
            5399916
        );
        // AAC that begins one 1024-sample frame before the video at 48 kHz:
        // a player starts at the audio, so the origin does too.
        assert_eq!(
            project_media_origin_ms(
                source,
                format,
                canonical,
                0,
                av_video,
                90000,
                (259_194_976, 48000)
            )
            .expect("range origin with an audio lead"),
            5399895
        );
        // A head start whose output was shifted to begin at zero keeps the
        // origin it always had.
        assert_eq!(
            project_media_origin_ms(source, format, 0, 0, 0, 90000, (0, 48000))
                .expect("head origin"),
            -83
        );
    }
    /// Sound from before the picture and the picture's own B-frame delay both
    /// put the first picture after the output's start.
    #[test]
    fn a_ranges_first_picture_is_measured_from_its_earliest_decode_time() {
        let video = 485_992_500_u64;
        // Picture alone, shown as it is decoded, then two frames later.
        assert_eq!(picture_lead_ms(video, 0, 90000, (video, 90000)), Ok(0));
        assert_eq!(picture_lead_ms(video, 7500, 90000, (video, 90000)), Ok(83));
        // The audio of the range above, 21 ms before the picture's decode.
        let audio = (259_194_976, 48000);
        assert_eq!(picture_lead_ms(video, 0, 90000, audio), Ok(21));
        assert_eq!(picture_lead_ms(video, 7500, 90000, audio), Ok(105));
        // A negative offset cannot show the picture before the output.
        assert_eq!(picture_lead_ms(video, -90, 90000, (video, 90000)), Ok(0));
        assert!(picture_lead_ms(video, 0, 0, audio).is_err());
        assert!(picture_lead_ms(video, 0, 90000, (0, 0)).is_err());
    }
    /// A container that starts above zero (an MPEG-TS remux whose first
    /// packet is at 1.4 s, its format start 1.4 s): its head start's output
    /// keeps that 1.4 s clock, nothing shifts it, and its first sample is the
    /// film's zero. Decode time zero is 1.4 s before the film begins, so it
    /// was never that head start's origin either.
    #[test]
    fn a_head_start_of_a_container_starting_above_zero_has_origin_zero() {
        let source = stamp(126_000, 1, 90000);
        let format = Some(stamp(1_400_000, 1, 1000000));
        assert_eq!(
            project_media_origin_ms(source, format, 0, 0, 126_000, 90000, ZERO)
                .expect("decode time zero"),
            -1400
        );
        assert_eq!(
            project_media_origin_ms(source, format, 0, 0, 126_000, 90000, (126_000, 90000))
                .expect("range origin"),
            0
        );
    }
    #[test]
    fn seek_landing_is_bounded_in_format_film_pts_and_delayed_video_needs_exact_head() {
        let first = stamp(-80, 1, 1000);
        let format = Some(stamp(0, 1, 1000000));
        let mut packet = SourcePacketObservation {
            sequence: 0,
            dts: 5399920,
            pts: 5400000,
            duration: 40,
            size: 100,
            checksum: 0,
            side_data_count: 0,
            time_base_num: 1,
            time_base_den: 1000,
            flags: 1,
        };
        assert!(verify_seek_landing(first, 0, format, packet, 5400000).is_ok());
        packet.pts = 5384000;
        assert!(verify_seek_landing(first, 0, format, packet, 5400000).is_ok());
        packet.pts = 5383999;
        assert!(verify_seek_landing(first, 0, format, packet, 5400000).is_err());
        packet.pts = 5400001;
        assert!(verify_seek_landing(first, 0, format, packet, 5400000).is_err());
        packet.dts = 9920;
        packet.pts = 10000;
        let delayed = stamp(9920, 1, 1000);
        assert!(verify_seek_landing(delayed, 10000, format, packet, 0).is_ok());
        packet.dts += 1;
        assert!(verify_seek_landing(delayed, 10000, format, packet, 0).is_err());
        packet.dts = 9920;
        packet.flags = 0;
        assert!(verify_seek_landing(delayed, 10000, format, packet, 0).is_err());
    }
}
