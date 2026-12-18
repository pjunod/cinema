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
    /// A published segment carries it, and every fragment written since;
    /// a later stop moves it to `NotCarried`.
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

/// What each live rolling session's writer reports, for an idempotent
/// re-create to repeat its current state, not the start's. An entry goes
/// once its writer is gone.
/// Each live rolling session's writer report, and whether it generates.
type Registry = std::sync::Mutex<
    std::collections::HashMap<String, (tokio::sync::watch::Receiver<RollingHdr10PlusState>, bool)>,
>;

fn registry() -> &'static Registry {
    static REGISTRY: std::sync::OnceLock<Registry> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

/// Record a session's writer report; `generated` says the writer carries
/// generated (rather than the title's own) HDR10+.
pub(crate) fn register(
    session_id: &str,
    report: &tokio::sync::watch::Receiver<RollingHdr10PlusState>,
    generated: bool,
) {
    let mut sessions = registry().lock().expect("rolling HDR10+ registry");
    // A writer that has ended drops its sender: forget its session.
    sessions.retain(|_, (report, _)| report.has_changed().is_ok());
    sessions.insert(session_id.to_owned(), (report.clone(), generated));
}

/// Whether a live rolling session's stream carries HDR10+ now, and whether
/// it is generated: `(carried, generated)`.
pub(crate) fn current(session_id: &str) -> (bool, bool) {
    let sessions = registry().lock().expect("rolling HDR10+ registry");
    match sessions.get(session_id) {
        Some((report, generated))
            if report.has_changed().is_ok()
                && *report.borrow() == RollingHdr10PlusState::Carrying =>
        {
            (true, *generated)
        }
        _ => (false, false),
    }
}

