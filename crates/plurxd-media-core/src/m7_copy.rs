//! Copy policy, muxer-head validation and source landing probes.

#[cfg(any(target_os = "linux", target_os = "macos"))]
use plurx_core::vod_generation::LandingClock;
use plurx_core::{
    domain::MediaFile,
    fmp4::{CutPolicy, FragmentReader, Init, Unit},
    segplan::SegmentPlan,
    transcode::{
        COPY_FIRST_SEGMENT_SECONDS, COPY_SEGMENT_MAX_BYTES, COPY_SEGMENT_MAX_SECS,
        COPY_SEGMENT_SECONDS,
    },
    vod_generation::{sanitize_stale_dolby_brand, LandingTime},
};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::PathBuf;
use std::{io, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt};

/// How long a media-origin probe may take before the session gives up on it.
///
/// This runs on the session-creation path, so it is in front of the viewer.
/// A seek plus four packets is milliseconds on any healthy source; a source
/// that cannot answer that quickly is a source whose session is about to have
/// much larger problems, and the fallback (the requested start) is exactly
/// what this code used unconditionally before.
pub(crate) const MEDIA_ORIGIN_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// The CutPolicy the plans were derived from and every generation cuts with.
pub(crate) fn shipped_policy(timescale: u32) -> CutPolicy {
    CutPolicy::new(
        COPY_SEGMENT_SECONDS,
        COPY_FIRST_SEGMENT_SECONDS,
        COPY_SEGMENT_MAX_BYTES,
        COPY_SEGMENT_MAX_SECS,
        timescale,
    )
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
pub(crate) async fn read_muxer_init_bounded<R: AsyncRead + Unpin>(
    src: &mut R,
    max_bytes: usize,
) -> io::Result<(Vec<u8>, Init)> {
    read_muxer_head_bounded(src, max_bytes, None).await
}

pub(crate) async fn read_muxer_head_bounded<R: AsyncRead + Unpin>(
    src: &mut R,
    max_bytes: usize,
    copied: Option<(plurx_core::transcode::VodSourceAudio, SegmentPlan)>,
) -> io::Result<(Vec<u8>, Init)> {
    let mut consumed = Vec::new();
    let mut reader = FragmentReader::new();
    if copied.is_some() {
        reader.reject_reinitialization();
    }
    let mut copied = copied;
    let mut copied_head = None;
    let mut buf = vec![0u8; (256 * 1024).min(max_bytes.max(1))];
    loop {
        let remaining = max_bytes.saturating_sub(consumed.len());
        if remaining == 0 {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "the pipe did not emit its init within the byte limit",
            ));
        }
        let take = buf.len().min(remaining);
        let n = src.read(&mut buf[..take]).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the pipe ended before its moov arrived",
            ));
        }
        let needed = consumed.len() + n;
        if needed > consumed.capacity() {
            let capacity = consumed
                .capacity()
                .saturating_mul(2)
                .max(needed)
                .min(max_bytes);
            consumed
                .try_reserve_exact(capacity - consumed.len())
                .map_err(io::Error::other)?;
        }
        consumed.extend_from_slice(&buf[..n]);
        reader.push(&buf[..n]);
        loop {
            match reader.next_unit() {
                Ok(Some(Unit::Init(mut init))) => {
                    sanitize_stale_dolby_brand(&mut init);
                    if let Some((source, plan)) = copied.take() {
                        let segmenter = plurx_core::fmp4::PlannedAudioSegmenter::with_source_copy(
                            init.clone(),
                            plan,
                            0,
                            Some(source),
                        )
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                        copied_head = Some((init, segmenter));
                    } else {
                        return Ok((consumed, init));
                    }
                }
                Ok(Some(Unit::Fragment(fragment))) => {
                    if let Some((init, mut segmenter)) = copied_head.take() {
                        segmenter
                            .push(fragment)
                            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                        return Ok((consumed, init));
                    }
                }
                Ok(Some(_)) => continue,
                Ok(None) => break,
                Err(error) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("parsing the generation's pipe: {error}"),
                    ));
                }
            }
        }
    }
}