/// What a live rolling session's writer reports about HDR10+, for its
/// sent-stream description: `Some((carrying, generated))` once the writer has
/// an outcome. `None` while the first fragment is pending, and once no writer
/// is registered — one that never carried it and one that has finished look
/// the same here, so the description says nothing and the start response's
/// answer stands.
pub(crate) fn outcome(session_id: &str) -> Option<(bool, bool)> {
    let sessions = registry().lock().expect("rolling HDR10+ registry");
    let (report, generated) = sessions.get(session_id)?;
    if report.has_changed().is_err() {
        return None;
    }
    let carrying = match *report.borrow() {
        RollingHdr10PlusState::Pending => return None,
        RollingHdr10PlusState::Carrying => true,
        RollingHdr10PlusState::NotCarried(_) => false,
    };
    Some((carrying, *generated))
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

/// What a rolling re-encode's carried HDR10+ writer reads its source with,
/// fixed at the session's start.
pub(crate) struct RollingCarriage {
    pub(crate) program: std::path::PathBuf,
    pub(crate) input: String,
    pub(crate) runtime_cache: std::path::PathBuf,
    pub(crate) codec: plurx_core::transcode::vod_hdr10plus::Hdr10PlusCodec,
    /// The absolute index of the source video stream.
    pub(crate) stream: usize,
    /// The re-encode's `-ss`, to the millisecond it prints.
    pub(crate) seek_ms: i64,
    pub(crate) format_start_seconds: f64,
    /// The output's frame rate: the `fps` filter's, or the stream's own.
    pub(crate) rate: (u32, u32),
    pub(crate) cancel: tokio_util::sync::CancellationToken,
}

impl RollingCarriage {
    /// The source seconds (from the file's start) a re-encode's picture at
    /// output second `output` shows, before the muxer's offset is known.
    fn source_seconds(&self, output: f64) -> f64 {
        self.seek_ms as f64 / 1000.0 + output
    }
}

/// The carriage of a rolling re-encode, when it must carry its HDR10+
/// source's own messages: the HDR10 passthrough grade, encoded to HEVC, of a
/// title the scan found HDR10+, read from its probe.
pub(crate) fn rolling_carriage(
    file: &plurx_core::domain::MediaFile,
    plan: &plurx_core::transcode::ResolvedTranscode,
    probe_json: Option<&str>,
    start_seconds: f64,
    program: &std::path::Path,
    runtime_cache: &std::path::Path,
) -> Option<RollingCarriage> {
    use plurx_core::transcode::{Pipeline, VideoCodec};
    if plan.options().pipeline != Pipeline::Hdr10Passthrough
        || plan.codec_contract().codec != VideoCodec::Hevc
        || file.hdr_format.as_deref() != Some("HDR10+")
    {
        return None;
    }
    let codec = plurx_core::transcode::vod_hdr10plus::Hdr10PlusCodec::from_scan(
        file.video_codec.as_deref(),
    )?;
    let probe_json = probe_json?;
    let document: serde_json::Value = serde_json::from_str(probe_json).ok()?;
    let stream = crate::hdr10plus_generation::video_stream_index(probe_json)?;
    let format_start_seconds = document["format"]["start_time"]
        .as_str()
        .and_then(|start| start.parse::<f64>().ok())
        .filter(|start| start.is_finite())
        .unwrap_or(0.0);
    let stream_rate = document["streams"]
        .as_array()?
        .iter()
        .find(|entry| entry["index"].as_u64() == Some(stream as u64))?["r_frame_rate"]
        .as_str()
        .and_then(|rate| {
            let (num, den) = rate.split_once('/')?;
            Some((num.parse::<u32>().ok()?, den.parse::<u32>().ok()?))
        })
        .filter(|(num, den)| *num != 0 && *den != 0);
    let rate = plan
        .output_contract()
        .normalized_geometry()
        .and_then(|geometry| geometry.frame_rate)
        .map(|rate| (rate.numerator(), rate.denominator()))
        .or(stream_rate)?;
    Some(RollingCarriage {
        program: program.to_path_buf(),
        input: file.path.to_string_lossy().into_owned(),
        runtime_cache: runtime_cache.to_path_buf(),
        codec,
        stream,
        seek_ms: if start_seconds > 0.0 {
            (start_seconds * 1000.0).round() as i64
        } else {
            0
        },
        format_start_seconds,
        rate,
        cancel: tokio_util::sync::CancellationToken::new(),
    })
}

/// The longest the first fragment waits for its source read: well inside
/// the start's publication deadline.
const FIRST_COVER_DEADLINE: std::time::Duration = std::time::Duration::from_secs(8);
/// The longest a later fragment waits: inside the encode's stall window.
const LATER_COVER_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

/// Source seconds a carried writer reads at once.
const CARRIED_SPAN_SECONDS: f64 = plurx_core::transcode::vod_hdr10plus::HDR10PLUS_SPAN_SECONDS;
const CARRIED_LISTING_MAX_BYTES: u64 = 8 * 1024 * 1024;
const CARRIED_PAYLOAD_MAX_BYTES: u64 = 128 * 1024 * 1024;
const CARRIED_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// One rolling re-encode process's writer of its HDR10+ source's own
/// messages: each output picture takes the message of the source picture the
/// output's rate grid shows there
/// ([`plurx_core::transcode::rolling_hdr10plus::RollingReencodeClock`]).
pub(crate) struct RollingCarriedHdr10Plus {
    carriage: Arc<RollingCarriage>,
    timeline: plurx_core::fmp4::Hdr10PlusTimeline,
    /// Source seconds read so far.
    covered: f64,
    next: Option<tokio::task::JoinHandle<Result<plurx_core::fmp4::Hdr10PlusTimeline, String>>>,
    clock: Option<plurx_core::transcode::rolling_hdr10plus::RollingReencodeClock>,
    written: bool,
    stopped: bool,
    report: tokio::sync::watch::Sender<RollingHdr10PlusState>,
}

impl RollingCarriedHdr10Plus {
    pub(crate) fn new(
        carriage: RollingCarriage,
        report: tokio::sync::watch::Sender<RollingHdr10PlusState>,
    ) -> Self {
        let covered = carriage.source_seconds(0.0);
        let mut writer = Self {
            carriage: Arc::new(carriage),
            timeline: plurx_core::fmp4::Hdr10PlusTimeline::default(),
            covered,
            next: None,
            clock: None,
            written: false,
            stopped: false,
            report,
        };
        // Overlap the first read with the encoder's start-up.
        writer.prefetch();
        writer
    }

    fn prefetch(&mut self) {
        if self.next.is_none() && !self.stopped {
            let carriage = Arc::clone(&self.carriage);
            let start = self.covered;
            self.next = Some(tokio::spawn(read_span(carriage, start)));
        }
    }

    async fn cover(&mut self, until: f64) -> Result<(), &'static str> {
        while self.covered < until {
            self.prefetch();
            let span = self
                .next
                .take()
                .expect("a span is in flight while coverage is short")
                .await
                .map_err(|_| "hdr10plus_rolling_read_stopped")?
                .map_err(|error| {
                    tracing::info!(target: "plurxd::hdr10plus", %error,
                        "a rolling re-encode's HDR10+ source read failed");
                    "hdr10plus_rolling_read_failed"
                })?;
            self.timeline
                .extend(span)
                .map_err(|_| "hdr10plus_rolling_time_base")?;
            self.covered += CARRIED_SPAN_SECONDS;
        }
        self.prefetch();
        Ok(())
    }

    fn stop(&mut self, reason: &'static str) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        if let Some(next) = self.next.take() {
            next.abort();
        }
        tracing::info!(target: "plurxd::hdr10plus", reason, first_fragment = !self.written,
            "rolling re-encode stopped carrying its source's HDR10+");
        self.report.send_if_modified(|state| {
            if *state == RollingHdr10PlusState::NotCarried(reason) {
                return false;
            }
            *state = RollingHdr10PlusState::NotCarried(reason);
            true
        });
    }

    async fn write(&mut self, fragment: &mut Fragment, init: &Init) {
        if self.stopped {
            return;
        }
        if let Err(reason) = self.try_write(fragment, init).await {
            self.stop(reason);
        }
    }

    async fn try_write(
        &mut self,
        fragment: &mut Fragment,
        init: &Init,
    ) -> Result<(), &'static str> {
        let video = init.video().ok_or("hdr10plus_no_video_track")?;
        let track = fragment
            .track(video.id)
            .ok_or("hdr10plus_no_video_fragment")?;
        let timescale = f64::from(video.timescale.max(1));
        let mut dts = i128::from(track.base_decode_time);
        let (mut earliest, mut latest) = (i128::MAX, i128::MIN);
        for sample in track.samples() {
            let pts = dts + i128::from(sample.cto);
            earliest = earliest.min(pts);
            latest = latest.max(pts);
            dts += i128::from(sample.duration);
        }
        if earliest > latest {
            return Ok(());
        }
        // Cover a second past this fragment's last picture: the muxer's
        // offset, measured below, is under a second either way.
        // Seconds from the file's start, as `-ss` and the reads count them.
        let until = self
            .carriage
            .source_seconds(latest as f64 / timescale + 1.0);
        // The writer runs inside the copy reader, before the segmenter: a
        // slow read must not hold the first segment past the start's deadline
        // or stall the encode into a reopen, so it is given up instead.
        let deadline = if self.clock.is_none() {
            FIRST_COVER_DEADLINE
        } else {
            LATER_COVER_DEADLINE
        };
        tokio::time::timeout(deadline, self.cover(until))
            .await
            .map_err(|_| "hdr10plus_rolling_read_late")??;
        if self.clock.is_none() {
            let mut clock = plurx_core::transcode::rolling_hdr10plus::RollingReencodeClock::new(
                video.timescale,
                self.timeline.time_base(),
                self.carriage.seek_ms,
                self.carriage.format_start_seconds,
                Some(self.carriage.rate),
            )?;
            clock.bind(&self.timeline.frozen(), earliest)?;
            self.clock = Some(clock);
        }
        // Pictures a span before this fragment cannot be shown again. The
        // timeline's raw times include the file's start time.
        let (num, den) = self.timeline.time_base();
        if num != 0 {
            let keep = (self.carriage.source_seconds(earliest as f64 / timescale)
                + self.carriage.format_start_seconds
                - plurx_core::transcode::vod_hdr10plus::HDR10PLUS_SPAN_LEAD_SECONDS)
                * f64::from(den)
                / f64::from(num);
            self.timeline.forget_before(keep.floor() as i64);
        }
        let frames = self.timeline.frozen();
        let clock = self.clock.as_ref().expect("bound above");
        fmp4::write_st2094_40_fragment(fragment, init, |time| {
            clock
                .payload(&frames, time.presentation())
                .map(|payload| payload.cloned())
                .map_err(|reason| fmp4::Fmp4Error::Unsupported(reason.into()))
        })
        .map_err(|error| {
            tracing::info!(target: "plurxd::hdr10plus", %error,
                "a rolling re-encode's fragment refused its HDR10+");
            "hdr10plus_write_refused"
        })?;
        self.written = true;
        Ok(())
    }

    fn published(&mut self) {
        if self.written && !self.stopped {
            self.report.send_if_modified(|state| {
                let first = *state == RollingHdr10PlusState::Pending;
                if first {
                    *state = RollingHdr10PlusState::Carrying;
                }
                first
            });
        }
    }
}