/// How to ask where a repositioned copy generation's demuxer landed.
///
/// The producer's own output cannot say: `-avoid_negative_ts make_zero`
/// rebases every generation to zero (plan §12.3). So the question is put to a
/// tiny ffmpeg that opens the source with the producer's own global and
/// first-input options — the same `-noaccurate_seek -ss`, so the same keyframe
/// — and prints only that first video packet as `framecrc` text.
///
/// Both answers are taken with `-copyts`, as absolute source PTS, because the
/// index does not count from the container's start time: its pipe maps only
/// the video and drops the non-keyframes before the first keyframe, so its
/// zero is the film's first video keyframe. Without `-copyts` ffmpeg reports
/// a time relative to the container's start — the earliest packet of any
/// stream, which is audio leading the video, or a transport stream's partial
/// first GOP — and that offset named the neighbouring row. So the origin, the
/// first video keyframe's PTS, is measured once per rendition by the same
/// probe without the seek, and the landing is the difference.
pub(super) struct LandingProbe {
    /// The seeking probe.
    pub(super) args: Vec<String>,
    /// The same probe without the seek: the film's first video keyframe.
    pub(super) origin_args: Vec<String>,
    /// The producer reads the held descriptor, so the probe must too — through
    /// its own reopened description, since a second demuxer on the same one
    /// would share its offset ([`crate::fragment_index_cluster::SourceFence::reopen`]).
    pub(super) attested: bool,
}

/// The landing probe for one copy producer argv, or `None` for a generation
/// that does not seek (it starts at the film's first fragment).
pub(super) fn copy_landing_probe(production: &[String]) -> Option<LandingProbe> {
    let input = production.iter().position(|arg| arg == "-i")?;
    let source = production.get(input + 1)?;
    let seek = production[..input].iter().position(|arg| arg == "-ss")?;
    production.get(seek + 1)?.parse::<f64>().ok()?;
    let mut args = vec!["-copyts".to_owned()];
    args.extend_from_slice(&production[..=input + 1]);
    args.extend(FIRST_PICTURE_OUTPUT.map(str::to_owned));
    Some(LandingProbe {
        attested: source == "/dev/fd/3",
        args,
        origin_args: copy_origin_probe_args(production)?,
    })
}

const FIRST_PICTURE_OUTPUT: [&str; 9] = [
    "-map",
    "0:v:0",
    "-c:v",
    "copy",
    "-frames:v",
    "1",
    "-f",
    "framecrc",
    "pipe:1",
];

/// The probe for the film's first video keyframe from a copy producer's
/// argv, with or without its seek.
pub(super) fn copy_origin_probe_args(production: &[String]) -> Option<Vec<String>> {
    let input = production.iter().position(|arg| arg == "-i")?;
    production.get(input + 1)?;
    let mut origin_args = vec!["-copyts".to_owned()];
    let mut prefix = production[..=input + 1].iter().enumerate();
    while let Some((at, arg)) = prefix.next() {
        match arg.as_str() {
            "-noaccurate_seek" if at < input => {}
            "-ss" if at < input => {
                prefix.next();
            }
            _ => origin_args.push(arg.clone()),
        }
    }
    origin_args.extend(FIRST_PICTURE_OUTPUT.map(str::to_owned));
    Some(origin_args)
}

/// The film's first video keyframe, measured once and kept in `origin`.
pub(crate) async fn measure_film_origin(
    program: &std::path::Path,
    origin_args: &[String],
    source: Option<(&crate::fragment_index_cluster::SourceFence, &MediaFile)>,
    origin: &tokio::sync::OnceCell<LandingPacket>,
    runtime_cache: &std::path::Path,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Result<LandingPacket, String> {
    origin
        .get_or_try_init(|| run_landing_probe(program, origin_args, source, runtime_cache, cancel))
        .await
        .copied()
}

/// Exact landing clock over a job-owned SourceInput bridge. The caller
/// keeps the bridge and its source holder alive through publication.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn m7_copy_landing_clock(
    args: &[String],
    program: PathBuf,
    runtime_cache: PathBuf,
    timescale: u32,
    cancel: tokio_util::sync::CancellationToken,
) -> Option<LandingClock> {
    let probe = copy_landing_probe(args)?;
    Some(Box::new(move || {
        Box::pin(async move {
            measure_landing(
                &program,
                &probe,
                None,
                &tokio::sync::OnceCell::new(),
                timescale,
                &runtime_cache,
                Some(&cancel),
            )
            .await
        })
    }))
}