impl Drop for RollingCarriedHdr10Plus {
    fn drop(&mut self) {
        if let Some(next) = self.next.take() {
            next.abort();
        }
    }
}

/// One span of the source's own HDR10+ messages on its raw timeline, from
/// `start` seconds after the file's start (as `-ss` counts).
async fn read_span(
    carriage: Arc<RollingCarriage>,
    start: f64,
) -> Result<plurx_core::fmp4::Hdr10PlusTimeline, String> {
    use plurx_core::transcode::vod_hdr10plus as spans;
    let reads = spans::hdr10plus_span_reads(
        &carriage.input,
        carriage.codec,
        plurx_core::transcode::VodSourceClock::ReportedOrigin(0),
        carriage.stream,
        start,
        CARRIED_SPAN_SECONDS,
    );
    let listing = read(&carriage, &reads.listing, CARRIED_LISTING_MAX_BYTES).await?;
    let payloads = read(&carriage, &reads.payloads, CARRIED_PAYLOAD_MAX_BYTES).await?;
    let listing = spans::parse_hdr10plus_listing(&String::from_utf8_lossy(&listing))?;
    spans::assemble_hdr10plus_span(carriage.codec, &listing, &payloads)
}

async fn read(
    carriage: &RollingCarriage,
    args: &[String],
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    let mut command = tokio::process::Command::new(&carriage.program);
    command.args(args);
    crate::producer_spawn::configure_ffmpeg_runtime(&mut command, &carriage.runtime_cache);
    Ok(crate::ffmpeg::bounded_command_output_cancellable(
        command,
        CARRIED_READ_TIMEOUT,
        max_bytes,
        "rolling re-encode HDR10+ source read",
        Some(&carriage.cancel),
        crate::process_control::ChildWork::background("HDR10+ source read for a rolling re-encode"),
    )
    .await?
    .stdout)
}

/// A rolling copy's or re-encode's HDR10+ writer.
pub(crate) enum RollingHdr10Plus {
    /// A stripped Dolby Vision copy carrying its scan's generated messages.
    Generated(RollingGeneratedHdr10Plus),
    /// A re-encode of an HDR10+ title carrying the source's own messages.
    Carried(RollingCarriedHdr10Plus),
}

impl RollingHdr10Plus {
    /// Whether the first fragment still needs a copy's picture clock.
    pub(crate) fn needs_clock(&self) -> bool {
        matches!(self, Self::Generated(writer) if writer.needs_clock())
    }

    pub(crate) fn bind(&mut self, clock: CopiedPictureClock) {
        if let Self::Generated(writer) = self {
            writer.bind(clock);
        }
    }

    pub(crate) fn stop(&mut self, reason: &'static str) {
        match self {
            Self::Generated(writer) => writer.stop(reason),
            Self::Carried(writer) => writer.stop(reason),
        }
    }

    pub(crate) async fn write(&mut self, fragment: &mut Fragment, init: &Init) {
        match self {
            Self::Generated(writer) => writer.write(fragment, init),
            Self::Carried(writer) => writer.write(fragment, init).await,
        }
    }

    pub(crate) fn published(&mut self) {
        match self {
            Self::Generated(writer) => writer.published(),
            Self::Carried(writer) => writer.published(),
        }
    }
}

#[cfg(test)]
#[path = "hdr10plus_rolling_tests.rs"]
mod tests;