/// Run a landing probe: the landing keyframe's PTS less the film's first video
/// keyframe's (asked once and kept in `origin`), in index ticks, and the
/// landing packet's duration as the tolerance.
pub(crate) async fn measure_landing(
    program: &std::path::Path,
    probe: &LandingProbe,
    source: Option<(&crate::fragment_index_cluster::SourceFence, &MediaFile)>,
    origin: &tokio::sync::OnceCell<LandingPacket>,
    timescale: u32,
    runtime_cache: &std::path::Path,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Result<LandingTime, String> {
    let landed = run_landing_probe(program, &probe.args, source, runtime_cache, cancel).await?;
    let origin = measure_film_origin(
        program,
        &probe.origin_args,
        source,
        origin,
        runtime_cache,
        cancel,
    )
    .await?;
    if landed.time_base != origin.time_base {
        return Err("the seek changed the selected video packet time base".to_owned());
    }
    if landed.duration == 0 {
        return Err("the landing packet has no duration to bound the match".to_owned());
    }
    let delta = i128::from(landed.pts) - i128::from(origin.pts);
    if delta < -i128::from(landed.duration) {
        return Err("the probe landed before the film's first keyframe".to_owned());
    }
    LandingTime::from_source_pts(delta, landed.duration, landed.time_base, timescale).ok_or_else(
        || "the source landing time cannot be represented on the index clock".to_owned(),
    )
}

async fn run_landing_probe(
    program: &std::path::Path,
    args: &[String],
    source: Option<(&crate::fragment_index_cluster::SourceFence, &MediaFile)>,
    runtime_cache: &std::path::Path,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Result<LandingPacket, String> {
    let reopened = match source {
        Some((source, file)) => Some(source.reopen(file).await?),
        None => None,
    };
    let mut command = tokio::process::Command::new(program);
    command.args(args);
    crate::producer_spawn::configure_ffmpeg_runtime(&mut command, runtime_cache);
    if let Some(reopened) = &reopened {
        crate::ffmpeg::inherit_file_descriptors(&mut command, &[(reopened.handle.as_ref(), 3)]);
    }
    let output = crate::ffmpeg::bounded_command_output_cancellable(
        command,
        MEDIA_ORIGIN_PROBE_TIMEOUT,
        LANDING_PROBE_MAX_BYTES,
        "VOD landing probe",
        cancel,
        crate::process_control::ChildWork::realtime("VOD landing probe"),
    )
    .await?;
    first_packet_time(&String::from_utf8_lossy(&output.stdout))
}

/// A probe prints a handful of header lines and one packet line.
const LANDING_PROBE_MAX_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LandingPacket {
    pub(super) pts: i64,
    pub(super) duration: u64,
    pub(super) time_base: (u32, u32),
}

/// The first packet's PTS, duration and time base from the probe's
/// `framecrc` output. The packet line is stream, DTS, PTS, duration, size,
/// and checksum. A seek may synthesize DTS for reordered packets.
pub(super) fn first_packet_time(framecrc: &str) -> Result<LandingPacket, String> {
    let mut time_base = None;
    for line in framecrc.lines() {
        if let Some(rest) = line.strip_prefix("#tb 0:") {
            let (num, den) = rest
                .trim()
                .split_once('/')
                .ok_or_else(|| format!("unreadable time base {line:?}"))?;
            let num = num
                .trim()
                .parse::<u32>()
                .map_err(|error| error.to_string())?;
            let den = den
                .trim()
                .parse::<u32>()
                .map_err(|error| error.to_string())?;
            if num == 0 || den == 0 {
                return Err(format!("unreadable time base {line:?}"));
            }
            time_base = Some((num, den));
            continue;
        }
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let time_base = time_base.ok_or("the probe printed a packet before its time base")?;
        let field = |at: usize| {
            line.split(',')
                .nth(at)
                .and_then(|field| field.trim().parse::<i64>().ok())
                .ok_or_else(|| format!("unreadable packet line {line:?}"))
        };
        let duration =
            u64::try_from(field(3)?).map_err(|_| format!("unreadable packet duration {line:?}"))?;
        return Ok(LandingPacket {
            pts: field(2)?,
            duration,
            time_base,
        });
    }
    Err("the probe printed no video packet".to_owned())
}
