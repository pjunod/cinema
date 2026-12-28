//! Building a file's fragment index.
//!
//! Companion to [`plurx_core::segplan`] (what an index *is* and what a plan is
//! made from it) — this is *how one gets built*, which means one ffmpeg child,
//! one pass over the file, and no side effects.
//!
//! The shape is [`crate::copyseg::run`] with the segmenter taken out: the same
//! [`FragmentReader`] over the same production-shaped pipe, recording a row per
//! fragment instead of publishing media. Sharing the reader is deliberate —
//! a second implementation of "what is a fragment" is exactly how an index
//! comes to describe a stream the producer never emits.
//!
//! Two rules the caller inherits and must not soften:
//!
//! - **An index build never blocks a playback.** A file with no index keeps
//!   the legacy live presentation for that watch and converts from the next
//!   one (plan §2.2, ledger D4), so no cold play ever waits on this.
//! - **A partial read is not an index.** ffmpeg dying a third of the way
//!   through a file emits a perfectly well-formed prefix, and an index built
//!   from it would place every later boundary in the wrong part of the film.
//!   A typed failure is the only honest answer there, and the caller applies
//!   the cause-specific retry policy rather than persisting the prefix.

use std::collections::VecDeque;
use std::io::{Seek, SeekFrom};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use plurx_core::content_analysis::{
    CompletionCoverage, CompletionProvenance, IndexDiagnostic, IndexFailureCode,
    VideoCompletionExpectation,
};
use plurx_core::domain::MediaFile;
use plurx_core::error::StoreError;
use plurx_core::fmp4::{self, FragmentReader, Init, PromotionInputs, TrackKind, Unit};
use plurx_core::segplan::{FragmentIndex, IndexRow, SourceIdentity};
use plurx_core::store::Store;
use plurx_core::transcode;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::ffmpeg::ffmpeg_bin;
pub(crate) use crate::fragment_index_cluster::{
    output_transform_identity, HDR10PLUS_GENERATED_TRANSFORM_REVISION,
};
use crate::subtitle_ride_along::{PendingRideAlong, RideAlongGate, RideAlongPlan, StderrScan};

#[cfg(unix)]
type SourceFd = std::os::fd::RawFd;
#[cfg(not(unix))]
type SourceFd = i32;

/// Matches [`crate::copyseg::READ_CHUNK`]'s reasoning: large enough that a
/// fast copy is not a syscall storm, small enough that the reader parks in one
/// `read` rather than holding a large buffer.
const READ_CHUNK: usize = 256 * 1024;
const PACKET_PROBE_WALL_BUDGET: Duration = Duration::from_secs(30);

/// Smallest pass worth measuring: short reads are dominated by open and seek.
const INDEX_RATE_SAMPLE_MIN_BYTES: u64 = 256 * 1024 * 1024;
const INDEX_RATE_SAMPLE_MIN_SECS: f64 = 30.0;

/// Whole-file read rate this node's index passes have measured, in bytes per
/// second (an exponentially weighted mean; 0 until the first sample).
///
/// The by-size budget used to plan for a fixed 24 MiB/s. Shared network
/// storage serving several background readers can sustain a third of that
/// (Cinema, December 2026: 7-10 MB/s per stream), so every large first pass
/// was killed with `index_budget_exceeded` a third of the way in and reread
/// from byte 0 with a measured budget, taking any ride-along title scan down
/// with it. Planning from the rate this node actually sees removes that
/// wasted read without loosening the bound on a pass that stops progressing
/// relative to its peers.
static INDEX_READ_RATE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Record what one index pass read in its active (unpaused) time.
pub(crate) fn observe_index_read_rate(bytes: u64, active: Duration) {
    let secs = active.as_secs_f64();
    if bytes < INDEX_RATE_SAMPLE_MIN_BYTES || secs < INDEX_RATE_SAMPLE_MIN_SECS {
        return;
    }
    let sample = (bytes as f64 / secs) as u64;
    let _ = INDEX_READ_RATE.try_update(
        std::sync::atomic::Ordering::Relaxed,
        std::sync::atomic::Ordering::Relaxed,
        |current| {
            Some(if current == 0 {
                sample
            } else {
                // Weight 1/4: a few passes move it, one outlier does not.
                current - current / 4 + sample / 4
            })
        },
    );
}

/// Return the smoothed local index rate, or zero before the first sample.
pub fn measured_index_read_rate() -> u64 {
    INDEX_READ_RATE.load(std::sync::atomic::Ordering::Relaxed)
}
const PACKET_PROBE_HEAD_PACKETS: u32 = 256;
const PACKET_PROBE_ATTEMPT_MAX_BYTES: u64 = 1024 * 1024;
const PACKET_PROBE_TAIL_OFFSETS_SECS: [i64; 3] = [128, 512, 2_048];

type IndexProgress = dyn Fn(u64, i64, usize) + Send + Sync;
pub type SharedIndexProgress = Arc<dyn Fn(&PassProgress) + Send + Sync>;

/// One progress report from a running index pass, as its caller sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PassProgress {
    pub bytes_read: u64,
    pub media_ms: i64,
    pub fragments: usize,
    /// PGS tracks this pass is also keeping — zero when it does not ride.
    pub pgs_tracks: usize,
    /// Bytes the ride-along has written into its stage so far, measured at
    /// most once a second.
    pub pgs_bytes_written: u64,
    pub copy_index_riding: bool,
    pub copy_index_rows: usize,
    pub copy_index_abandoned: bool,
}

/// Optional observer of the lead index output. The index continues to own
/// assembly and completion. An interested observer can take the parsed
/// fragment after the index has recorded it.
pub trait LeadFragments: Send + Sync {
    fn wants_fragments(&self) -> bool;
    fn init(&self, init: &Init);
    fn fragment(&self, unconverted: Option<Vec<fmp4::TrackFragment>>, fragment: fmp4::Fragment);
    fn end(&self);
}

/// How often a running pass re-measures its ride-along stage for progress.
const RIDE_ALONG_MEASURE_EVERY: Duration = Duration::from_secs(1);

/// How an index build ended.
#[derive(Debug, Clone, PartialEq)]
pub enum IndexOutcome {
    /// A complete pass over the file.
    Built(Box<FragmentIndex>),
    /// This file cannot be indexed by this path at all, and retrying will not
    /// change that. Recorded as terminal until the file's own identity
    /// changes, so the background job stops asking, and shown as a settled
    /// verdict, not a failure. So it is only ever a statement about what this
    /// engine made of this file's bytes under this recipe (or that the
    /// recipe's own inputs are gone): a host or run condition is
    /// [`run_failure`].
    Unsupported(String),
    /// A production failure with a stable operator code and bounded facts.
    /// Raw parser tests may still use the legacy variants above; production
    /// callers receive this variant for operational and completion failures.
    Failed(Box<IndexFailure>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexFailure {
    pub code: IndexFailureCode,
    pub reason: String,
    pub rows: usize,
    pub transient_allowlisted: bool,
    pub diagnostic: IndexDiagnostic,
}

impl IndexFailure {
    fn new(code: IndexFailureCode, reason: impl Into<String>, rows: usize) -> Self {
        Self {
            code,
            reason: reason.into(),
            rows,
            transient_allowlisted: false,
            diagnostic: IndexDiagnostic {
                version: 1,
                code: code.as_str().to_owned(),
                fragment_count: Some(u32::try_from(rows).unwrap_or(u32::MAX)),
                ..IndexDiagnostic::default()
            },
        }
    }

    fn transient(mut self, transient: bool) -> Self {
        self.transient_allowlisted = transient;
        self
    }
}

/// A pass that could not run, or could not finish, for a reason of this
/// host or this run: the store, the source's I/O, a permit, a descriptor.
/// It says nothing about the file's bytes, so it is never
/// [`IndexOutcome::Unsupported`], which is kept as a verdict until the file
/// changes. `transient` when another attempt can end differently by itself.
fn run_failure(code: IndexFailureCode, reason: impl Into<String>, transient: bool) -> IndexOutcome {
    IndexOutcome::Failed(Box::new(
        IndexFailure::new(code, reason, 0).transient(transient),
    ))
}

fn index_process_exit_failure(status: std::process::ExitStatus, rows: usize) -> IndexFailure {
    // Our deadline and cancellation are settled before this path. An
    // external kill (for example an OOM) does not diagnose the media.
    let interrupted = crate::ffmpeg::killed_externally(status);
    IndexFailure::new(
        IndexFailureCode::IndexProcessFailed,
        format!("index pipe exited with {status}"),
        rows,
    )
    .transient(interrupted)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CompletionExpectationError {
    Unsupported(String),
    Unverified(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PacketProbeContext {
    stream_index: u32,
    time_base: (u64, u64),
    seek_hint_seconds: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PacketTimelineBounds {
    origin_ticks: i128,
    end_ticks: i128,
    packet_count: u64,
    output_bytes: u64,
}

impl PacketTimelineBounds {
    fn expectation(
        self,
        context: PacketProbeContext,
        source_object_version: &str,
    ) -> Result<VideoCompletionExpectation, CompletionExpectationError> {
        let span_ticks = self
            .end_ticks
            .checked_sub(self.origin_ticks)
            .ok_or_else(|| {
                CompletionExpectationError::Unverified(
                    "packet timeline span overflowed during normalization".to_owned(),
                )
            })?;
        if span_ticks <= 0 {
            return Err(CompletionExpectationError::Unverified(
                "packet timeline has no positive selected-video span".to_owned(),
            ));
        }
        let numerator = span_ticks
            .checked_mul(i128::from(context.time_base.0))
            .and_then(|value| u128::try_from(value).ok())
            .ok_or_else(|| {
                CompletionExpectationError::Unverified(
                    "packet timeline numerator overflowed".to_owned(),
                )
            })?;
        let Some((duration_num, duration_den)) =
            reduce_rational(numerator, u128::from(context.time_base.1))
        else {
            return Err(CompletionExpectationError::Unverified(
                "packet timeline could not be reduced safely".to_owned(),
            ));
        };
        let expectation = VideoCompletionExpectation {
            stream_index: context.stream_index,
            duration_num,
            duration_den,
            provenance: CompletionProvenance::PacketTimeline,
            source_object_version: source_object_version.to_owned(),
        };
        expectation
            .validate()
            .map_err(|reason| CompletionExpectationError::Unverified(reason.to_owned()))?;
        Ok(expectation)
    }
}

fn parse_positive_decimal(value: &str) -> Option<(u64, u64)> {
    let (numerator, denominator) = parse_decimal(value)?;
    // `reduce_rational` refuses a zero numerator: a duration must be positive.
    reduce_rational(numerator, denominator)
}

/// A plain non-negative decimal as an unreduced `numerator / 10^digits`.
/// Zero is a value here; whether zero is acceptable is the caller's question,
/// because a component of a larger value (the seconds of `00:01:00.000`) may
/// be zero when the whole is not.
fn parse_decimal(value: &str) -> Option<(u128, u128)> {
    let value = value.trim();
    if value.is_empty() || value.len() > 64 || value.starts_with(['-', '+']) {
        return None;
    }
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty()
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let denominator = 10_u128.checked_pow(u32::try_from(fraction.len()).ok()?)?;
    let whole = whole.parse::<u128>().ok()?;
    let fraction = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<u128>().ok()?
    };
    Some((
        whole.checked_mul(denominator)?.checked_add(fraction)?,
        denominator,
    ))
}

fn reduce_rational(mut numerator: u128, mut denominator: u128) -> Option<(u64, u64)> {
    if numerator == 0 || denominator == 0 {
        return None;
    }
    let (mut left, mut right) = (numerator, denominator);
    while right != 0 {
        let remainder = left % right;
        left = right;
        right = remainder;
    }
    numerator /= left;
    denominator /= left;
    let millis = numerator.checked_mul(1_000)?.checked_div(denominator)?;
    if millis > i64::MAX as u128 {
        return None;
    }
    Some((
        u64::try_from(numerator).ok()?,
        u64::try_from(denominator).ok()?,
    ))
}

fn parse_time_base(value: &str) -> Option<(u64, u64)> {
    if value.len() > 64 {
        return None;
    }
    let (num, den) = value.split_once('/')?;
    let num = num.parse::<u128>().ok()?;
    let den = den.parse::<u128>().ok()?;
    reduce_rational(num, den)
}

fn parse_matroska_duration(value: &str) -> Option<(u64, u64)> {
    if value.len() > 64 {
        return None;
    }
    let mut parts = value.split(':');
    let hours = parts.next()?.parse::<u128>().ok()?;
    let minutes = parts.next()?.parse::<u128>().ok()?;
    let seconds = parts.next()?;
    if parts.next().is_some() || minutes >= 60 {
        return None;
    }
    // The seconds field alone may be zero — an exactly-N-minute title is
    // `00:01:00.000` — so it is parsed as a non-negative decimal and only the
    // whole duration has to be positive (`reduce_rational` refuses zero).
    let (seconds_num, seconds_den) = parse_decimal(seconds)?;
    if seconds_num >= 60 * seconds_den {
        return None;
    }
    let whole_seconds = hours
        .checked_mul(3_600)?
        .checked_add(minutes.checked_mul(60)?)?;
    let numerator = whole_seconds
        .checked_mul(seconds_den)?
        .checked_add(seconds_num)?;
    reduce_rational(numerator, seconds_den)
}

fn rational_diff_exceeds_two_seconds(left: (u64, u64), right: (u64, u64)) -> bool {
    let left_scaled = u128::from(left.0).checked_mul(u128::from(right.1));
    let right_scaled = u128::from(right.0).checked_mul(u128::from(left.1));
    let bound = u128::from(left.1)
        .checked_mul(u128::from(right.1))
        .and_then(|value| value.checked_mul(2));
    match (left_scaled, right_scaled, bound) {
        (Some(left), Some(right), Some(bound)) => left.abs_diff(right) > bound,
        _ => true,
    }
}

fn completion_expectation_from_probe(
    raw: &str,
    source_object_version: &str,
) -> Result<VideoCompletionExpectation, CompletionExpectationError> {
    let document: serde_json::Value = serde_json::from_str(raw).map_err(|error| {
        CompletionExpectationError::Unverified(format!("invalid ffprobe JSON: {error}"))
    })?;
    let streams = document
        .get("streams")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            CompletionExpectationError::Unverified(
                "ffprobe did not return a stream array".to_owned(),
            )
        })?;
    let stream = streams
        .iter()
        .find(|stream| {
            stream.get("codec_type").and_then(serde_json::Value::as_str) == Some("video")
        })
        .ok_or_else(|| {
            CompletionExpectationError::Unsupported(
                "the index map selects no video stream".to_owned(),
            )
        })?;
    if stream
        .pointer("/disposition/attached_pic")
        .and_then(serde_json::Value::as_i64)
        == Some(1)
    {
        return Err(CompletionExpectationError::Unsupported(
            "the index map selects an attached picture".to_owned(),
        ));
    }
    let stream_index = stream
        .get("index")
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| {
            CompletionExpectationError::Unverified(
                "the selected video has no valid absolute stream index".to_owned(),
            )
        })?;

    let mut candidates = Vec::new();
    let duration_ts = stream.get("duration_ts").and_then(|value| {
        value
            .as_i64()
            .or_else(|| value.as_str()?.parse::<i64>().ok())
            .filter(|value| *value > 0)
    });
    if let (Some(ticks), Some(time_base)) = (
        duration_ts,
        stream
            .get("time_base")
            .and_then(serde_json::Value::as_str)
            .and_then(parse_time_base),
    ) {
        if let Some(value) = reduce_rational(
            u128::try_from(ticks)
                .ok()
                .unwrap_or_default()
                .checked_mul(u128::from(time_base.0))
                .unwrap_or_default(),
            u128::from(time_base.1),
        ) {
            candidates.push((value, CompletionProvenance::StreamTicks));
        }
    }
    if let Some(value) = stream
        .get("duration")
        .and_then(serde_json::Value::as_str)
        .and_then(parse_positive_decimal)
    {
        candidates.push((value, CompletionProvenance::StreamSeconds));
    }
    let tags = stream.get("tags").and_then(serde_json::Value::as_object);
    for key in ["DURATION", "DURATION-eng"] {
        if let Some(value) = tags
            .and_then(|tags| tags.get(key))
            .and_then(serde_json::Value::as_str)
            .and_then(parse_matroska_duration)
        {
            candidates.push((value, CompletionProvenance::MatroskaDurationTag));
        }
    }
    let Some(&(selected, provenance)) = candidates.first() else {
        return Err(CompletionExpectationError::Unverified(
            "the selected video has no trustworthy duration".to_owned(),
        ));
    };
    if candidates
        .iter()
        .enumerate()
        .any(|(left_index, (left, _))| {
            candidates
                .iter()
                .skip(left_index + 1)
                .any(|(right, _)| rational_diff_exceeds_two_seconds(*left, *right))
        })
    {
        return Err(CompletionExpectationError::Unverified(
            "the selected video's duration metadata conflicts by more than 2000 ms".to_owned(),
        ));
    }
    let expectation = VideoCompletionExpectation {
        stream_index,
        duration_num: selected.0,
        duration_den: selected.1,
        provenance,
        source_object_version: source_object_version.to_owned(),
    };
    expectation
        .validate()
        .map_err(|reason| CompletionExpectationError::Unverified(reason.to_owned()))?;
    Ok(expectation)
}

fn packet_probe_context_from_metadata(
    raw: &str,
) -> Result<PacketProbeContext, CompletionExpectationError> {
    let document: serde_json::Value = serde_json::from_str(raw).map_err(|error| {
        CompletionExpectationError::Unverified(format!("invalid ffprobe JSON: {error}"))
    })?;
    let stream = document
        .get("streams")
        .and_then(serde_json::Value::as_array)
        .and_then(|streams| {
            streams.iter().find(|stream| {
                stream.get("codec_type").and_then(serde_json::Value::as_str) == Some("video")
            })
        })
        .ok_or_else(|| {
            CompletionExpectationError::Unsupported(
                "the index map selects no video stream".to_owned(),
            )
        })?;
    if stream
        .pointer("/disposition/attached_pic")
        .and_then(serde_json::Value::as_i64)
        == Some(1)
    {
        return Err(CompletionExpectationError::Unsupported(
            "the index map selects an attached picture".to_owned(),
        ));
    }
    let stream_index = stream
        .get("index")
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| {
            CompletionExpectationError::Unverified(
                "the selected video has no valid absolute stream index".to_owned(),
            )
        })?;
    let time_base = stream
        .get("time_base")
        .and_then(serde_json::Value::as_str)
        .and_then(parse_time_base)
        .ok_or_else(|| {
            CompletionExpectationError::Unverified(
                "the selected video has no usable packet time base".to_owned(),
            )
        })?;
    let seek_hint = document
        .pointer("/format/duration")
        .and_then(serde_json::Value::as_str)
        .and_then(parse_positive_decimal)
        .and_then(|(numerator, denominator)| numerator.checked_div(denominator))
        .and_then(|seconds| i64::try_from(seconds).ok())
        .filter(|seconds| *seconds > 0)
        .ok_or_else(|| {
            CompletionExpectationError::Unverified(
                "packet fallback has no usable format seek hint".to_owned(),
            )
        })?;
    Ok(PacketProbeContext {
        stream_index,
        time_base,
        seek_hint_seconds: seek_hint,
    })
}

fn packet_integer(value: Option<&serde_json::Value>) -> Option<i128> {
    let value = value?;
    if let Some(value) = value.as_i64() {
        return Some(i128::from(value));
    }
    if let Some(value) = value.as_u64() {
        return Some(i128::from(value));
    }
    value.as_str()?.parse::<i128>().ok()
}

fn packet_document(raw: &[u8]) -> Result<serde_json::Value, CompletionExpectationError> {
    let document: serde_json::Value = serde_json::from_slice(raw).map_err(|error| {
        CompletionExpectationError::Unverified(format!("invalid packet probe JSON: {error}"))
    })?;
    if document
        .get("packets")
        .and_then(serde_json::Value::as_array)
        .is_none()
    {
        return Err(CompletionExpectationError::Unverified(
            "packet probe did not return a packet array".to_owned(),
        ));
    }
    Ok(document)
}

fn head_packet_origin(
    raw: &[u8],
    stream_index: u32,
) -> Result<(i128, u64), CompletionExpectationError> {
    let document = packet_document(raw)?;
    let packets = document
        .get("packets")
        .and_then(serde_json::Value::as_array)
        .expect("packet_document checked the array");
    let mut origin: Option<i128> = None;
    let mut count = 0_u64;
    for packet in packets {
        let packet_stream = packet_integer(packet.get("stream_index"));
        if packet_stream != Some(i128::from(stream_index)) {
            continue;
        }
        let pts = packet_integer(packet.get("pts")).ok_or_else(|| {
            CompletionExpectationError::Unverified(
                "a selected-video prefix packet has no usable PTS".to_owned(),
            )
        })?;
        origin = Some(origin.map_or(pts, |current| current.min(pts)));
        count = count.saturating_add(1);
    }
    let origin = origin.ok_or_else(|| {
        CompletionExpectationError::Unverified(
            "the bounded packet prefix contains no selected-video packet".to_owned(),
        )
    })?;
    Ok((origin, count))
}

/// The most of one packet object, or of the document around the packets, that
/// is held. A packet is four short fields.
const PACKET_RECORD_MAX_BYTES: usize = 4 * 1024;

/// Splits a packet probe's JSON into its packet objects as it arrives, so no
/// more than one of them is ever held.
#[derive(Default)]
struct PacketFramer {
    /// The packet object being read.
    record: Vec<u8>,
    /// The document without its packets, and without the whitespace and
    /// commas between them.
    enclosing: Vec<u8>,
    depth: u32,
    in_string: bool,
    escaped: bool,
}

impl PacketFramer {
    fn push(
        &mut self,
        chunk: &[u8],
        mut packet: impl FnMut(&[u8]) -> Result<(), CompletionExpectationError>,
    ) -> Result<(), CompletionExpectationError> {
        let malformed = |reason: &str| CompletionExpectationError::Unverified(reason.to_owned());
        for &byte in chunk {
            if !self.in_string && byte == b'{' {
                self.depth += 1;
            }
            let in_packet = self.depth >= 2;
            if in_packet || self.in_string || !(byte.is_ascii_whitespace() || byte == b',') {
                let held = if in_packet {
                    &mut self.record
                } else {
                    &mut self.enclosing
                };
                if held.len() == PACKET_RECORD_MAX_BYTES {
                    return Err(malformed("a packet probe record exceeds its bound"));
                }
                held.push(byte);
            }
            if self.in_string {
                if self.escaped {
                    self.escaped = false;
                } else if byte == b'\\' {
                    self.escaped = true;
                } else if byte == b'"' {
                    self.in_string = false;
                }
            } else if byte == b'"' {
                self.in_string = true;
            } else if byte == b'}' {
                self.depth = self
                    .depth
                    .checked_sub(1)
                    .ok_or_else(|| malformed("invalid packet probe JSON: unbalanced object"))?;
                if self.depth == 1 {
                    packet(&self.record)?;
                    self.record.clear();
                }
            }
        }
        Ok(())
    }

    /// The document ended: it must be whole, and a packet array.
    fn finish(&self) -> Result<(), CompletionExpectationError> {
        if self.depth != 0 {
            return Err(CompletionExpectationError::Unverified(
                "invalid packet probe JSON: truncated document".to_owned(),
            ));
        }
        packet_document(&self.enclosing).map(drop)
    }
}

/// The selected stream's extent over an EOF probe, reduced packet by packet.
///
/// The probe describes every packet from a seek point to the end of the file.
/// How many that is follows from the frame rate and the keyframe the seek
/// landed on, not from anything wrong with the source, so it is not a limit.
struct TailPackets {
    stream_index: u32,
    framer: PacketFramer,
    /// How much the probe printed.
    bytes: u64,
    minimum: Option<i128>,
    maximum_end: Option<i128>,
    count: u64,
    refused: Option<CompletionExpectationError>,
}

impl TailPackets {
    fn new(stream_index: u32) -> Self {
        Self {
            stream_index,
            framer: PacketFramer::default(),
            bytes: 0,
            minimum: None,
            maximum_end: None,
            count: 0,
            refused: None,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        self.bytes = self
            .bytes
            .saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
        if self.refused.is_some() {
            return;
        }
        let Self {
            stream_index,
            framer,
            minimum,
            maximum_end,
            count,
            ..
        } = self;
        let reduced = framer.push(chunk, |record| {
            let Some((pts, end)) = tail_packet_extent(record, *stream_index)? else {
                return Ok(());
            };
            *minimum = Some(minimum.map_or(pts, |current| current.min(pts)));
            *maximum_end = Some(maximum_end.map_or(end, |current| current.max(end)));
            *count = count.saturating_add(1);
            Ok(())
        });
        self.refused = reduced.err();
    }

    /// First timestamp, last packet end and packet count, or `None` when the
    /// probe returned no packet of the selected stream.
    fn finish(&self) -> Result<Option<(i128, i128, u64)>, CompletionExpectationError> {
        if let Some(refused) = &self.refused {
            return Err(refused.clone());
        }
        self.framer.finish()?;
        Ok(self
            .minimum
            .zip(self.maximum_end)
            .map(|(minimum, maximum)| (minimum, maximum, self.count)))
    }
}

/// One EOF packet's start and end, or `None` for another stream's packet.
fn tail_packet_extent(
    record: &[u8],
    stream_index: u32,
) -> Result<Option<(i128, i128)>, CompletionExpectationError> {
    let packet: serde_json::Value = serde_json::from_slice(record).map_err(|error| {
        CompletionExpectationError::Unverified(format!("invalid packet probe JSON: {error}"))
    })?;
    if packet_integer(packet.get("stream_index")) != Some(i128::from(stream_index)) {
        return Ok(None);
    }
    let pts = packet_integer(packet.get("pts")).ok_or_else(|| {
        CompletionExpectationError::Unverified(
            "a selected-video EOF packet has no usable PTS".to_owned(),
        )
    })?;
    let duration = packet_integer(packet.get("duration"))
        .filter(|duration| *duration > 0)
        .ok_or_else(|| {
            CompletionExpectationError::Unverified(
                "a selected-video EOF packet has no positive duration".to_owned(),
            )
        })?;
    let end = pts.checked_add(duration).ok_or_else(|| {
        CompletionExpectationError::Unverified("selected-video packet end overflowed".to_owned())
    })?;
    Ok(Some((pts, end)))
}

/// A metadata probe that produced no document. Its deadline and an external
/// kill are interruptions; anything else is the probe refusing this source.
fn metadata_probe_failure(error: crate::ffmpeg::HeldProbeError) -> IndexFailure {
    use crate::ffmpeg::HeldProbeError;
    let (code, transient) = match &error {
        HeldProbeError::Timeout(_) => (IndexFailureCode::IndexProbeTimeout, true),
        HeldProbeError::Interrupted(_) => (IndexFailureCode::IndexProcessFailed, true),
        HeldProbeError::Failed(_) => (IndexFailureCode::IndexProcessFailed, false),
    };
    IndexFailure::new(code, error.reason().to_owned(), 0).transient(transient)
}

fn packet_probe_failure(
    error: crate::ffmpeg::HeldPacketProbeError,
    stream_index: u32,
    output_bytes: u64,
) -> IndexFailure {
    let (code, transient) = match error {
        crate::ffmpeg::HeldPacketProbeError::Timeout => (IndexFailureCode::IndexProbeTimeout, true),
        crate::ffmpeg::HeldPacketProbeError::OutputLimit => {
            (IndexFailureCode::IndexCompletionUnverified, false)
        }
        crate::ffmpeg::HeldPacketProbeError::Source(_) => (IndexFailureCode::IndexSourceIo, true),
        crate::ffmpeg::HeldPacketProbeError::Process(_) => {
            (IndexFailureCode::IndexProcessFailed, false)
        }
        crate::ffmpeg::HeldPacketProbeError::Interrupted(_) => {
            (IndexFailureCode::IndexProcessFailed, true)
        }
    };
    let mut failure = IndexFailure::new(code, error.reason(), 0).transient(transient);
    failure.diagnostic.selected_stream = Some(stream_index);
    failure.diagnostic.output_bytes = Some(output_bytes);
    failure
}

/// Why the F+ first source packet's identity could not be taken.
#[derive(Debug, PartialEq, Eq)]
enum PacketIdentityError {
    /// The held source could not be read or handed to the child.
    Source(String),
    /// The child itself: its own deadline, an outside kill, or its exit.
    Probe(crate::ffmpeg::HeldProbeError),
    /// The child answered, but not with one hash of the probed packet.
    Unverified(String),
}

impl From<String> for PacketIdentityError {
    fn from(reason: String) -> Self {
        Self::Unverified(reason)
    }
}

/// A refusal or an unidentified packet after a failed bridge read is the
/// read's failure. The child's own deadline and an outside kill keep their
/// classes; they are transient either way.
fn read_failure_is_the_source(
    error: PacketIdentityError,
    read_failed: bool,
) -> PacketIdentityError {
    match error {
        PacketIdentityError::Probe(crate::ffmpeg::HeldProbeError::Failed(reason))
        | PacketIdentityError::Unverified(reason)
            if read_failed =>
        {
            PacketIdentityError::Source(format!("source read failed during the check: {reason}"))
        }
        other => other,
    }
}

/// Only an answer about the media is terminal. The child's own deadline, an
/// outside kill and a source read say nothing about the title, as for the
/// metadata and packet probes.
fn packet_identity_failure(error: PacketIdentityError) -> IndexFailure {
    use crate::ffmpeg::HeldProbeError;
    let (code, transient, reason) = match error {
        PacketIdentityError::Source(reason) => (IndexFailureCode::IndexSourceIo, true, reason),
        PacketIdentityError::Probe(HeldProbeError::Timeout(reason)) => {
            (IndexFailureCode::IndexProbeTimeout, true, reason)
        }
        PacketIdentityError::Probe(HeldProbeError::Interrupted(reason)) => {
            (IndexFailureCode::IndexProcessFailed, true, reason)
        }
        PacketIdentityError::Probe(HeldProbeError::Failed(reason))
        | PacketIdentityError::Unverified(reason) => {
            (IndexFailureCode::IndexCompletionUnverified, false, reason)
        }
    };
    IndexFailure::new(code, format!("F+ source packet identity: {reason}"), 0).transient(transient)
}

async fn packet_probe_attempt(
    source: &std::fs::File,
    request: crate::ffmpeg::HeldPacketProbeRequest,
    timeout: Duration,
) -> Result<Vec<u8>, crate::ffmpeg::HeldPacketProbeError> {
    from_the_start(
        source,
        crate::ffmpeg::held_source_packet_probe_json(
            source,
            request,
            timeout,
            PACKET_PROBE_ATTEMPT_MAX_BYTES,
        ),
    )
    .await
}

/// Run one packet probe with the shared descriptor at its start, and leave it
/// there for the next reader.
async fn from_the_start<T>(
    source: &std::fs::File,
    probe: impl std::future::Future<Output = Result<T, crate::ffmpeg::HeldPacketProbeError>>,
) -> Result<T, crate::ffmpeg::HeldPacketProbeError> {
    let mut view = source;
    view.seek(SeekFrom::Start(0)).map_err(|error| {
        crate::ffmpeg::HeldPacketProbeError::Source(format!(
            "positioning held source before packet probe: {error}"
        ))
    })?;
    let result = probe.await;
    let reset = view.seek(SeekFrom::Start(0));
    match (result, reset) {
        (_, Err(error)) => Err(crate::ffmpeg::HeldPacketProbeError::Source(format!(
            "resetting held source after packet probe: {error}"
        ))),
        (result, Ok(_)) => result,
    }
}

/// Reduce every packet from `start_seconds` to the end of the source. The
/// extent comes back whether or not the probe finished; it is evidence only
/// when it did.
async fn tail_packet_probe(
    source: &std::fs::File,
    stream_index: u32,
    start_seconds: i64,
    timeout: Duration,
) -> (TailPackets, Result<(), crate::ffmpeg::HeldPacketProbeError>) {
    let tail = Arc::new(std::sync::Mutex::new(TailPackets::new(stream_index)));
    let folded = Arc::clone(&tail);
    let probed = from_the_start(
        source,
        crate::ffmpeg::held_source_packet_probe_fold(
            source,
            crate::ffmpeg::HeldPacketProbeRequest {
                stream_index,
                start_seconds: Some(start_seconds),
                packet_limit: None,
            },
            timeout,
            Box::new(move |chunk| lock_tail(&folded).push(chunk)),
        ),
    )
    .await;
    let reduced = std::mem::replace(&mut *lock_tail(&tail), TailPackets::new(stream_index));
    (reduced, probed)
}

fn lock_tail(tail: &std::sync::Mutex<TailPackets>) -> std::sync::MutexGuard<'_, TailPackets> {
    tail.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn held_source_video_packet_bounds(
    source: &std::fs::File,
    context: PacketProbeContext,
    budget: Duration,
) -> Result<PacketTimelineBounds, IndexFailure> {
    if budget.is_zero() {
        return Err(IndexFailure::new(
            IndexFailureCode::IndexBudgetExceeded,
            "no whole-index budget remains for packet fallback",
            0,
        ));
    }
    let started = Instant::now();
    let wall_budget = budget.min(PACKET_PROBE_WALL_BUDGET);
    let remaining = || wall_budget.saturating_sub(started.elapsed());
    let head = packet_probe_attempt(
        source,
        crate::ffmpeg::HeldPacketProbeRequest {
            stream_index: context.stream_index,
            start_seconds: None,
            packet_limit: Some(PACKET_PROBE_HEAD_PACKETS),
        },
        remaining(),
    )
    .await
    .map_err(|error| packet_probe_failure(error, context.stream_index, 0))?;
    let mut output_bytes = u64::try_from(head.len()).unwrap_or(u64::MAX);
    let (origin_ticks, head_packets) =
        head_packet_origin(&head, context.stream_index).map_err(|error| {
            let (CompletionExpectationError::Unverified(reason)
            | CompletionExpectationError::Unsupported(reason)) = error;
            let mut failure =
                IndexFailure::new(IndexFailureCode::IndexCompletionUnverified, reason, 0);
            failure.diagnostic.selected_stream = Some(context.stream_index);
            failure.diagnostic.output_bytes = Some(output_bytes);
            failure
        })?;

    let mut starts = Vec::new();
    for offset in PACKET_PROBE_TAIL_OFFSETS_SECS {
        let start = context.seek_hint_seconds.saturating_sub(offset).max(0);
        if starts.last().copied() != Some(start) {
            starts.push(start);
        }
    }
    for start_seconds in starts.into_iter().take(3) {
        if remaining().is_zero() {
            return Err(packet_probe_failure(
                crate::ffmpeg::HeldPacketProbeError::Timeout,
                context.stream_index,
                output_bytes,
            ));
        }
        let (tail, probed) =
            tail_packet_probe(source, context.stream_index, start_seconds, remaining()).await;
        output_bytes = output_bytes.saturating_add(tail.bytes);
        probed.map_err(|error| packet_probe_failure(error, context.stream_index, output_bytes))?;
        let Some((tail_minimum, end_ticks, tail_packets)) = tail.finish().map_err(|error| {
            let (CompletionExpectationError::Unverified(reason)
            | CompletionExpectationError::Unsupported(reason)) = error;
            let mut failure =
                IndexFailure::new(IndexFailureCode::IndexCompletionUnverified, reason, 0);
            failure.diagnostic.selected_stream = Some(context.stream_index);
            failure.diagnostic.output_bytes = Some(output_bytes);
            failure
        })?
        else {
            continue;
        };
        if tail_minimum < origin_ticks {
            let mut failure = IndexFailure::new(
                IndexFailureCode::IndexCompletionUnverified,
                "packet seek exposed a timestamp before the bounded prefix origin",
                0,
            );
            failure.diagnostic.selected_stream = Some(context.stream_index);
            failure.diagnostic.output_bytes = Some(output_bytes);
            return Err(failure);
        }
        return Ok(PacketTimelineBounds {
            origin_ticks,
            end_ticks,
            packet_count: head_packets.saturating_add(tail_packets),
            output_bytes,
        });
    }
    let mut failure = IndexFailure::new(
        IndexFailureCode::IndexCompletionUnverified,
        "bounded packet seeks did not prove a selected-video EOF endpoint",
        0,
    );
    failure.diagnostic.selected_stream = Some(context.stream_index);
    failure.diagnostic.output_bytes = Some(output_bytes);
    Err(failure)
}

/// Read one index pipe to exhaustion.
///
/// Generic over the source for the same reason [`crate::copyseg::run`] is:
/// everything between the pipe and the index is worth testing and none of it
/// needs a real child process to be worth testing.
/// `dolby_vision` is **every** answer, and deliberately one parameter rather
/// than a flag per outcome. The three are mutually exclusive by construction:
/// a pass either rewrites the record, deletes it, or leaves it alone, and the
/// pass's rows and its served init have to describe the same stream. Separate
/// flags are how those come to disagree, on a pair nothing downstream would
/// notice — the rows would be byte counts for one stream and the served init a
/// description of another.
#[cfg_attr(not(test), allow(dead_code))]
pub async fn index_stream<R: AsyncRead + Unpin>(
    src: R,
    identity: SourceIdentity,
    expected_ms: Option<i64>,
    dolby_vision: DolbyVisionPass,
) -> IndexOutcome {
    let expectation =
        expected_ms
            .filter(|value| *value > 0)
            .map(|value| VideoCompletionExpectation {
                stream_index: 0,
                duration_num: value as u64,
                duration_den: 1_000,
                provenance: CompletionProvenance::StreamSeconds,
                source_object_version: "test-helper".to_owned(),
            });
    index_stream_with_progress(
        src,
        identity,
        expectation.as_ref(),
        dolby_vision,
        false,
        None,
        None,
        None,
        None,
        None,
    )
    .await
}

/// A captured copy pipe's index, as a copy that promised (or did not promise)
/// to keep its in-band HEVC parameter sets.
#[cfg(test)]
pub(crate) async fn index_pipe_bytes(pipe: &[u8], retains_parameter_sets: bool) -> IndexOutcome {
    index_stream_with_progress(
        pipe,
        SourceIdentity::new(1, 1, "captured-pipe"),
        None,
        DolbyVisionPass::Untouched,
        retains_parameter_sets,
        None,
        None,
        None,
        None,
        None,
    )
    .await
}

/// What this index pass does about the muxer's Dolby Vision record.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum DolbyVisionPass {
    /// Leave it. Every ordinary copy, and every preserved Dolby Vision copy:
    /// what the muxer wrote already describes the stream.
    #[default]
    Untouched,
    /// Rewrite it to this record. The Profile 7 → 8.1 conversion, whose RPUs
    /// are rewritten after the muxer, so the record ffmpeg copied out of the
    /// source container describes a stream that no longer exists.
    Rewrite(Box<plurx_core::fmp4::DolbyVisionRecord>),
    /// Delete it. The strip on an ffmpeg without `dovi_rpu`: `filter_units`
    /// removed the RPU and enhancement-layer NAL units by type, and the DOVI
    /// side data the muxer wrote the record from survived, so the output
    /// declares Profile 7 with an enhancement layer over a stream that has
    /// neither.
    Remove,
}

/// A probe's first packet may have PTS but no DTS (ordinary Matroska with
/// reordered pictures). Missing DTS is resolved only after the first muxed
/// sample is proven to be the same filtered packet, never by assuming PTS=DTS.
#[derive(Clone, Copy)]
struct RefitPacketOrigin {
    first_dts: Option<i64>,
    first_pts: i64,
    time_base_num: u32,
    time_base_den: u32,
    first_sample_sha256: Option<[u8; 32]>,
}

fn cbs_annex_b_sample_hash(sample: &[u8], length_size: u8) -> Result<[u8; 32], String> {
    fmp4::hevc_cbs_annex_b_sample_hash(sample, length_size).map_err(|error| error.to_string())
}

impl RefitPacketOrigin {
    fn resolve(
        self,
        init: &Init,
        fragment: &fmp4::Fragment,
    ) -> Result<plurx_core::segplan::DvRefitOrigin, String> {
        let video = init.video().ok_or("F+ first packet has no video track")?;
        let track = fragment
            .track(video.id)
            .ok_or("F+ first packet has no video fragment")?;
        let run = track
            .runs
            .first()
            .ok_or("F+ first packet has no sample run")?;
        let sample = run.samples.first().ok_or("F+ first packet has no sample")?;
        if self.first_dts.is_none() {
            let expected = self
                .first_sample_sha256
                .ok_or("F+ missing-DTS packet has no independent identity")?;
            let end = run
                .data_offset
                .checked_add(sample.size as usize)
                .ok_or("F+ sample extent overflow")?;
            let bytes = fragment
                .bytes
                .get(run.data_offset..end)
                .ok_or("F+ first sample extent is invalid")?;
            let actual = cbs_annex_b_sample_hash(bytes, video.nal_length_size)?;
            if actual != expected {
                return Err(
                    "F+ first emitted sample differs from the independently probed source packet"
                        .into(),
                );
            }
        }
        let clock = plurx_core::transcode::dv_refit_serve::SourceClock {
            track_timescale: video.timescale,
            track_ticks: i128::from(track.base_decode_time) + i128::from(sample.cto),
            source_pts: self.first_pts,
            source_time_base: (self.time_base_num, self.time_base_den),
        };
        let first_dts = clock
            .source_pts(i128::from(track.base_decode_time))
            .map_err(|error| error.to_string())?;
        if self.first_dts.is_some_and(|known| known != first_dts) {
            return Err(
                "F+ source packet DTS/PTS disagree with the emitted composition offset".into(),
            );
        }
        Ok(plurx_core::segplan::DvRefitOrigin {
            first_dts,
            first_pts: self.first_pts,
            time_base_num: self.time_base_num,
            time_base_den: self.time_base_den,
        })
    }
}

fn filtered_packet_hash_args(
    input: &str,
    stream: u32,
    retain_parameter_sets: bool,
    copy_filter: Option<&str>,
) -> Vec<String> {
    // The converting copy's filter, unless the identity names its own (a
    // stripped copy carrying generated HDR10+ hashes what it strips to).
    let filter = copy_filter.map_or_else(
        || {
            transcode::hevc_copy_bsf_for_copy_retaining(
                Some("dolby_vision"),
                false,
                true,
                true,
                retain_parameter_sets,
            )
        },
        str::to_owned,
    );
    [
        "-hide_banner",
        "-loglevel",
        "error",
        "-copyts",
        "-i",
        input,
        "-map",
        &format!("0:{stream}"),
        "-an",
        "-sn",
        "-c:v",
        "copy",
        "-bsf:v",
        filter.as_str(),
        "-frames:v",
        "1",
        "-f",
        "framehash",
        "-hash",
        "sha256",
        "pipe:1",
    ]
    .map(str::to_owned)
    .into()
}

fn filtered_packet_hash(raw: &[u8], pts: i64, time_base: (u32, u32)) -> Result<[u8; 32], String> {
    let text = std::str::from_utf8(raw).map_err(|error| error.to_string())?;
    let base = text
        .lines()
        .find_map(|line| line.strip_prefix("#tb 0:"))
        .ok_or("F+ packet hash has no time base")?;
    let observed = parse_time_base(base.trim()).ok_or("F+ packet hash time base is invalid")?;
    if observed != (u64::from(time_base.0), u64::from(time_base.1)) {
        return Err("F+ packet hash uses a different source time base".into());
    }
    let packets: Vec<_> = text
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .collect();
    if packets.len() != 1 {
        return Err("F+ packet hash did not identify exactly one source packet".into());
    }
    let fields: Vec<_> = packets[0].split(',').map(str::trim).collect();
    if fields.len() != 6 || fields[2].parse::<i64>().ok() != Some(pts) {
        return Err("F+ packet hash does not identify the probed first source PTS".into());
    }
    hex::decode(fields[5])
        .map_err(|error| error.to_string())?
        .try_into()
        .map_err(|_| "F+ packet hash is not SHA256".into())
}

// Erase the bounded child-probe future here: its Send proof is checked at
// this leaf rather than expanded through every source-publication worker.
#[allow(clippy::too_many_arguments)] // one index pass's identity and its HDR10+ rewrite
fn held_filtered_packet_hash<'a>(
    held: (&'a std::fs::File, &'a str, &'a Path, &'a Path),
    stream: u32,
    pts: i64,
    time_base: (u32, u32),
    budget: Duration,
    cancel: Option<&'a tokio_util::sync::CancellationToken>,
    retain_parameter_sets: bool,
    copy_filter: Option<&'a str>,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<[u8; 32], PacketIdentityError>> + Send + 'a>,
> {
    Box::pin(async move {
        let (source, object_version, path, runtime_cache) = held;
        let mut view = source;
        view.seek(SeekFrom::Start(0))
            .map_err(|error| PacketIdentityError::Source(error.to_string()))?;
        let input = match crate::background_jobs::source_budget() {
            Some(budget) => Some(
                crate::source_input::SourceInput::open_background_held(
                    crate::fragment_index_cluster::SourceFence::clone_held(source, object_version)
                        .map_err(PacketIdentityError::Source)?,
                    crate::source_input::file_range::file_content_type(path),
                    budget,
                )
                .await
                .map_err(PacketIdentityError::Source)?,
            ),
            None => None,
        };
        let mut command = tokio::process::Command::new(ffmpeg_bin());
        command.current_dir(runtime_cache);
        #[cfg(unix)]
        {
            command.args(filtered_packet_hash_args(
                input.as_ref().map_or("/dev/fd/3", |input| input.url()),
                stream,
                retain_parameter_sets,
                copy_filter,
            ));
        }
        #[cfg(windows)]
        {
            let input_url = if let Some(input) = &input {
                input.url().to_owned()
            } else {
                let path = crate::ffmpeg::windows_source_path(source)
                    .map_err(PacketIdentityError::Source)?;
                crate::ffmpeg::verify_windows_source_path(source, &path)
                    .map_err(PacketIdentityError::Source)?;
                path.to_string_lossy().into_owned()
            };
            command.args(filtered_packet_hash_args(
                &input_url,
                stream,
                retain_parameter_sets,
                copy_filter,
            ));
        }
        #[cfg(unix)]
        let descriptors = crate::producer_spawn::Descriptors::from_files(
            input.is_none().then_some(source),
            None,
            None,
            false,
        );
        #[cfg(not(unix))]
        let descriptors = crate::producer_spawn::Descriptors::default();
        let result = crate::ffmpeg::held_ffmpeg_probe_output(
            command,
            budget.min(Duration::from_secs(30)),
            64 * 1024,
            "F+ first packet identity",
            cancel,
            crate::process_control::ChildWork::realtime("F+ first packet identity"),
            descriptors,
        );
        let result = if input.is_some() {
            plurx_core::process::source_lifetime::mediated(result).await
        } else {
            result.await
        };
        // FFmpeg reads through the bridge: a failed source read reaches it as
        // truncated input, so its refusal is then not the media's answer.
        let read_failed = input
            .as_ref()
            .is_some_and(|input| input.source_read_failed());
        if let Some(input) = input {
            input
                .close_and_wait()
                .await
                .map_err(|error| PacketIdentityError::Source(error.to_string()))?;
        }
        view.seek(SeekFrom::Start(0))
            .map_err(|error| PacketIdentityError::Source(error.to_string()))?;
        let hash = result
            .map_err(PacketIdentityError::Probe)
            .and_then(|output| Ok(filtered_packet_hash(&output.stdout, pts, time_base)?));
        hash.map_err(|error| read_failure_is_the_source(error, read_failed))
    })
}

#[allow(clippy::too_many_arguments)] // one index pass's identity and its HDR10+ rewrite
async fn index_stream_with_progress<R: AsyncRead + Unpin>(
    mut src: R,
    identity: SourceIdentity,
    expectation: Option<&VideoCompletionExpectation>,
    dolby_vision: DolbyVisionPass,
    retains_parameter_sets: bool,
    progress: Option<&IndexProgress>,
    refit: Option<Arc<plurx_core::transcode::dv_refit_serve::ServedCurveTable>>,
    refit_origin: Option<RefitPacketOrigin>,
    hdr10plus: Option<Arc<plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration>>,
    ride: Option<&dyn LeadFragments>,
) -> IndexOutcome {
    let convert = matches!(dolby_vision, DolbyVisionPass::Rewrite(_));
    // Both rewrite samples by their source time, so both need the exact
    // source origin and the raw-fragment proofs a generation lands with.
    let fitted = refit.is_some() || hdr10plus.is_some();
    let mut hdr10plus_clock: Option<plurx_core::transcode::dv_refit_serve::SourceClock> = None;
    // A converting identity's index has to describe the CONVERTED bytes. An
    // index is a list of the producer's own output byte counts and the landing
    // matcher compares them, so an index built from the unconverted stream
    // would not be stale — it would be confidently wrong about media this
    // identity never produces. The conversion shortens every RPU, so every
    // fragment carrying one is a different size.
    let mut converter: Option<crate::dvpipe::Converter> = None;
    let mut resolved_refit_origin = None;
    let mut refit_proofs = Vec::new();
    let mut refit_cadence = plurx_core::segplan::refit_proof::FittedCadenceAccumulator::default();
    let mut reader = FragmentReader::new();
    let mut init: Option<Init> = None;
    let mut init_sha = String::new();
    let mut timescale: u32 = 0;
    let mut rows: Vec<IndexRow> = Vec::new();
    let mut bytes_read = 0_u64;
    let mut covered_ticks = 0_u64;
    // The promotion inputs the whole film's generations will share, taken from
    // the first clean fragment, plus whether every later clean fragment agrees
    // with it. Both are plan §2.2's ruling: capture once, check continuously,
    // and refuse a varying title here rather than mid-playback.
    let mut promotion: Option<PromotionInputs> = None;
    let mut parameter_sets_constant = true;
    let mut hdr10 = fmp4::Hdr10IndexMetadata::default();
    // Whether the copy this describes promised its in-band parameter sets and
    // no fragment has shown one yet.
    let mut awaiting_parameter_sets = retains_parameter_sets;
    let mut buf = vec![0u8; READ_CHUNK];

    loop {
        let read = match src.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) => {
                return IndexOutcome::Failed(Box::new(
                    IndexFailure::new(
                        IndexFailureCode::IndexSourceIo,
                        format!("index pipe read: {error}"),
                        rows.len(),
                    )
                    .transient(matches!(
                        error.kind(),
                        std::io::ErrorKind::Interrupted
                            | std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::WouldBlock
                    )),
                ));
            }
        };
        bytes_read = bytes_read.saturating_add(read as u64);
        reader.push(&buf[..read]);

        loop {
            let unit = match reader.next_unit() {
                Ok(Some(unit)) => unit,
                Ok(None) => break,
                Err(error) => {
                    // Unlike a session, an index has no published playlist to
                    // protect, so there is no point past which a broken stream
                    // becomes something other than "do not index this".
                    return IndexOutcome::Failed(Box::new(IndexFailure::new(
                        IndexFailureCode::IndexOutputMalformed,
                        format!(
                            "lost the fragment stream after {} fragments: {error}",
                            rows.len()
                        ),
                        rows.len(),
                    )));
                }
            };
            match unit {
                Unit::Init(parsed) => {
                    let Some(video) = parsed.video() else {
                        return IndexOutcome::Unsupported(
                            "the index pipe's moov has no video track".into(),
                        );
                    };
                    if video.codec.is_none() || video.nal_length_size == 0 {
                        return IndexOutcome::Unsupported(
                            "the video track carries no hvcC/avcC, so no fragment can be \
                             classified"
                                .into(),
                        );
                    }
                    // A video-only pipe declares exactly one track. Anything
                    // else is ffmpeg adding something of its own — a chapter
                    // `text` track is what it was the first time — and its
                    // bytes would land in every fragment's byte count, which
                    // is the number the landing matcher compares.
                    if let Some(extra) = parsed.tracks.iter().find(|t| t.kind != TrackKind::Video) {
                        return IndexOutcome::Unsupported(format!(
                            "the index pipe declared a non-video track (id {}, kind {:?})",
                            extra.id, extra.kind
                        ));
                    }
                    timescale = video.timescale.max(1);
                    init_sha = hex(Sha256::digest(&parsed.bytes));
                    if let Some(ride) = ride {
                        ride.init(&parsed);
                    }
                    init = Some(parsed);
                }
                Unit::Fragment(fragment) => {
                    let Some(ref init) = init else {
                        return IndexOutcome::Unsupported(
                            "a fragment arrived before the moov".into(),
                        );
                    };
                    let mut fragment = fragment;
                    let unconverted = ride
                        .filter(|ride| (convert || hdr10plus.is_some()) && ride.wants_fragments())
                        .map(|_| fragment.tracks.clone());
                    if fitted {
                        refit_cadence.observe(&fragment, init);
                        match plurx_core::segplan::refit_proof::FittedFragmentProof::observe(
                            &fragment, init,
                        ) {
                            Ok(proof) => refit_proofs.push(proof),
                            Err(reason) => return IndexOutcome::Unsupported(reason),
                        }
                    }
                    if convert {
                        if converter.is_none() {
                            match crate::dvpipe::Converter::for_init(init) {
                                Ok(ready) => {
                                    let ready = if let Some(table) = &refit {
                                        let Some(origin) = refit_origin else {
                                            return IndexOutcome::Unsupported(
                                                "fitted conversion has no exact source packet origin".into());
                                        };
                                        let origin = match origin.resolve(init, &fragment) {
                                            Ok(origin) => origin,
                                            Err(reason) => {
                                                return IndexOutcome::Unsupported(reason);
                                            }
                                        };
                                        resolved_refit_origin = Some(origin);
                                        let Some(video) = init.video() else {
                                            return IndexOutcome::Unsupported(
                                                "fitted conversion has no video track".into(),
                                            );
                                        };
                                        let Some(track) = fragment.track(video.id) else {
                                            return IndexOutcome::Unsupported(
                                                "fitted conversion has no first video packet"
                                                    .into(),
                                            );
                                        };
                                        let Some(sample) = track.samples().next() else {
                                            return IndexOutcome::Unsupported(
                                                "fitted conversion has no first video sample"
                                                    .into(),
                                            );
                                        };
                                        let clock =
                                            plurx_core::transcode::dv_refit_serve::SourceClock {
                                                track_timescale: video.timescale,
                                                track_ticks: i128::from(track.base_decode_time),
                                                source_pts: origin.first_dts,
                                                source_time_base: (
                                                    origin.time_base_num,
                                                    origin.time_base_den,
                                                ),
                                            };
                                        let presentation = i128::from(track.base_decode_time)
                                            + i128::from(sample.cto);
                                        if clock.source_pts(presentation).ok()
                                            != Some(origin.first_pts)
                                        {
                                            return IndexOutcome::Unsupported(
                                                "the source packet PTS disagrees with the first fragment's composition offset".into());
                                        }
                                        match ready.with_refit(Arc::clone(table), clock) {
                                            Ok(ready) => ready,
                                            Err(refused) => {
                                                return IndexOutcome::Unsupported(
                                                    refused.to_string(),
                                                );
                                            }
                                        }
                                    } else {
                                        ready
                                    };
                                    converter = Some(ready);
                                }
                                Err(refused) => {
                                    return IndexOutcome::Unsupported(format!(
                                        "this stream cannot be converted: {refused}"
                                    ));
                                }
                            }
                        }
                        let converter = converter.as_mut().expect("just set");
                        if let Err(refused) = converter.convert(&mut fragment) {
                            return IndexOutcome::Unsupported(format!(
                                "this stream cannot be converted: {refused}"
                            ));
                        }
                    }
                    if let Some(generation) = &hdr10plus {
                        if hdr10plus_clock.is_none() {
                            let Some(origin) = refit_origin else {
                                return IndexOutcome::Unsupported(
                                    "generated HDR10+ has no exact source packet origin".into(),
                                );
                            };
                            let origin = match origin.resolve(init, &fragment) {
                                Ok(origin) => origin,
                                Err(reason) => return IndexOutcome::Unsupported(reason),
                            };
                            if (origin.time_base_num, origin.time_base_den) != generation.time_base
                            {
                                return IndexOutcome::Unsupported(
                                    "the generated HDR10+ scan is in another time base than the source".into(),
                                );
                            }
                            let Some(video) = init.video() else {
                                return IndexOutcome::Unsupported(
                                    "generated HDR10+ has no video track".into(),
                                );
                            };
                            let Some(track) = fragment.track(video.id) else {
                                return IndexOutcome::Unsupported(
                                    "generated HDR10+ has no first video packet".into(),
                                );
                            };
                            hdr10plus_clock =
                                Some(plurx_core::transcode::dv_refit_serve::SourceClock {
                                    track_timescale: video.timescale,
                                    track_ticks: i128::from(track.base_decode_time),
                                    source_pts: origin.first_dts,
                                    source_time_base: (origin.time_base_num, origin.time_base_den),
                                });
                            resolved_refit_origin = Some(origin);
                        }
                        let clock = hdr10plus_clock.expect("just set");
                        if let Err(error) =
                            fmp4::write_st2094_40_fragment(&mut fragment, init, |time| {
                                let pts =
                                    clock.source_pts(time.presentation()).map_err(|error| {
                                        fmp4::Fmp4Error::Unsupported(error.to_string())
                                    })?;
                                Ok(crate::hdr10plus_copy_serving::payload_at(generation, pts))
                            })
                        {
                            return IndexOutcome::Unsupported(format!(
                                "writing generated HDR10+: {error}"
                            ));
                        }
                    }
                    let fragment = fragment;
                    if awaiting_parameter_sets {
                        awaiting_parameter_sets =
                            !fmp4::carries_in_band_parameter_sets(init, &fragment);
                    }
                    let mut row = match IndexRow::from_fragment(&fragment, init) {
                        Ok(row) => row,
                        Err(reason) => return IndexOutcome::Unsupported(reason.into()),
                    };
                    // Fitted rows already retain their own canonical clock proof.
                    if fitted {
                        row.first_cto = None;
                    }
                    covered_ticks = covered_ticks.saturating_add(row.duration);

                    // Only a clean fragment can begin a segment, so only a
                    // clean fragment can ever be a generation's first — which
                    // makes these the only fragments whose promotion inputs
                    // could ever differ from the stored ones.
                    // CLL is a per-sequence maximum, not a decoder parameter.
                    // Scan every sample so even a non-clean fragment contributes
                    // to the immutable title-wide metadata. In-band SEIs stay.
                    if hdr10.observe_fragment(&fragment, init).is_err() {
                        parameter_sets_constant = false;
                    }
                    if row.clean() {
                        let mut here = PromotionInputs::from_fragment(&fragment, init);
                        here.hdr10_sei.clear();
                        match promotion {
                            None => promotion = Some(here),
                            Some(ref canonical) => {
                                if !canonical.matches_later_parameter_sets(&here) {
                                    // A film whose clean starts disagree cannot
                                    // be described by one immutable init. Not a
                                    // failure — a fact, recorded so the title
                                    // keeps the legacy presentation instead of
                                    // being VOD-presented on a promise that
                                    // cannot be kept.
                                    parameter_sets_constant = false;
                                }
                            }
                        }
                    }

                    rows.push(row);
                    if let Some(ride) = ride.filter(|ride| ride.wants_fragments()) {
                        ride.fragment(unconverted, fragment);
                    }
                }
                // ffmpeg's random-access index, written at EOF. Seeing it is
                // the strongest evidence the pass was complete.
                Unit::Trailer => {}
            }
        }
        if let Some(progress) = progress {
            let media_ms = if timescale > 0 {
                covered_ticks
                    .saturating_mul(1_000)
                    .saturating_div(u64::from(timescale))
                    .min(i64::MAX as u64) as i64
            } else {
                0
            };
            progress(bytes_read, media_ms, rows.len());
        }
    }

    if let Some(ride) = ride {
        ride.end();
    }
    if rows.is_empty() {
        return IndexOutcome::Unsupported("the index pipe produced no fragments".into());
    }
    // A clean end is one where everything sent was consumed: ffmpeg wrote its
    // `mfra` trailer, or the pipe closed on a fragment boundary. Bytes left in
    // hand mean the child died mid-write.
    if !reader.saw_trailer() && reader.buffered() != 0 {
        return IndexOutcome::Failed(Box::new(IndexFailure::new(
            IndexFailureCode::IndexOutputMalformed,
            format!("{} bytes left mid-fragment", reader.buffered()),
            rows.len(),
        )));
    }
    if let Some(expectation) = expectation {
        let covered = rows
            .iter()
            .try_fold(0_u64, |total, row| total.checked_add(row.duration));
        let Some(covered) = covered else {
            return IndexOutcome::Failed(Box::new(IndexFailure::new(
                IndexFailureCode::IndexCompletionUnverified,
                "video sample-duration sum overflowed",
                rows.len(),
            )));
        };
        let first_dts = rows.iter().map(|row| row.dts).min().unwrap_or_default();
        let end_dts = rows.iter().try_fold(first_dts, |end, row| {
            row.dts.checked_add(row.duration).map(|here| end.max(here))
        });
        let span = end_dts.and_then(|end| end.checked_sub(first_dts));
        let Some(span) = span else {
            return IndexOutcome::Failed(Box::new(IndexFailure::new(
                IndexFailureCode::IndexCompletionUnverified,
                "video decode timeline could not be normalized safely",
                rows.len(),
            )));
        };
        let tolerance = u64::from(timescale).saturating_mul(2);
        if covered.abs_diff(span) > tolerance {
            return IndexOutcome::Failed(Box::new(IndexFailure::new(
                IndexFailureCode::IndexCompletionUnverified,
                format!(
                    "video sample coverage {covered} ticks differs from normalized decode span {span} ticks"
                ),
                rows.len(),
            )));
        }
        match expectation.coverage(covered, timescale) {
            Ok(CompletionCoverage::Complete) => {}
            Ok(CompletionCoverage::Short) => {
                let mut failure = IndexFailure::new(
                    IndexFailureCode::IndexVideoShortfall,
                    format!(
                        "covered {covered} ticks below the selected-video expectation {}/{} seconds",
                        expectation.duration_num, expectation.duration_den
                    ),
                    rows.len(),
                );
                failure.diagnostic.selected_stream = Some(expectation.stream_index);
                failure.diagnostic.expectation_provenance =
                    Some(expectation.provenance.as_str().to_owned());
                failure.diagnostic.covered_ms = i64::try_from(
                    u128::from(covered)
                        .saturating_mul(1_000)
                        .checked_div(u128::from(timescale.max(1)))
                        .unwrap_or_default(),
                )
                .ok();
                failure.diagnostic.expected_ms = expectation.duration_ms_floor();
                return IndexOutcome::Failed(Box::new(failure));
            }
            Ok(CompletionCoverage::Excess) => {
                let mut failure = IndexFailure::new(
                    IndexFailureCode::IndexCompletionUnverified,
                    format!(
                        "covered {covered} ticks beyond the selected-video packet expectation {}/{} seconds",
                        expectation.duration_num, expectation.duration_den
                    ),
                    rows.len(),
                );
                failure.diagnostic.selected_stream = Some(expectation.stream_index);
                failure.diagnostic.expectation_provenance =
                    Some(expectation.provenance.as_str().to_owned());
                failure.diagnostic.covered_ms = i64::try_from(
                    u128::from(covered)
                        .saturating_mul(1_000)
                        .checked_div(u128::from(timescale.max(1)))
                        .unwrap_or_default(),
                )
                .ok();
                failure.diagnostic.expected_ms = expectation.duration_ms_floor();
                return IndexOutcome::Failed(Box::new(failure));
            }
            Err(reason) => {
                return IndexOutcome::Failed(Box::new(IndexFailure::new(
                    IndexFailureCode::IndexCompletionUnverified,
                    reason,
                    rows.len(),
                )));
            }
        }
    }

    // A converting pass that rewrote nothing is a pass whose file's stored
    // facts are wrong: the row says Profile 7 and the stream carries no RPUs
    // at all. Indexing it as the converted identity would record that lie in
    // the keyspace, and every session looking that identity up would be served
    // segments cut for a stream that was never converted.
    if convert {
        let report = converter.as_ref().map(|c| c.report()).unwrap_or_default();
        if report.rpus == 0 {
            return IndexOutcome::Unsupported(
                "this source is recorded as Dolby Vision Profile 7 but its stream carries no \
                 RPUs to convert"
                    .into(),
            );
        }
        // After the refusal, not before it. The index pass reads every RPU in
        // the file, so its answer is the whole film's rather than one
        // session's opening fragment's — and it is what the conversion costs a
        // viewer, since MEL carries no picture detail of its own while FEL
        // carries real residual detail. A line logged on the failure path
        // would report a default MEL/FEL answer for a pass that read no RPU at
        // all, which is worse than saying nothing: this is what an operator
        // reading a "why does this look softer" report has to go on.
        tracing::info!(
            rpus = report.rpus,
            source_profile = report.source_profile,
            enhancement_layer = ?report.enhancement_layer,
            "indexed a converted stream: {}",
            report.enhancement_layer.reason()
        );
    }
    let mut promotion = promotion.unwrap_or_default();
    promotion.hdr10_sei = hdr10.promotion_nals();
    promotion.indexed_hdr10_metadata = true;
    // The record cannot come out of a fragment: what the muxer wrote describes
    // the source, not the converted stream, which is the whole reason plurx
    // supplies its own. It rides in the stored promotion inputs so the served
    // init this pass validates and the served init a later generation promotes
    // are produced by the same function from the same facts.
    match dolby_vision {
        DolbyVisionPass::Untouched => {}
        DolbyVisionPass::Rewrite(record) => promotion.dolby_vision = Some(*record),
        DolbyVisionPass::Remove => promotion.strip_dolby_vision = true,
    }
    let Some(mut served_init) = init.clone() else {
        return IndexOutcome::Unsupported(
            "the index pipe ended without an init to validate".into(),
        );
    };
    if let Err(error) = fmp4::promote_from(&mut served_init, &promotion) {
        return IndexOutcome::Unsupported(format!(
            "the served init could not be built from this pass's promotion inputs: {error}"
        ));
    }
    if let Err(error) = fmp4::validate_hevc_decoder_configuration(&served_init) {
        return IndexOutcome::Unsupported(format!(
            "validating the HEVC decoder configuration: {error}"
        ));
    }
    // Retention is chosen only for a source whose sets change in band, and a
    // retaining copy skips the configuration proof. FFmpeg 9.1's hvc1 muxer
    // drops the sets of an Annex B source (8.1.3 keeps them), so a stream
    // with none left is that loss: every later picture would decode against
    // the opening definitions.
    if awaiting_parameter_sets {
        return IndexOutcome::Unsupported(
            "the copy dropped the in-band HEVC parameter sets it has to keep".into(),
        );
    }

    let mut built = FragmentIndex::new(timescale, rows, init_sha, identity);
    built.promotion = promotion;
    built.parameter_sets_constant = parameter_sets_constant;
    if fitted {
        built.dv_refit_origin = resolved_refit_origin;
        built.dv_refit_proofs = Some(refit_proofs);
        built.dv_refit_cadence = refit_cadence.finish();
    }
    IndexOutcome::Built(Box::new(built))
}

/// The Dolby Vision configuration record a converted stream must declare.
///
/// Built from the source's stored facts rather than read from the output,
/// because what the output carries is the *source's* record: ffmpeg derives it
/// from its input container rather than from the RPUs (measured,
/// `docs/streaming/PLAYBACK-CAPS-V2-M0.md` §8), and the rewrite that makes the RPUs say
/// 8.1 runs on the far side of that muxer. Left alone, the sample entry would
/// declare Profile 7 over samples that are no longer Profile 7.
///
/// What changes from the source's own record and what does not:
///
/// - **profile becomes 8**, which is what the RPUs now say;
/// - **`el_present` becomes false**, because `filter_units=remove_types=63`
///   dropped the enhancement layer and a record still declaring one tells a
///   decoder to expect a layer that is not in the stream;
/// - **the level is the source's**, unchanged. It bounds resolution and frame
///   rate, neither of which the conversion touches;
/// - **the compatibility id becomes 1**. `ConversionMode::To81` rewrites the
///   RPUs to Profile 8.1, whose base-layer signal is HDR10. Keeping a Profile
///   7 source's compatibility id (Outbreak carried 6) made the init contradict
///   the playlist's `db1p` declaration and Safari rejected the first fragment.
pub(crate) fn converted_dolby_vision_record(
    file: &MediaFile,
) -> Result<plurx_core::fmp4::DolbyVisionRecord, String> {
    let level = file
        .dolby_vision
        .level
        .and_then(|level| u8::try_from(level).ok())
        .ok_or("the source has no stored Dolby Vision level")?;
    // Profile 8.1 is defined by its HDR10-compatible base. This describes the
    // converted output, not the Profile 7 container record ffmpeg copied.
    plurx_core::fmp4::DolbyVisionRecord::new(8, level, false, true, true, 1)
        .map_err(|error| error.to_string())
}

// A copy whose packets go through the Annex B conversion filter (a fitted one,
// or one that promotes its record) cannot count on the hvc1 muxer to keep
// in-band parameter sets: FFmpeg 8.1.3 does, 9.1 drops them. Do not claim a
// retaining identity for either, even with known DTS. A retaining copy skips
// the configuration proof, so nothing later would notice the loss.
fn retained_parameter_set_refusal(video: transcode::CopyVideoOptions) -> Option<&'static str> {
    if !video.retains_hevc_parameter_sets() {
        return None;
    }
    if video.dolby_vision_refit().is_some() {
        return Some("fitted copy cannot preserve the required in-band HEVC parameter sets with the current muxer");
    }
    video.promotes_parameter_sets().then_some(
        "a copy that promotes its HEVC configuration cannot preserve parameter sets that change in band",
    )
}

fn identity_for_transform(
    file: &MediaFile,
    video: transcode::CopyVideoOptions,
    transform: Option<&str>,
) -> SourceIdentity {
    let mut recipe = transcode::indexed_copy_video_args(file, video);
    if matches!(file.video_codec.as_deref(), Some("hevc" | "h265")) {
        // A failed pre-repair P5 index is a terminal persisted refusal.
        // Move only the affected recipe so it can rebuild after upgrading.
        // 2: sources whose parameter sets are only in the header.
        if !video.retains_hevc_parameter_sets()
            && transcode::hevc_copy_tag_for_source(file, video.preserves_dolby_vision()) == "dvh1"
        {
            recipe.push("--plurx-dvh1-completeness=2".into());
        }
        recipe.push(format!(
            "--plurx-hdr10-index={}",
            fmp4::HDR10_INDEX_METADATA_REVISION
        ));
        recipe.push(format!(
            "--plurx-hevc-proof={}",
            plurx_core::hevc_configuration::REVISION
        ));
    }
    if let (true, Some(transform)) = (video.converts_dolby_vision(), transform) {
        recipe.push(format!("--plurx-output-transform={transform}"));
        if let Some(digest) = video.dolby_vision_refit() {
            recipe.push(format!("--plurx-dv-refit-digest={}", hex::encode(digest)));
            // Cadence is immutable index evidence, not a changed curve method.
            // Rebuild only fitted indexes that predate this measurement.
            recipe.push("--plurx-dv-refit-cadence=1".into());
        }
    }
    if let Some(digest) = video.hdr10plus_generated() {
        recipe.push(format!(
            "--plurx-output-transform={HDR10PLUS_GENERATED_TRANSFORM_REVISION}"
        ));
        recipe.push(format!(
            "--plurx-hdr10plus-generated={}",
            hex::encode(digest)
        ));
    }
    SourceIdentity::new(
        file.size.max(0) as u64,
        file.mtime,
        plurx_core::segplan::argv_fingerprint(&recipe),
    )
}

/// The identity a file's index is keyed by, for this build of ffmpeg.
pub fn identity_for(file: &MediaFile, video: transcode::CopyVideoOptions) -> SourceIdentity {
    identity_for_transform(file, video, output_transform_identity(file, video))
}

/// Every copy-video pipeline a real client can ask this file for, in the order
/// they should be built.
///
/// The indexer used to answer one pipeline — the Dolby-Vision-stripped one —
/// for every file, while `vodserve` and `/decision` build a session's identity
/// from the *session's* `preserve_dolby_vision`. A DV-capable client therefore
/// asked for a byte stream nothing had ever indexed, got `vod_index_pending`,
/// and was rescued by the temporary live-HLS recovery path on every play
/// (PLAYBACK-CAPS-V2-PLAN §4.7, edge E1).
///
/// The stripped identity stays **first**. It is what every non-DV client and
/// every non-DV file uses, and what a forced rebuild resolves to, so a library
/// that is fully indexed today does not re-order its work to adopt this.
///
/// Deduplicated by fingerprint rather than by [`transcode::CopyVideoOptions`]
/// equality, so that an option which happens to render to an argv another
/// option already produced costs nothing. Nothing collapses today — even an
/// ffmpeg with no `dovi_rpu` filter still tags the two differently — but the
/// index keyspace is what a session looks itself up in, and a duplicate there
/// is a whole redundant pass over a 60 GB remux.
///
/// Profile 5 is deliberately in the set even though it has no HDR10 base to
/// strip to. [`plurx_core::playback::decide`] never routes it to a stripping
/// copy, but `decide_forced` with `Force::Original` does, and that copy is
/// indexed today — dropping it would regress a path that works.
///
/// **The Profile 7 → 8.1 conversion is the third identity**, and it is here
/// for the same reason the preserved one is: a converting session builds its
/// identity from its own `CopyVideoOptions`, so an index built only for the
/// other two would leave it looking up something nothing built. It is added
/// only when the *file* could convert — Profile 7 over an HDR10 base — because
/// which clients convert is a per-session question and an index is per-file.
///
/// `convert` is the node's answer, not the file's: an operator who turned the
/// conversion off (`PLURX_DV_CONVERT=0`) has no converting sessions to serve,
/// and indexing for them would spend a third full pass over every Profile 7
/// remux in the library on a stream nothing can ask for.
pub fn video_identities(
    file: &MediaFile,
    probe_json: Option<&str>,
    have_dovi: bool,
    convert: bool,
) -> Vec<transcode::CopyVideoOptions> {
    video_identities_with_refit(file, probe_json, have_dovi, convert, None)
}

/// Include a fitted copy alongside the historical v1 identity when an
/// enabled platform may request it. The old variant remains byte-identical.
pub fn video_identities_with_refit(
    file: &MediaFile,
    probe_json: Option<&str>,
    have_dovi: bool,
    convert: bool,
    refit_digest: Option<[u8; 32]>,
) -> Vec<transcode::CopyVideoOptions> {
    video_identities_with_transforms(file, probe_json, have_dovi, convert, refit_digest, None)
}

/// [`video_identities_with_refit`], plus a stripped copy carrying the
/// generated HDR10+ scan named by `hdr10plus_digest`
/// (`crate::hdr10plus_copy_serving`), beside the plain strip copy, which
/// stays byte-identical.
pub fn video_identities_with_transforms(
    file: &MediaFile,
    probe_json: Option<&str>,
    have_dovi: bool,
    convert: bool,
    refit_digest: Option<[u8; 32]>,
    hdr10plus_digest: Option<[u8; 32]>,
) -> Vec<transcode::CopyVideoOptions> {
    let preserve_choices: &[bool] = if plurx_core::playback::is_dolby_vision(file) {
        &[false, true]
    } else {
        &[false]
    };
    let mut identities = Vec::with_capacity(preserve_choices.len() + 1);
    let mut seen = std::collections::HashSet::new();
    for preserve in preserve_choices {
        let video = transcode::CopyVideoOptions::from_probe(file, probe_json, have_dovi, *preserve);
        if seen.insert(identity_for(file, video).argv_fingerprint) {
            identities.push(video);
        }
    }
    if convert && plurx_core::playback::file_can_convert_to_p81(file) {
        let video = transcode::CopyVideoOptions::from_probe(file, probe_json, have_dovi, true)
            .with_dolby_vision_conversion(true);
        if seen.insert(identity_for(file, video).argv_fingerprint) {
            identities.push(video);
        }
        if let Some(digest) = refit_digest {
            let fitted = video.with_dolby_vision_refit(Some(digest));
            if seen.insert(identity_for(file, fitted).argv_fingerprint) {
                identities.push(fitted);
            }
        }
    }
    if let Some(digest) = hdr10plus_digest.filter(|_| crate::hdr10plus_copy_serving::eligible(file))
    {
        let carrying = transcode::CopyVideoOptions::from_probe(file, probe_json, have_dovi, false)
            .with_hdr10plus_generated(Some(digest));
        if carrying.hdr10plus_generated().is_some()
            && seen.insert(identity_for(file, carrying).argv_fingerprint)
        {
            identities.push(carrying);
        }
    }
    identities
}

/// Every copy-video identity this node would build for a file, paired with the
/// argv fingerprint that names it.
pub async fn fragment_index_video_identity_options(
    store: &dyn Store,
    file: &MediaFile,
    have_dovi: bool,
    convert: bool,
) -> Result<Vec<(transcode::CopyVideoOptions, String)>, StoreError> {
    let probe_json = store.get_file_probe_json(file.id).await?;
    let refit = crate::dv_refit_serving::index_digest(store, file, convert)
        .await
        .map_err(StoreError::Task)?;
    let hdr10plus = crate::hdr10plus_copy_serving::index_digest(store, file)
        .await
        .map_err(StoreError::Task)?;
    Ok(video_identities_with_transforms(
        file,
        probe_json.as_deref(),
        have_dovi,
        convert,
        refit,
        hdr10plus,
    )
    .into_iter()
    .map(|video| {
        let fingerprint = identity_for(file, video).argv_fingerprint;
        (video, fingerprint)
    })
    .collect())
}

/// Every copy-video identity any node may build for `file`, over every Dolby
/// Vision capability, without repeats: which node asks must not decide which
/// identities count. The file's facts are read once for all of them.
pub async fn video_identity_options_any_node(
    store: &dyn Store,
    file: &MediaFile,
) -> Result<Vec<(transcode::CopyVideoOptions, String)>, StoreError> {
    let probe_json = store.get_file_probe_json(file.id).await?;
    // Read as a converting node: the enumeration drops it for the others.
    let refit = crate::dv_refit_serving::index_digest(store, file, true)
        .await
        .map_err(StoreError::Task)?;
    let hdr10plus = crate::hdr10plus_copy_serving::index_digest(store, file)
        .await
        .map_err(StoreError::Task)?;
    let mut all: Vec<(transcode::CopyVideoOptions, String)> = Vec::new();
    for (have_dovi, convert) in [(false, false), (true, false), (false, true), (true, true)] {
        for video in video_identities_with_transforms(
            file,
            probe_json.as_deref(),
            have_dovi,
            convert,
            refit,
            hdr10plus,
        ) {
            let fingerprint = identity_for(file, video).argv_fingerprint;
            if !all.iter().any(|(_, known)| *known == fingerprint) {
                all.push((video, fingerprint));
            }
        }
    }
    Ok(all)
}

/// What this pass must do about the muxer's Dolby Vision record.
///
/// A free function, not three lines inside the pipe builder, because the pipe
/// builder spawns ffmpeg and cannot be driven from a test — and this choice is
/// the whole of the fix on both sides of it. Left inline, deleting it changes
/// no test.
fn dolby_vision_pass_for(
    file: &MediaFile,
    video: transcode::CopyVideoOptions,
) -> Result<DolbyVisionPass, String> {
    if video.converts_dolby_vision() {
        // A converting pass produces a stream whose sample entry declares the
        // *source's* record: ffmpeg copies it from the input container, and
        // the rewrite that makes the RPUs say 8.1 runs after that muxer. So
        // plurx builds the right one from the source's own stored facts.
        return converted_dolby_vision_record(file)
            .map(|record| DolbyVisionPass::Rewrite(Box::new(record)))
            .map_err(|reason| {
                format!(
                    "a converting index needs a Dolby Vision record and this file cannot \
                     describe one: {reason}"
                )
            });
    }
    if video.leaves_a_stale_dolby_vision_record(file) {
        // The mirror image, and it lands here for the same reason: what the
        // muxer wrote describes the source, not the stream this pass produces.
        // `filter_units` took the RPU and enhancement-layer NAL units out by
        // type, and the DOVI side data ffmpeg copied from the source container
        // is not a NAL unit, so the output declares Profile 7 with an
        // enhancement layer over a stream carrying neither. Chrome ignores it;
        // VideoToolbox believes it, and Safari answers 4K10 HEVC so labelled
        // with a software decode on hardware that has a block for it.
        return Ok(DolbyVisionPass::Remove);
    }
    Ok(DolbyVisionPass::Untouched)
}

/// One index pass's whole recipe: the argv ffmpeg receives, and what plurx
/// must do afterwards to the Dolby Vision record that argv leaves behind.
///
/// A struct rather than two values threaded side by side, and that is the
/// point. The argv and the record answer are one decision read off one
/// `CopyVideoOptions`; carried separately, a caller can build the argv and
/// drop the answer, and the result is a pass whose bytes and whose served init
/// describe different streams — with nothing to notice, because each half is
/// individually correct. The only way to get the argv is to get both.
struct IndexPass {
    args: Vec<String>,
    /// Every identity this pass writes, in argv order: `outputs[0]` on stdout,
    /// `outputs[i]` on inherited fd `3 + i`
    /// ([`transcode::copy_index_shared_args_with_input`]). One read of the
    /// source, one index per output.
    outputs: Vec<IndexOutput>,
    /// Whether the child also writes the HEVC source tap, the packets the
    /// decoder-configuration proof reads: one more output of the same child,
    /// after every other one, so the pass still reads the source once. Its
    /// argv is not in `args`: [`with_source_tap`] appends it at the spawn,
    /// when its [`crate::producer_spawn::ExtraOutput`] names it.
    source_tap: bool,
    expectation: VideoCompletionExpectation,
    refit_origin: Option<RefitPacketOrigin>,
    /// The PGS tracks this pass also keeps, and the stage it keeps them in.
    /// Its argv is already at the end of `args`; the plan rides with the pass
    /// so the verdict and the stage's removal belong to the same owner.
    ride_along: Option<RideAlongPlan>,
    #[cfg(unix)]
    copy_ride: Option<crate::copy_ride_along::CopyRidePlan>,
}

#[cfg(unix)]
impl IndexPass {
    fn copy_ride_args(
        &self,
        file: &MediaFile,
        plan: &crate::copy_ride_along::CopyRidePlan,
    ) -> Vec<String> {
        let mut args = self.args.clone();
        // Append after the complete index and subtitle outputs. The source
        // tap follows at the spawn.
        args.extend(plan.args(file));
        args
    }
}

/// The content-analysis pass also yields the title's Dolby Vision aggregate.
/// While the pass reads the file for its index, the complete-title scanner
/// reads the same held source in its ordinary standalone mode: the same
/// unfiltered access units, the same checks, the same aggregate as the
/// `dv_title_scan` job, which never has to read the file again. The two read
/// the same pages in step, so the page cache serves the slower one and the
/// file is read once from storage in practice.
///
/// The scan can only ever add an answer. It never touches the pass's argv,
/// descriptors or exit status; it is kept only when the pass's lead output
/// built, and killed otherwise.
#[cfg(target_os = "linux")]
#[derive(Clone)]
pub(crate) struct DvTitleRide {
    tools: Arc<crate::vodencode::dv_runtime::ToolSet>,
    stream_index: u32,
}

/// The companion scan's task. Ordinary pass completion and cancellation join
/// this owner before returning source custody. Drop requests cancellation;
/// a dropped waiter alone never proves that the child or its reads settled.
#[cfg(target_os = "linux")]
struct DvTitleScan {
    task: tokio::task::JoinHandle<Result<plurx_core::process::bounded::Output, String>>,
    cancel: tokio_util::sync::CancellationToken,
}

#[cfg(target_os = "linux")]
impl Drop for DvTitleScan {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// A complete-title aggregate the pass's companion scan produced, not yet
/// published. The caller publishes it after its own freshness checks.
#[derive(Debug)]
pub struct PendingDvTitle {
    pub scanner_digest: String,
    pub stats: plurx_core::scan::dv_title::DvTitleStats,
}

#[cfg(target_os = "linux")]
impl DvTitleRide {
    /// A title the scanner covers, on a node with the processing bundle.
    async fn for_file(file: &MediaFile, stream_index: u32) -> Option<Self> {
        let facts = &file.dolby_vision;
        if !matches!(file.video_codec.as_deref(), Some("hevc"))
            || !matches!(facts.profile, Some(5 | 7 | 8))
            || facts.rpu_present != Some(true)
        {
            return None;
        }
        match crate::vodencode::dv_runtime::ToolSet::capture().await {
            Ok(Some(tools)) => Some(Self {
                tools,
                stream_index,
            }),
            Ok(None) => None,
            Err(error) => {
                tracing::debug!(file_id = file.id, %error, "title scanner unavailable to the index pass");
                None
            }
        }
    }

    /// Start the scanner from the pass's held source capability. A budgeted
    /// scan reads exclusively through the shared source service bridge. The
    /// caller retains and joins this task through scanner and read cleanup.
    #[cfg(target_os = "linux")]
    fn spawn(
        &self,
        source: &std::fs::File,
        runtime_cache: &Path,
        wall_time: Duration,
        cancel: Option<&tokio_util::sync::CancellationToken>,
    ) -> Option<DvTitleScan> {
        let held = match source.try_clone() {
            Ok(held) => held,
            Err(error) => {
                tracing::info!(%error, "no descriptor for the index pass's title scan");
                return None;
            }
        };
        let cancel = cancel
            .cloned()
            .or_else(plurx_core::process::bounded::cancellation)
            .unwrap_or_default()
            .child_token();
        let source_budget = crate::background_jobs::source_budget();
        if source_budget.is_none() {
            return Some(DvTitleScanInput::spawn(
                held,
                self.tools.scanner.clone(),
                self.stream_index.to_string(),
                wall_time,
                cancel,
            ));
        }
        let keeper = plurx_core::process::bounded::original_keeper();
        let scanner = self.tools.scanner.clone();
        let runtime_cache = runtime_cache.to_owned();
        let index = self.stream_index.to_string();
        let pause = plurx_core::process::bounded::source_pause_controller();
        let worker_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            let work = async move {
                let input = match crate::background_jobs::source_budget() {
                    Some(budget) => Some(
                        crate::source_input::SourceInput::open_background_held(
                            crate::fragment_index_cluster::SourceFence::clone_current_held(&held)?,
                            "application/octet-stream",
                            budget,
                        )
                        .await?,
                    ),
                    None => None,
                };
                let output = crate::source_probe::launch_scanner(
                    &scanner,
                    &index,
                    &held,
                    input.as_ref(),
                    &runtime_cache,
                    wall_time,
                    plurx_core::process::ChildWork::background(
                        "complete-title Dolby Vision scan (content-analysis pass)",
                    ),
                )
                .await
                .map_err(|error| error.to_string());
                if let Some(input) = input {
                    input
                        .close_and_wait()
                        .await
                        .map_err(|error| format!("joining companion source input: {error}"))?;
                }
                drop(held);
                output
            };
            let work = plurx_core::process::bounded::cancellable(worker_cancel, work);
            let work = async move {
                match source_budget {
                    Some(budget) => crate::background_jobs::budgeted(budget, work).await,
                    None => work.await,
                }
            };
            let paced = async move {
                match pause {
                    Some(pause) => plurx_core::process::bounded::pausable(pause, work).await,
                    None => work.await,
                }
            };
            match keeper {
                Some(keeper) => {
                    plurx_core::process::bounded::with_original_work_keeper(keeper, paced).await
                }
                None => paced.await,
            }
        });
        Some(DvTitleScan { task, cancel })
    }

    /// The scan's aggregate when the pass's lead output built; anything else
    /// keeps nothing, and the title's own job reads the file itself.
    async fn finish(
        &self,
        file_id: i64,
        mut task: DvTitleScan,
        lead_built: bool,
        wait: Duration,
    ) -> Option<PendingDvTitle> {
        if !lead_built {
            task.cancel.cancel();
            let _ = (&mut task.task).await;
            return None;
        }
        let refused = |reason: String| {
            tracing::info!(file_id, %reason, "the index pass kept no Dolby Vision title aggregate");
            None
        };
        let output = match tokio::time::timeout(wait, &mut task.task).await {
            Ok(Ok(Ok(output))) => output,
            Ok(Ok(Err(error))) => return refused(format!("scanner did not run: {error}")),
            Ok(Err(error)) => return refused(format!("scanner task failed: {error}")),
            Err(_) => {
                task.cancel.cancel();
                let _ = (&mut task.task).await;
                return refused("scanner did not finish within the pass budget".to_owned());
            }
        };
        dv_title_aggregate(&output, self.tools.is_current().await)
            .map(|stats| PendingDvTitle {
                scanner_digest: self.tools.title_scanner_digest(),
                stats,
            })
            .map_err(refused)
            .ok()
    }
}

// Field order closes the original held descriptor before releasing its
// original admission, including when the spawned future was never polled.
#[cfg(target_os = "linux")]
struct DvTitleScanInput {
    held: std::fs::File,
    scanner: std::path::PathBuf,
    index: String,
    cancel: tokio_util::sync::CancellationToken,
    keeper: Option<Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper>>,
    pause: Option<plurx_core::process::bounded::SourcePauseController>,
}

#[cfg(target_os = "linux")]
impl DvTitleScanInput {
    fn spawn(
        held: std::fs::File,
        scanner: std::path::PathBuf,
        index: String,
        wall_time: Duration,
        cancel: tokio_util::sync::CancellationToken,
    ) -> DvTitleScan {
        let input = Self {
            held,
            scanner,
            index,
            cancel: cancel.clone(),
            keeper: plurx_core::process::bounded::original_keeper(),
            pause: plurx_core::process::bounded::source_pause_controller(),
        };
        let task = tokio::spawn(async move { input.run(wall_time).await });
        DvTitleScan { task, cancel }
    }

    async fn run(
        self,
        wall_time: Duration,
    ) -> Result<plurx_core::process::bounded::Output, String> {
        use plurx_core::process::bounded;
        use std::os::fd::AsRawFd;
        let keeper = self.keeper.clone();
        let cancel = self.cancel.clone();
        let pause = self.pause.clone();
        let work = async move {
            let mut command = tokio::process::Command::new(&self.scanner);
            command.args(["/proc/self/fd/3", &self.index]);
            crate::ffmpeg::inherit_raw_file_descriptors_with_cwd(
                &mut command,
                &[(self.held.as_raw_fd(), 3)],
                None,
            );
            let output = bounded::output_command_clean_env(
                &mut command,
                wall_time,
                64 * 1024,
                plurx_core::process::ChildWork::background(
                    "complete-title Dolby Vision scan (content-analysis pass)",
                ),
            )
            .await
            .map_err(|error| error.to_string());
            drop(self); // Keep the whole input, not independently captured fields.
            output
        };
        let work = bounded::cancellable(cancel, work);
        let work = async {
            match pause {
                Some(pause) => bounded::pausable(pause, work).await,
                None => work.await,
            }
        };
        match keeper {
            Some(keeper) => bounded::with_original_work_keeper(keeper, work).await,
            None => work.await,
        }
    }
}

/// Judge the companion scan's output exactly as the title job judges its own.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn dv_title_aggregate(
    output: &plurx_core::process::bounded::Output,
    scanner_current: bool,
) -> Result<plurx_core::scan::dv_title::DvTitleStats, String> {
    use plurx_core::scan::dv_title::{DvTitleStats, TitleEligibility};
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("scanner refused: {}", stderr.trim()));
    }
    if !scanner_current {
        return Err("the installed scanner changed during the pass".to_owned());
    }
    let stats: DvTitleStats = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("scanner aggregate: {error}"))?;
    if !stats.complete || stats.eligibility() == TitleEligibility::InvalidAggregate {
        return Err("incomplete or inconsistent aggregate".to_owned());
    }
    Ok(stats)
}

/// One identity's half of an index pass: what to do about the Dolby Vision
/// record its muxer leaves behind, and the options both that answer and the
/// argv block were derived from — carried so the index key is derived from
/// them too. Passed separately, a caller could hand the runner a recipe built
/// from one set of options and an identity computed from another — the rows
/// would be byte counts for one stream filed under another's key, which is
/// the same class of mismatch as the argv and the record answer disagreeing.
struct IndexOutput {
    video: transcode::CopyVideoOptions,
    refit_origin: Option<RefitPacketOrigin>,
    dolby_vision: DolbyVisionPass,
    refit: Option<Arc<plurx_core::transcode::dv_refit_serve::ServedCurveTable>>,
    hdr10plus: Option<Arc<plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration>>,
}

impl IndexOutput {
    fn new(file: &MediaFile, video: transcode::CopyVideoOptions) -> Result<Self, String> {
        Ok(Self {
            video,
            refit_origin: None,
            dolby_vision: dolby_vision_pass_for(file, video)?,
            refit: None,
            hdr10plus: None,
        })
    }
}

/// How long a built pass waits for its companion title scan beyond the pass
/// budget. The scan reads what the pass just read, from the page cache.
#[cfg(target_os = "linux")]
const DV_TITLE_SCAN_GRACE: Duration = Duration::from_secs(10 * 60);

/// The most identities one pass writes: stripped, preserved, converted,
/// fitted, and the stripped copy carrying generated HDR10+. The bound keeps
/// the child's fd plumbing fixed-size (outputs past the first take fds 4–7).
const MAX_PASS_OUTPUTS: usize = 5;

fn index_pass(
    file: &MediaFile,
    video: transcode::CopyVideoOptions,
    input: Option<&str>,
    expectation: VideoCompletionExpectation,
    ride_along: Option<RideAlongPlan>,
) -> Result<IndexPass, String> {
    Ok(shared_index_pass(
        file,
        vec![IndexOutput::new(file, video)?],
        input,
        expectation,
        ride_along,
    ))
}

fn shared_index_pass(
    file: &MediaFile,
    outputs: Vec<IndexOutput>,
    input: Option<&str>,
    expectation: VideoCompletionExpectation,
    ride_along: Option<RideAlongPlan>,
) -> IndexPass {
    let videos = outputs
        .iter()
        .map(|output| output.video)
        .collect::<Vec<_>>();
    let args =
        crate::subtitle_ride_along::shared_index_argv(file, &videos, input, ride_along.as_ref());
    // The tap's output is made with the child, so its argv is appended then
    // ([`with_source_tap`]).
    let source_tap = matches!(file.video_codec.as_deref(), Some("hevc" | "h265"));
    IndexPass {
        args,
        outputs,
        source_tap,
        expectation,
        refit_origin: None,
        ride_along,
        #[cfg(unix)]
        copy_ride: None,
    }
}

/// What an index build produced: the index outcome, exactly as it always
/// was, and — only when the index was built and the pass rode along — the
/// PGS tracks it wrote, not yet judged. The caller judges them after its own
/// cancellation race and freshness checks, then publishes.
#[derive(Debug)]
pub struct IndexBuild {
    pub outcome: IndexOutcome,
    pub ride_along: Option<PendingRideAlong>,
    pub copy_ride: Option<crate::copy_analysis::PendingCopyRide>,
    /// The Dolby Vision title aggregate the pass's companion scan read, on
    /// the pass's first built output.
    pub dv_title: Option<PendingDvTitle>,
    /// Whether the held source was still the object the pass read when the
    /// pass ended, as far as this function could tell: [`build_shared_fenced`]
    /// reads its fence; the attested paths leave it to their caller, who
    /// holds the observation, and say `true`.
    pub(crate) source_unchanged: bool,
}

impl IndexBuild {
    fn plain(outcome: IndexOutcome) -> Self {
        Self {
            outcome,
            ride_along: None,
            copy_ride: None,
            dv_title: None,
            source_unchanged: true,
        }
    }
}

/// What the held-fd probe established before the pass: the completion
/// expectation, and the file's PGS tracks as subtitle ordinals.
struct ProbedSource {
    expectation: VideoCompletionExpectation,
    subtitle_tracks: Vec<crate::subtitle_ride_along::ProbedTrack>,
    #[cfg(unix)]
    copy_clock: Option<crate::copy_ride_along::ProbedCopyClock>,
    dv_refit_origin: Option<RefitPacketOrigin>,
}

async fn probe_completion_expectation(
    source: &std::fs::File,
    source_object_version: &str,
    budget: Duration,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    need_refit_origin: bool,
) -> Result<(ProbedSource, Instant), IndexFailure> {
    let started = Instant::now();
    match probe_completion_expectation_inner(
        source,
        source_object_version,
        budget,
        started,
        cancel,
        need_refit_origin,
    )
    .await
    {
        Ok(probed) => Ok((probed, started)),
        Err(mut failure) => {
            failure.diagnostic.elapsed_ms =
                Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
            failure.diagnostic.budget_ms =
                Some(u64::try_from(budget.as_millis()).unwrap_or(u64::MAX));
            Err(failure)
        }
    }
}

async fn probe_completion_expectation_inner(
    source: &std::fs::File,
    source_object_version: &str,
    budget: Duration,
    started: Instant,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    need_refit_origin: bool,
) -> Result<ProbedSource, IndexFailure> {
    let mut view = source;
    view.seek(SeekFrom::Start(0)).map_err(|error| {
        IndexFailure::new(
            IndexFailureCode::IndexSourceIo,
            format!("positioning held source before metadata probe: {error}"),
            0,
        )
        .transient(matches!(
            error.kind(),
            std::io::ErrorKind::Interrupted
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::WouldBlock
        ))
    })?;
    let result = crate::ffmpeg::held_source_index_probe_json(
        source,
        budget.saturating_sub(started.elapsed()),
        cancel,
    )
    .await;
    let reset = view.seek(SeekFrom::Start(0));
    if let Err(error) = reset {
        return Err(IndexFailure::new(
            IndexFailureCode::IndexSourceIo,
            format!("resetting held source after metadata probe: {error}"),
            0,
        )
        .transient(matches!(
            error.kind(),
            std::io::ErrorKind::Interrupted
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::WouldBlock
        )));
    }
    let raw = result.map_err(metadata_probe_failure)?;
    // The ride-along's ordinals come from this document — the probe of the
    // very descriptor the pass reads — and never from scan-time facts.
    let subtitle_tracks = crate::subtitle_ride_along::eligible_tracks_from_probe(&raw);
    let expectation = match completion_expectation_from_probe(&raw, source_object_version) {
        Ok(expectation) => Ok(expectation),
        Err(CompletionExpectationError::Unsupported(reason)) => {
            Err(IndexFailure::new(IndexFailureCode::Unsupported, reason, 0))
        }
        Err(CompletionExpectationError::Unverified(metadata_reason)) => {
            let context =
                packet_probe_context_from_metadata(&raw).map_err(|error| match error {
                    CompletionExpectationError::Unsupported(reason) => {
                        IndexFailure::new(IndexFailureCode::Unsupported, reason, 0)
                    }
                    CompletionExpectationError::Unverified(reason) => IndexFailure::new(
                        IndexFailureCode::IndexCompletionUnverified,
                        format!("{metadata_reason}; {reason}"),
                        0,
                    ),
                })?;
            let bounds = held_source_video_packet_bounds(
                source,
                context,
                budget.saturating_sub(started.elapsed()),
            )
            .await?;
            bounds
                .expectation(context, source_object_version)
                .map_err(|error| {
                    let (CompletionExpectationError::Unverified(reason)
                    | CompletionExpectationError::Unsupported(reason)) = error;
                    let mut failure = IndexFailure::new(
                        IndexFailureCode::IndexCompletionUnverified,
                        format!("{metadata_reason}; {reason}"),
                        0,
                    );
                    failure.diagnostic.selected_stream = Some(context.stream_index);
                    failure.diagnostic.output_bytes = Some(bounds.output_bytes);
                    failure
                })
        }
    }?;
    let dv_refit_origin = if need_refit_origin {
        let context = packet_probe_context_from_metadata(&raw).map_err(|error| {
            IndexFailure::new(
                IndexFailureCode::IndexCompletionUnverified,
                format!("F+ source packet time base: {error:?}"),
                0,
            )
        })?;
        let first = packet_probe_attempt(
            source,
            crate::ffmpeg::HeldPacketProbeRequest {
                stream_index: context.stream_index,
                start_seconds: None,
                packet_limit: Some(1),
            },
            budget.saturating_sub(started.elapsed()),
        )
        .await
        .map_err(|error| {
            IndexFailure::new(
                IndexFailureCode::IndexCompletionUnverified,
                format!("F+ source packet origin: {}", error.reason()),
                0,
            )
        })?;
        let document = packet_document(&first).map_err(|error| {
            IndexFailure::new(
                IndexFailureCode::IndexCompletionUnverified,
                format!("F+ source packet origin: {error:?}"),
                0,
            )
        })?;
        let packet = document
            .get("packets")
            .and_then(serde_json::Value::as_array)
            .and_then(|packets| packets.first())
            .ok_or_else(|| {
                IndexFailure::new(
                    IndexFailureCode::IndexCompletionUnverified,
                    "F+ source packet origin is missing",
                    0,
                )
            })?;
        let first_dts = packet_integer(packet.get("dts")).and_then(|n| i64::try_from(n).ok());
        let first_pts = packet_integer(packet.get("pts")).and_then(|n| i64::try_from(n).ok());
        let (Some(first_pts), Ok(time_base_num), Ok(time_base_den)) = (
            first_pts,
            u32::try_from(context.time_base.0),
            u32::try_from(context.time_base.1),
        ) else {
            return Err(IndexFailure::new(
                IndexFailureCode::IndexCompletionUnverified,
                "F+ source packet clock is unrepresentable",
                0,
            ));
        };
        Some(RefitPacketOrigin {
            first_dts,
            first_pts,
            time_base_num,
            time_base_den,
            first_sample_sha256: None,
        })
    } else {
        None
    };
    Ok(ProbedSource {
        expectation,
        subtitle_tracks,
        #[cfg(unix)]
        copy_clock: crate::copy_ride_along::ProbedCopyClock::from_probe(&raw),
        dv_refit_origin,
    })
}

trait SourceIndexHooks: std::any::Any + Send + Sync {
    fn before_spawn(&self) -> crate::seam_hooks::HookFuture<'_>;
    fn after_spawn(&self, pid: u32) -> crate::seam_hooks::HookFuture<'_>;
    fn before_reap_retry(&self) -> crate::seam_hooks::HookFuture<'_>;
    fn inject_wait_failure(&self) -> bool;
    #[cfg(any(test, feature = "test-support"))]
    fn as_any(&self) -> &dyn std::any::Any;
}
struct NoSourceIndexHooks;
impl SourceIndexHooks for NoSourceIndexHooks {
    fn before_spawn(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    fn after_spawn(&self, _: u32) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    fn before_reap_retry(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    fn inject_wait_failure(&self) -> bool {
        false
    }
    #[cfg(any(test, feature = "test-support"))]
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
static NO_SOURCE_INDEX_HOOKS: NoSourceIndexHooks = NoSourceIndexHooks;
/// Per actual manager, with identical no-op hook fields/awaits in production.
pub struct SourceIndexHookOwner {
    slot: crate::seam_hooks::HookSlot<dyn SourceIndexHooks>,
}
impl Default for SourceIndexHookOwner {
    fn default() -> Self {
        Self {
            slot: crate::seam_hooks::HookSlot::new(&NO_SOURCE_INDEX_HOOKS),
        }
    }
}
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
struct PausingSourceIndexHooks {
    before: crate::seam_hooks::PauseSlot,
    after: crate::seam_hooks::PauseSlot,
    retry: crate::seam_hooks::PauseSlot,
    failed_wait: std::sync::atomic::AtomicBool,
    spawned_pid: std::sync::atomic::AtomicU32,
    #[cfg(all(any(test, feature = "test-support"), unix))]
    closed_parents: std::sync::atomic::AtomicUsize,
    #[cfg(all(any(test, feature = "test-support"), unix))]
    open_parent_at_settlement: std::sync::atomic::AtomicBool,
}
#[cfg(any(test, feature = "test-support"))]
impl SourceIndexHooks for PausingSourceIndexHooks {
    fn before_spawn(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.before.hold()
    }
    fn after_spawn(&self, pid: u32) -> crate::seam_hooks::HookFuture<'_> {
        self.spawned_pid
            .store(pid, std::sync::atomic::Ordering::Release);
        self.after.hold()
    }
    fn before_reap_retry(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.retry.hold()
    }
    fn inject_wait_failure(&self) -> bool {
        self.failed_wait
            .swap(false, std::sync::atomic::Ordering::AcqRel)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
impl SourceIndexHookOwner {
    fn record_parent_closed(&self, _closed: bool) {
        #[cfg(all(any(test, feature = "test-support"), unix))]
        {
            let hooks = self.test_hooks();
            hooks
                .open_parent_at_settlement
                .fetch_or(!_closed, std::sync::atomic::Ordering::Release);
            hooks
                .closed_parents
                .fetch_add(1, std::sync::atomic::Ordering::Release);
        }
    }
    #[cfg(all(any(test, feature = "test-support"), unix))]
    pub fn assert_closed_parent_settlements(&self) {
        let hooks = self.test_hooks();
        assert!(
            hooks
                .closed_parents
                .load(std::sync::atomic::Ordering::Acquire)
                > 0
        );
        assert!(!hooks
            .open_parent_at_settlement
            .load(std::sync::atomic::Ordering::Acquire));
    }
}
#[cfg(any(test, feature = "test-support"))]
impl SourceIndexHookOwner {
    fn test_hooks(&self) -> &PausingSourceIndexHooks {
        self.slot
            .get_or_install(|| Box::new(PausingSourceIndexHooks::default()))
            .as_any()
            .downcast_ref()
            .expect("Source index test hooks")
    }
    pub fn pause_before_spawn(&self) -> Arc<crate::seam_hooks::AsyncPause> {
        self.test_hooks().before.arm("source_index_before_spawn")
    }
    pub fn pause_after_spawn(&self) -> Arc<crate::seam_hooks::AsyncPause> {
        self.test_hooks().after.arm("source_index_after_spawn")
    }
    pub(crate) fn pause_after_spawn_for(
        &self,
        bound: std::time::Duration,
    ) -> Arc<crate::seam_hooks::AsyncPause> {
        self.test_hooks()
            .after
            .arm_for("source_index_after_spawn", bound)
    }
    pub fn pause_after_wait_failure(&self) -> Arc<crate::seam_hooks::AsyncPause> {
        self.test_hooks()
            .failed_wait
            .store(true, std::sync::atomic::Ordering::Release);
        self.test_hooks().retry.arm("source_index_reap_retry")
    }
    pub fn spawned_pid(&self) -> u32 {
        self.test_hooks()
            .spawned_pid
            .load(std::sync::atomic::Ordering::Acquire)
    }
}
struct SourceIndexExecution<'a> {
    authority: &'a plurx_core::sharing_source_sessions::SourceSessionWriteAuthority,
    store: &'a dyn plurx_core::store::Store,
    source: &'a crate::fragment_index_cluster::SourceFence,
    deadline: Instant,
    hooks: &'a SourceIndexHookOwner,
}

/// Private admitted scan ownership; retained by the Source viewer actor until
/// the actual child and pipe tasks have settled. No wire constructor.
pub(crate) struct SourceIndexOperation {
    assignment: plurx_core::sharing_source_sessions::SourceDispatchAssignment,
    state: Arc<SourceIndexState>,
    cancel: tokio_util::sync::CancellationToken,
}
/// Minted only after this actual scan's child and pipe tasks have settled.
/// It is neither route authority nor a general capacity-release capability.
pub(crate) struct SourceIndexSettlement {
    assignment: plurx_core::sharing_source_sessions::SourceDispatchAssignment,
}
impl SourceIndexSettlement {
    pub(crate) fn matches(
        &self,
        assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
    ) -> bool {
        self.assignment.same_identity(assignment)
    }
}
struct SourceIndexState {
    permit: std::sync::Mutex<Option<crate::vodencode::EncodePermit>>,
    result: std::sync::Mutex<Option<IndexBuild>>,
    settled: std::sync::atomic::AtomicBool,
    changed: tokio::sync::Notify,
}
impl SourceIndexOperation {
    pub(crate) fn cancel(&self) {
        self.cancel.cancel();
    }
    pub(crate) async fn settle(&self) -> SourceIndexSettlement {
        loop {
            let notified = self.state.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self
                .state
                .settled
                .load(std::sync::atomic::Ordering::Acquire)
            {
                return SourceIndexSettlement {
                    assignment: self.assignment.clone(),
                };
            }
            notified.await;
        }
    }
    pub(crate) async fn outcome(&self) -> Result<IndexBuild, String> {
        let _receipt = self.settle().await;
        self.state
            .result
            .lock()
            .map_err(|_| "Source index result poisoned".to_owned())?
            .take()
            .ok_or_else(|| "Source index result was already consumed".to_owned())
    }
}

/// Source copy indexing uses current bounded stored H264/HEVC completion
/// evidence. Missing/ambiguous evidence never starts a fallback live probe.
#[allow(clippy::too_many_arguments)]
/// The copies a Source cold index scans: any H264/HEVC copy, Dolby Vision
/// included. [`index_pass`] takes the strip, preserve and Profile 7 → 8.1
/// passes from the same options the copy is cut with, exactly as local
/// indexing does.
fn source_index_admits(file: &MediaFile) -> bool {
    matches!(file.video_codec.as_deref(), Some("h264" | "hevc" | "h265"))
}

#[allow(clippy::too_many_arguments)] // exact fenced Source inputs and owned resources
pub(crate) fn start_source_index(
    file: MediaFile,
    source: crate::fragment_index_cluster::SourceFence,
    stored_probe: String,
    video: transcode::CopyVideoOptions,
    runtime_cache: std::path::PathBuf,
    deadline: Instant,
    permit: crate::vodencode::EncodePermit,
    authority: Box<plurx_core::sharing_source_sessions::SourceSessionWriteAuthority>,
    store: Arc<dyn plurx_core::store::Store>,
    hooks: Arc<SourceIndexHookOwner>,
) -> Result<SourceIndexOperation, String> {
    if !source_index_admits(&file)
        || Instant::now() >= deadline
        || file.id.to_string() != authority.assignment().binding().file_id().as_str()
    {
        return Err("Source index supports bounded H264/HEVC copy only".into());
    }
    if stored_probe.len() > 1024 * 1024 {
        return Err("Source index has no bounded stored completion evidence".into());
    }
    let raw = stored_probe.as_str();
    let expectation = completion_expectation_from_probe(raw, source.object_version()).map_err(
        |error| match error {
            CompletionExpectationError::Unsupported(reason)
            | CompletionExpectationError::Unverified(reason) => reason,
        },
    )?;
    #[cfg(unix)]
    let input = "/dev/fd/3".to_owned();
    #[cfg(windows)]
    let input = crate::ffmpeg::windows_source_path(&source.handle)?
        .to_string_lossy()
        .into_owned();
    let mut pass = index_pass(&file, video, Some(&input), expectation, None)?;
    // Same conservative CPU4 resource estimate as Source copy: one decoder,
    // one audio encoder and explicitly bounded filter pools.
    let mut at = 0;
    while at < pass.args.len() {
        if pass.args[at] == "-i" {
            pass.args
                .splice(at..at, ["-threads".to_owned(), "1".to_owned()]);
            at += 2;
        }
        at += 1;
    }
    pass.args.splice(
        0..0,
        [
            "-filter_threads".to_owned(),
            "1".to_owned(),
            "-filter_complex_threads".to_owned(),
            "1".to_owned(),
        ],
    );
    let output = pass.args.len().saturating_sub(1);
    pass.args
        .splice(output..output, ["-threads:a".to_owned(), "1".to_owned()]);
    let state = Arc::new(SourceIndexState {
        permit: std::sync::Mutex::new(Some(permit)),
        result: std::sync::Mutex::new(None),
        settled: std::sync::atomic::AtomicBool::new(false),
        changed: tokio::sync::Notify::new(),
    });
    let cancel = tokio_util::sync::CancellationToken::new();
    let assignment = authority.assignment().clone();
    let owned = Arc::clone(&state);
    let owned_cancel = cancel.clone();
    tokio::spawn(async move {
        #[cfg(unix)]
        let (fd, handoff) = {
            use std::os::fd::AsRawFd;
            (Some(source.handle.as_raw_fd()), None)
        };
        #[cfg(windows)]
        let (fd, handoff) = (None, Some((source.handle.as_ref(), Path::new(&input))));
        let mut result = if Instant::now() >= deadline
            || !source.unchanged_in_place()
            || authority
                .validate_observation_freshness(crate::fragment_index_cluster::unix_ms())
                .is_err()
        {
            IndexBuild::plain(run_failure(
                IndexFailureCode::IndexProcessFailed,
                "Source index authority or start deadline expired",
                true,
            ))
        } else {
            let execution = SourceIndexExecution {
                authority: &authority,
                store: store.as_ref(),
                source: &source,
                deadline,
                hooks: &hooks,
            };
            first_build(
                build_with_args_owned(
                    &file,
                    pass,
                    fd,
                    handoff,
                    &runtime_cache,
                    deadline.saturating_duration_since(Instant::now()),
                    Instant::now(),
                    None,
                    Some(&owned_cancel),
                    Some(&execution),
                )
                .await,
            )
        };
        result.source_unchanged = source.unchanged_in_place();
        *owned.result.lock().expect("Source index result") = Some(result);
        crate::fragment_index_cluster::close_source_before_settlement(source, |closed| {
            hooks.record_parent_closed(closed);
        });
        // Publish settlement only after dropping the parent descriptor and actual permit.
        drop(owned.permit.lock().expect("Source index permit").take());
        owned
            .settled
            .store(true, std::sync::atomic::Ordering::Release);
        owned.changed.notify_waiters();
    });
    Ok(SourceIndexOperation {
        assignment,
        state,
        cancel,
    })
}

/// Build a file's index by running the index pipe.
///
/// `budget` bounds the whole pass. An index is background work; a NAS read
/// that has gone pathological should give the slot back rather than hold it
/// until the process restarts.
///
/// Never rides along: production indexes through the cluster analysis
/// worker, and this is the entry point fixtures and tests use to build an
/// index and nothing else.
#[allow(dead_code)]
pub async fn build(
    file: &MediaFile,
    video: transcode::CopyVideoOptions,
    runtime_cache: &Path,
    budget: Duration,
) -> IndexOutcome {
    first_build(build_shared_fenced(file, &[video], runtime_cache, budget).await).outcome
}

/// [`build`] for several identities from one read of a source this function
/// holds and fences itself, in `videos` order. Every build carries the same
/// `source_unchanged`: one held source, one fence, the same `fstat` identity
/// the cluster worker's `source_still_matches` compares. Fixtures and tests
/// only: no progress, no PGS ride-along, no store, as [`build`] says.
pub(crate) async fn build_shared_fenced(
    file: &MediaFile,
    videos: &[transcode::CopyVideoOptions],
    runtime_cache: &Path,
    budget: Duration,
) -> Vec<IndexBuild> {
    let source = match crate::fragment_index_cluster::open_source_fence(file, None).await {
        Ok(source) => source,
        Err(reason) => {
            return videos
                .iter()
                .map(|_| {
                    IndexBuild::plain(IndexOutcome::Failed(Box::new(
                        IndexFailure::new(IndexFailureCode::IndexSourceIo, reason.clone(), 0)
                            .transient(true),
                    )))
                })
                .collect();
        }
    };
    let mut builds = build_shared_attested_with_store(
        file,
        &source.handle,
        source.object_version(),
        videos,
        runtime_cache,
        budget,
        None,
        None,
        None,
        None,
        false,
    )
    .await;
    let unchanged = source.unchanged().await;
    for built in &mut builds {
        built.source_unchanged = unchanged;
    }
    builds
}

/// Build from the exact file descriptor whose complete digest was observed.
/// The parent retains ownership; the child receives a duplicate as fd 3.
#[allow(dead_code)]
pub async fn build_from_attested_file(
    file: &MediaFile,
    source: &std::fs::File,
    source_object_version: &str,
    video: transcode::CopyVideoOptions,
    runtime_cache: &Path,
    budget: Duration,
) -> IndexOutcome {
    build_attested(
        file,
        source,
        source_object_version,
        video,
        runtime_cache,
        budget,
        None,
        None,
        None,
    )
    .await
    .outcome
}

/// One identity, progress reported and PGS tracks kept: the shape tests drive
/// a single pass through. The worker builds through
/// [`build_shared_from_attested_file_with_progress_and_store`].
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn build_from_attested_file_with_progress<F>(
    file: &MediaFile,
    source: &std::fs::File,
    source_object_version: &str,
    video: transcode::CopyVideoOptions,
    runtime_cache: &Path,
    budget: Duration,
    progress: F,
    ride_along: Option<&RideAlongGate>,
    cancel: &tokio_util::sync::CancellationToken,
) -> IndexBuild
where
    F: Fn(&PassProgress) + Send + Sync + 'static,
{
    build_attested(
        file,
        source,
        source_object_version,
        video,
        runtime_cache,
        budget,
        Some(Arc::new(progress)),
        ride_along,
        Some(cancel),
    )
    .await
}

/// The cluster worker's build: every identity in `videos` from one read of the
/// held source (`build_shared_attested_with_store`), in `videos` order, with progress
/// reported and the file's PGS tracks kept when `ride_along` allows. The
/// worker publishes the harvest only after its own `source_still_matches` and
/// `still_current` checks.
#[allow(clippy::too_many_arguments)]
pub async fn build_shared_from_attested_file_with_progress_and_store<F>(
    file: &MediaFile,
    source: &std::fs::File,
    source_object_version: &str,
    videos: &[transcode::CopyVideoOptions],
    runtime_cache: &Path,
    budget: Duration,
    progress: F,
    ride_along: Option<&RideAlongGate>,
    cancel: &tokio_util::sync::CancellationToken,
    store: Option<&dyn plurx_core::store::Store>,
    copy_ride: bool,
) -> Vec<IndexBuild>
where
    F: Fn(&PassProgress) + Send + Sync + 'static,
{
    build_shared_attested_with_store(
        file,
        source,
        source_object_version,
        videos,
        runtime_cache,
        budget,
        Some(Arc::new(progress)),
        ride_along,
        Some(cancel),
        store,
        copy_ride,
    )
    .await
}

/// One identity from one read of the held source: [`build_attested_pass`]
/// with a single output, which is today's pass byte for byte.
#[allow(clippy::too_many_arguments)]
async fn build_attested(
    file: &MediaFile,
    source: &std::fs::File,
    source_object_version: &str,
    video: transcode::CopyVideoOptions,
    runtime_cache: &Path,
    budget: Duration,
    progress: Option<SharedIndexProgress>,
    ride_along: Option<&RideAlongGate>,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> IndexBuild {
    first_build(
        build_attested_pass(
            file,
            source,
            source_object_version,
            &[video],
            runtime_cache,
            budget,
            progress,
            ride_along,
            cancel,
            None,
            false,
        )
        .await,
    )
}

/// The one build of a one-identity pass.
fn first_build(builds: Vec<IndexBuild>) -> IndexBuild {
    builds.into_iter().next().unwrap_or_else(|| {
        IndexBuild::plain(IndexOutcome::Failed(Box::new(IndexFailure::new(
            IndexFailureCode::IndexProcessFailed,
            "an index pass returned no build for its identity",
            0,
        ))))
    })
}

/// Every identity in `videos` from one read of the held source: one probe,
/// one ffmpeg child with an output per identity, one index per output, in
/// `videos` order.
///
/// What changes is execution, never identity. Each output block is the
/// one-identity argv's, so each index is keyed, proved and published exactly
/// as a pass of its own would be — `pipeline_digest_for_transform` still
/// hashes the one-identity argv. An identity whose Dolby Vision record
/// cannot be described is refused alone; the rest still share the read.
#[cfg(not(windows))]
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub(crate) async fn build_shared_attested(
    file: &MediaFile,
    source: &std::fs::File,
    source_object_version: &str,
    videos: &[transcode::CopyVideoOptions],
    runtime_cache: &Path,
    budget: Duration,
    progress: Option<SharedIndexProgress>,
    ride_along: Option<&RideAlongGate>,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Vec<IndexBuild> {
    build_shared_attested_with_store(
        file,
        source,
        source_object_version,
        videos,
        runtime_cache,
        budget,
        progress,
        ride_along,
        cancel,
        None,
        false,
    )
    .await
}

#[cfg(not(windows))]
#[allow(clippy::too_many_arguments)]
async fn build_shared_attested_with_store(
    file: &MediaFile,
    source: &std::fs::File,
    source_object_version: &str,
    videos: &[transcode::CopyVideoOptions],
    runtime_cache: &Path,
    budget: Duration,
    progress: Option<SharedIndexProgress>,
    ride_along: Option<&RideAlongGate>,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    store: Option<&dyn plurx_core::store::Store>,
    copy_ride: bool,
) -> Vec<IndexBuild> {
    build_attested_pass(
        file,
        source,
        source_object_version,
        videos,
        runtime_cache,
        budget,
        progress,
        ride_along,
        cancel,
        store,
        copy_ride,
    )
    .await
}

/// Windows builds one identity per pass: its source reaches ffmpeg by path,
/// not by inherited descriptor, and so would the extra outputs. Only the
/// first pass rides along, so the tracks are still kept once.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub(crate) async fn build_shared_attested(
    file: &MediaFile,
    source: &std::fs::File,
    source_object_version: &str,
    videos: &[transcode::CopyVideoOptions],
    runtime_cache: &Path,
    budget: Duration,
    progress: Option<SharedIndexProgress>,
    ride_along: Option<&RideAlongGate>,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Vec<IndexBuild> {
    build_shared_attested_with_store(
        file,
        source,
        source_object_version,
        videos,
        runtime_cache,
        budget,
        progress,
        ride_along,
        cancel,
        None,
        false,
    )
    .await
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
async fn build_shared_attested_with_store(
    file: &MediaFile,
    source: &std::fs::File,
    source_object_version: &str,
    videos: &[transcode::CopyVideoOptions],
    runtime_cache: &Path,
    budget: Duration,
    progress: Option<SharedIndexProgress>,
    ride_along: Option<&RideAlongGate>,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    store: Option<&dyn plurx_core::store::Store>,
    _copy_ride: bool,
) -> Vec<IndexBuild> {
    let mut builds = Vec::with_capacity(videos.len());
    for (at, video) in videos.iter().enumerate() {
        builds.extend(
            build_attested_pass(
                file,
                source,
                source_object_version,
                std::slice::from_ref(video),
                runtime_cache,
                budget,
                progress.clone(),
                ride_along.filter(|_| at == 0),
                cancel,
                store,
                false,
            )
            .await,
        );
    }
    builds
}

/// The one place every index build passes through — the cluster worker and
/// the non-cluster pass alike — after the held-fd probe and before the pass.
/// That is where the ride-along's latch is checked: the first point at which
/// the file's PGS ordinals exist, read from the descriptor the pass will read.
#[allow(clippy::too_many_arguments)]
async fn build_attested_pass(
    file: &MediaFile,
    source: &std::fs::File,
    source_object_version: &str,
    videos: &[transcode::CopyVideoOptions],
    runtime_cache: &Path,
    budget: Duration,
    progress: Option<SharedIndexProgress>,
    ride_along: Option<&RideAlongGate>,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    store: Option<&dyn plurx_core::store::Store>,
    copy_ride: bool,
) -> Vec<IndexBuild> {
    #[cfg(windows)]
    let _ = copy_ride;
    let refuse_all = |outcome: IndexOutcome| {
        videos
            .iter()
            .map(|_| IndexBuild::plain(outcome.clone()))
            .collect::<Vec<_>>()
    };
    if videos.is_empty() {
        return Vec::new();
    }
    if videos.len() > MAX_PASS_OUTPUTS {
        return refuse_all(run_failure(
            IndexFailureCode::IndexProcessFailed,
            format!(
                "one index pass writes at most {MAX_PASS_OUTPUTS} identities, not {}",
                videos.len()
            ),
            false,
        ));
    }
    #[cfg(windows)]
    let path = match crate::ffmpeg::windows_source_path(source) {
        Ok(path) => path,
        Err(reason) => {
            return refuse_all(run_failure(IndexFailureCode::IndexSourceIo, reason, true))
        }
    };
    let (probed, started) = match probe_completion_expectation(
        source,
        source_object_version,
        budget,
        cancel,
        videos.iter().any(|video| {
            video.dolby_vision_refit().is_some() || video.hdr10plus_generated().is_some()
        }),
    )
    .await
    {
        Ok(value) => value,
        Err(failure) => return refuse_all(IndexOutcome::Failed(Box::new(failure))),
    };
    // An identity whose recipe cannot be described is refused on its own;
    // that says nothing about its siblings, which still share the read.
    let mut builds: Vec<Option<IndexBuild>> = videos.iter().map(|_| None).collect();
    let mut outputs = Vec::with_capacity(videos.len());
    let mut slots = Vec::with_capacity(videos.len());
    for (slot, video) in videos.iter().enumerate() {
        if let Some(reason) = retained_parameter_set_refusal(*video) {
            builds[slot] = Some(IndexBuild::plain(IndexOutcome::Unsupported(reason.into())));
            continue;
        }
        match IndexOutput::new(file, *video) {
            Ok(mut output) => {
                if let Some(digest) = video.dolby_vision_refit() {
                    let Some(store) = store else {
                        builds[slot] = Some(IndexBuild::plain(run_failure(
                            IndexFailureCode::IndexProcessFailed,
                            "a fitted index needs its curve store",
                            false,
                        )));
                        continue;
                    };
                    match crate::dv_refit_serving::pinned_table(store, file, digest).await {
                        Ok(Some(table)) => {
                            let mut origin = probed.dv_refit_origin;
                            if let Some(pending) =
                                origin.as_mut().filter(|origin| origin.first_dts.is_none())
                            {
                                match held_filtered_packet_hash(
                                    (source, source_object_version, &file.path, runtime_cache),
                                    probed.expectation.stream_index,
                                    pending.first_pts,
                                    (pending.time_base_num, pending.time_base_den),
                                    budget.saturating_sub(started.elapsed()),
                                    cancel,
                                    video.retains_hevc_parameter_sets(),
                                    None,
                                )
                                .await
                                {
                                    Ok(hash) => pending.first_sample_sha256 = Some(hash),
                                    Err(error) => {
                                        builds[slot] =
                                            Some(IndexBuild::plain(IndexOutcome::Failed(
                                                Box::new(packet_identity_failure(error)),
                                            )));
                                        continue;
                                    }
                                }
                            }
                            output.refit_origin = origin;
                            output.refit = Some(table);
                        }
                        Ok(None) => {
                            builds[slot] = Some(IndexBuild::plain(IndexOutcome::Unsupported(
                                "the fitted index's curve digest is no longer kept".into(),
                            )));
                            continue;
                        }
                        // The store could not be read, or what it returned
                        // could not be used: nothing about the file.
                        Err(error) => {
                            builds[slot] = Some(IndexBuild::plain(run_failure(
                                IndexFailureCode::IndexProcessFailed,
                                format!("reading the fitted index's curves: {error}"),
                                true,
                            )));
                            continue;
                        }
                    }
                }
                if let Some(digest) = video.hdr10plus_generated() {
                    let Some(store) = store else {
                        builds[slot] = Some(IndexBuild::plain(run_failure(
                            IndexFailureCode::IndexProcessFailed,
                            "a generated-HDR10+ index needs its scan store",
                            false,
                        )));
                        continue;
                    };
                    let generation = match crate::hdr10plus_copy_serving::current(store, file).await
                    {
                        Ok(Some(generation))
                            if crate::dv_refit_serving::digest_bytes(&generation.digest)
                                == Some(digest) =>
                        {
                            generation
                        }
                        Ok(_) => {
                            builds[slot] = Some(IndexBuild::plain(IndexOutcome::Unsupported(
                                "the generated-HDR10+ scan this index names is no longer current"
                                    .into(),
                            )));
                            continue;
                        }
                        Err(error) => {
                            builds[slot] = Some(IndexBuild::plain(run_failure(
                                IndexFailureCode::IndexProcessFailed,
                                format!("reading the generated-HDR10+ scan: {error}"),
                                true,
                            )));
                            continue;
                        }
                    };
                    let mut origin = probed.dv_refit_origin;
                    if let Some(pending) =
                        origin.as_mut().filter(|origin| origin.first_dts.is_none())
                    {
                        let args = transcode::copy_video_args(file, *video);
                        let filter = args
                            .iter()
                            .position(|arg| arg == "-bsf:v")
                            .and_then(|at| args.get(at + 1))
                            .cloned();
                        match held_filtered_packet_hash(
                            (source, source_object_version, &file.path, runtime_cache),
                            probed.expectation.stream_index,
                            pending.first_pts,
                            (pending.time_base_num, pending.time_base_den),
                            budget.saturating_sub(started.elapsed()),
                            cancel,
                            video.retains_hevc_parameter_sets(),
                            Some(filter.as_deref().unwrap_or("null")),
                        )
                        .await
                        {
                            Ok(hash) => pending.first_sample_sha256 = Some(hash),
                            Err(error) => {
                                builds[slot] = Some(IndexBuild::plain(IndexOutcome::Failed(
                                    Box::new(packet_identity_failure(error)),
                                )));
                                continue;
                            }
                        }
                    }
                    output.refit_origin = origin;
                    output.hdr10plus = Some(generation);
                }
                outputs.push(output);
                slots.push(slot);
            }
            Err(reason) => {
                builds[slot] = Some(IndexBuild::plain(IndexOutcome::Unsupported(reason)));
            }
        }
    }
    if !outputs.is_empty() {
        let plan = match ride_along {
            Some(gate) => {
                crate::subtitle_ride_along::plan_tracks(
                    gate,
                    file.id,
                    source,
                    &probed.subtitle_tracks,
                )
                .await
            }
            None => None,
        };
        #[cfg(unix)]
        let input = "/dev/fd/3".to_owned();
        #[cfg(windows)]
        let input = path.to_string_lossy().into_owned();
        let input_bridge = match crate::background_jobs::source_budget() {
            Some(budget) => match crate::fragment_index_cluster::SourceFence::clone_held(
                source,
                source_object_version,
            ) {
                Ok(held) => match crate::source_input::SourceInput::open_background_held(
                    held,
                    crate::source_input::file_range::file_content_type(&file.path),
                    budget,
                )
                .await
                {
                    Ok(input) => Some(input),
                    Err(error) => {
                        return refuse_all(run_failure(
                            IndexFailureCode::IndexSourceIo,
                            format!("source input unavailable: {error}"),
                            true,
                        ))
                    }
                },
                Err(error) => {
                    return refuse_all(run_failure(IndexFailureCode::IndexSourceIo, error, true))
                }
            },
            None => None,
        };
        #[cfg(target_os = "linux")]
        let dv_title = match DvTitleRide::for_file(file, probed.expectation.stream_index).await {
            Some(ride) => ride
                .spawn(source, runtime_cache, budget, cancel)
                .map(|task| (ride, task)),
            None => None,
        };
        let input = input_bridge
            .as_ref()
            .map_or(input, |bridge| bridge.url().to_owned());
        let output_count = outputs.len();
        let mut pass = shared_index_pass(file, outputs, Some(&input), probed.expectation, plan);
        pass.refit_origin = probed.dv_refit_origin;
        #[cfg(unix)]
        if copy_ride {
            match (
                slots.first() == Some(&0),
                pass.outputs.first(),
                source.metadata(),
            ) {
                (true, Some(lead), Ok(metadata)) if lead.refit.is_none() => {
                    pass.copy_ride = crate::copy_ride_along::CopyRidePlan::for_pass(
                        file,
                        lead.video,
                        probed.copy_clock,
                        crate::fragment_index_cluster::source_stamp(&metadata),
                    );
                }
                (_, _, Err(_)) => crate::copy_analysis::record_ride_declined(
                    file.id,
                    crate::copy_analysis::RideDeclined::SourceMismatch,
                ),
                _ => crate::copy_analysis::record_ride_declined(
                    file.id,
                    crate::copy_analysis::RideDeclined::NotLead,
                ),
            }
        }
        #[cfg(unix)]
        let (source_fd, source_handoff) = {
            use std::os::fd::AsRawFd;
            (input_bridge.is_none().then(|| source.as_raw_fd()), None)
        };
        #[cfg(windows)]
        let (source_fd, source_handoff) = (None, Some((source, path.as_path())));
        let built = build_with_args_shared(
            file,
            pass,
            source_fd,
            source_handoff,
            runtime_cache,
            budget,
            started,
            progress,
            cancel,
        )
        .await;
        let built = match input_bridge {
            Some(input) => match input.close_and_wait().await {
                Ok(()) => built,
                Err(error) => (0..output_count)
                    .map(|_| {
                        IndexBuild::plain(run_failure(
                            IndexFailureCode::IndexProcessFailed,
                            format!("source input cleanup did not settle: {error}"),
                            true,
                        ))
                    })
                    .collect(),
            },
            None => built,
        };
        // Even a refused main pass must cancel and join its companion before
        // the common owner can return source custody to the scheduler.
        #[allow(unused_mut)]
        let mut built = built;
        #[cfg(target_os = "linux")]
        if let Some((ride, task)) = dv_title {
            let lead_built = matches!(
                built.first().map(|build| &build.outcome),
                Some(IndexOutcome::Built(_))
            );
            let paused = plurx_core::process::bounded::source_pause_controller()
                .map_or(Duration::ZERO, |control| control.paused_duration());
            let wait = budget
                .saturating_sub(started.elapsed().saturating_sub(paused))
                .max(DV_TITLE_SCAN_GRACE);
            let pending = ride.finish(file.id, task, lead_built, wait).await;
            if let Some(first) = built.first_mut() {
                first.dv_title = pending;
            }
        }
        for (slot, build) in slots.into_iter().zip(built) {
            builds[slot] = Some(build);
        }
    }
    builds
        .into_iter()
        .map(|build| {
            build.unwrap_or_else(|| {
                IndexBuild::plain(IndexOutcome::Failed(Box::new(IndexFailure::new(
                    IndexFailureCode::IndexProcessFailed,
                    "the shared index pass returned no build for this identity",
                    0,
                ))))
            })
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
async fn build_with_args(
    file: &MediaFile,
    pass: IndexPass,
    source_fd: Option<SourceFd>,
    source_handoff: Option<(&std::fs::File, &Path)>,
    runtime_cache: &Path,
    budget: Duration,
    started: Instant,
    progress: Option<SharedIndexProgress>,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> IndexBuild {
    first_build(
        build_with_args_shared(
            file,
            pass,
            source_fd,
            source_handoff,
            runtime_cache,
            budget,
            started,
            progress,
            cancel,
        )
        .await,
    )
}

#[allow(clippy::too_many_arguments)]
async fn build_with_args_shared(
    file: &MediaFile,
    pass: IndexPass,
    source_fd: Option<SourceFd>,
    source_handoff: Option<(&std::fs::File, &Path)>,
    runtime_cache: &Path,
    budget: Duration,
    started: Instant,
    progress: Option<SharedIndexProgress>,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Vec<IndexBuild> {
    // The local index scheduler owns cancellation without a replicated
    // SourceIndexExecution. Preserve that scope through the actual child wait.
    let inherited = plurx_core::process::bounded::cancellation();
    let cancel = cancel.or(inherited.as_ref());
    build_with_args_owned(
        file,
        pass,
        source_fd,
        source_handoff,
        runtime_cache,
        budget,
        started,
        progress,
        cancel,
        None,
    )
    .await
}

#[cfg(target_os = "linux")]
async fn settle_original_index_group(pid: u32) {
    unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
    while !plurx_core::process::bounded::source_group_quiescent(pid as i32, false)
        .await
        .unwrap_or(false)
    {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn build_with_args_owned(
    file: &MediaFile,
    pass: IndexPass,
    source_fd: Option<SourceFd>,
    source_handoff: Option<(&std::fs::File, &Path)>,
    runtime_cache: &Path,
    budget: Duration,
    started: Instant,
    progress: Option<SharedIndexProgress>,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    source_owned: Option<&SourceIndexExecution<'_>>,
) -> Vec<IndexBuild> {
    #[cfg(unix)]
    let mut pass = pass;
    #[cfg(unix)]
    let copy_ride = pass
        .copy_ride
        .take()
        .filter(|_| source_owned.is_none())
        .and_then(|plan| match crate::copy_ride_along::clock_pipe() {
            Ok((reader, writer)) => {
                pass.args = pass.copy_ride_args(file, &plan);
                Some((plan, reader, writer))
            }
            Err(error) => {
                tracing::debug!(file_id = file.id, %error, "copy clock pipe unavailable");
                crate::copy_analysis::record_ride_declined(
                    file.id,
                    crate::copy_analysis::RideDeclined::ClockPipe,
                );
                None
            }
        });
    let IndexPass {
        args,
        outputs,
        source_tap,
        expectation,
        refit_origin,
        ride_along,
        #[cfg(unix)]
            copy_ride: _,
    } = pass;
    let identities = outputs
        .iter()
        .map(|output| identity_for(file, output.video))
        .collect::<Vec<_>>();
    // Every output of one pass ends the same way unless its own stream says
    // otherwise: one child, one exit status, one budget.
    let all = |outcome: IndexOutcome| {
        identities
            .iter()
            .map(|_| IndexBuild::plain(outcome.clone()))
            .collect::<Vec<_>>()
    };
    if outputs.is_empty() {
        return Vec::new();
    }
    if outputs.len() > MAX_PASS_OUTPUTS || (source_owned.is_some() && outputs.len() > 1) {
        return all(run_failure(
            IndexFailureCode::IndexProcessFailed,
            format!(
                "this index pass cannot write {} identities at once",
                outputs.len()
            ),
            false,
        ));
    }
    if let Some(plan) = &ride_along {
        tracing::info!(
            file_id = file.id,
            tracks = ?plan.tracks(),
            "the fragment-index pass is also keeping this file's PGS tracks"
        );
    }
    if outputs.len() > 1 {
        tracing::info!(
            file_id = file.id,
            identities = outputs.len(),
            "one fragment-index pass is building every identity of this file from one read"
        );
    }

    if cancel.is_some_and(|token| token.is_cancelled()) {
        return all(run_failure(
            IndexFailureCode::IndexProcessFailed,
            "index cancelled",
            true,
        ));
    }
    // The siblings' pipes: output `i` writes to fd `3 + i` in the child.
    // Both ends are close-on-exec, so no other child inherits a writer and
    // keeps a reader here from ever seeing EOF; the child gets its writers
    // only through the explicit `dup2` below.
    #[cfg(unix)]
    let mut sibling_pipes = Vec::with_capacity(outputs.len().saturating_sub(1));
    #[cfg(unix)]
    for _ in 1..outputs.len() {
        match sibling_pipe() {
            Ok(pipe) => sibling_pipes.push(pipe),
            Err(error) => {
                return all(IndexOutcome::Failed(Box::new(
                    IndexFailure::new(
                        IndexFailureCode::IndexProcessFailed,
                        format!("creating a shared index pass's output pipe: {error}"),
                        0,
                    )
                    .transient(true),
                )));
            }
        }
    }
    #[cfg(not(unix))]
    if outputs.len() > 1 {
        return all(run_failure(
            IndexFailureCode::IndexProcessFailed,
            "this platform builds one identity per index pass",
            false,
        ));
    }
    // The HEVC source tap's output: on Unix the fd after the siblings'.
    let tap = match source_tap
        .then(|| crate::producer_spawn::ExtraOutput::create(source_tap_fd(outputs.len())))
        .transpose()
    {
        Ok(tap) => tap,
        Err(error) => {
            return all(IndexOutcome::Failed(Box::new(
                IndexFailure::new(
                    IndexFailureCode::IndexProcessFailed,
                    format!("creating the HEVC source tap's output: {error}"),
                    0,
                )
                .transient(true),
            )));
        }
    };
    let args = match &tap {
        Some(tap) => with_source_tap(args, tap.url()),
        None => args,
    };
    let mut command = tokio::process::Command::new(ffmpeg_bin());
    if ride_along.is_some() {
        if let Err(error) = crate::subtitle_ride_along::configure_stage_limits(&mut command) {
            return all(run_failure(
                IndexFailureCode::IndexProcessFailed,
                format!("bounded subtitle output unavailable: {error}"),
                true,
            ));
        }
    }
    crate::producer_spawn::configure_ffmpeg_runtime(&mut command, runtime_cache);
    #[cfg(unix)]
    let descriptors = {
        use std::os::fd::AsRawFd;
        let mut mappings = Vec::new();
        if let Some(source_fd) = source_fd {
            mappings.push((source_fd, 3));
        }
        for (at, (_, writer)) in sibling_pipes.iter().enumerate() {
            mappings.push((writer.as_raw_fd(), 4 + at as SourceFd));
        }
        if let Some((_, _, writer)) = &copy_ride {
            mappings.push((writer.as_raw_fd(), crate::copy_ride_along::CLOCK_FD));
        }
        crate::producer_spawn::Descriptors::from_mappings(&mappings, None)
    };
    #[cfg(not(unix))]
    let descriptors = {
        let _ = source_fd;
        crate::producer_spawn::Descriptors::default()
    };
    let descriptors = match &tap {
        Some(tap) => descriptors.with_extra_output(tap),
        None => descriptors,
    };
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    if let Some((source, path)) = source_handoff {
        if let Err(reason) = crate::ffmpeg::verify_windows_source_path(source, path) {
            return all(IndexOutcome::Failed(Box::new(IndexFailure::new(
                IndexFailureCode::IndexSourceIo,
                reason,
                0,
            ))));
        }
    }
    #[cfg(not(windows))]
    let _ = source_handoff;
    if let Some(execution) = source_owned {
        execution.hooks.slot.get().before_spawn().await;
        let now = crate::fragment_index_cluster::unix_ms();
        if Instant::now() >= execution.deadline
            || cancel.is_some_and(|token| token.is_cancelled())
            || execution
                .authority
                .validate_observation_freshness(now)
                .is_err()
        {
            return all(run_failure(
                IndexFailureCode::IndexProcessFailed,
                "Source scan permission expired before spawn",
                true,
            ));
        }
        let physical = crate::fragment_index_cluster::open_source_playback_fence(
            file,
            Some(execution.source.object_version()),
        )
        .await;
        if physical.is_err() {
            return all(run_failure(
                IndexFailureCode::IndexSourceIo,
                "Source scan physical identity changed",
                false,
            ));
        }
        if !matches!(
            execution
                .store
                .authorize_source_index_preparation(execution.authority)
                .await,
            Ok(true)
        ) || execution
            .authority
            .validate_observation_freshness(crate::fragment_index_cluster::unix_ms())
            .is_err()
            || Instant::now() >= execution.deadline
            || cancel.is_some_and(|token| token.is_cancelled())
        {
            return all(run_failure(
                IndexFailureCode::IndexProcessFailed,
                "Source scan current authority unavailable",
                true,
            ));
        }
    }
    let source_pause = plurx_core::process::bounded::source_pause_controller();
    // The read-rate sample below times this read alone, and only when no pause
    // was asked for during it: an uncredited hold would count as reading.
    let read_started = std::time::Instant::now();
    let pause_revision_at_start = source_pause
        .as_ref()
        .map(|control| control.observation().revision);
    let source_cancel = cancel.cloned().unwrap_or_default();
    let source_pause_guard = match source_pause.as_ref() {
        Some(control) => match control.enlist(&source_cancel).await {
            Ok(guard) => Some(guard),
            Err(error) => {
                return all(run_failure(
                    IndexFailureCode::IndexProcessFailed,
                    format!("source scan did not enter active service: {error}"),
                    true,
                ))
            }
        },
        None => None,
    };
    #[cfg(unix)]
    if source_pause_guard.is_some() {
        command.process_group(0);
    }
    let manifest =
        match descriptors.prepare(&mut command, crate::producer_spawn::ChildStdios::CAPTURED) {
            Ok(manifest) => manifest,
            Err(error) => {
                return all(run_failure(
                    IndexFailureCode::IndexProcessFailed,
                    format!("preparing index descriptors: {error}"),
                    true,
                ))
            }
        };
    let (mut child, _child_job) =
        match crate::producer_spawn::with_manifest(&manifest, &mut command, |command| {
            crate::process_control::spawn_job_owned(
                command,
                crate::process_control::ChildWork::background("fragment index"),
            )
        }) {
            Ok(owned) => owned,
            Err(error) => {
                let transient = matches!(
                    error.kind(),
                    std::io::ErrorKind::Interrupted
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::OutOfMemory
                );
                return all(IndexOutcome::Failed(Box::new(
                    IndexFailure::new(
                        IndexFailureCode::IndexProcessFailed,
                        format!("spawning the job-owned index pipe: {error}"),
                        0,
                    )
                    .transient(transient),
                )));
            }
        };
    let source_pause_pid = source_pause_guard.as_ref().and_then(|_| child.id());
    // Prepared plans and pre_exec closures pin the writers too. Retire all
    // parent plan copies as soon as fork has installed the child's copies.
    drop((command, manifest));
    // The child holds its own copies now. Ours must close, or a sibling's
    // reader would wait forever for the EOF our copy keeps from it.
    #[cfg(unix)]
    let copy_ride = copy_ride.map(|(plan, reader, writer)| {
        drop(writer);
        crate::copy_ride_along::CopyRide::start(plan, file, reader)
    });
    #[cfg(unix)]
    let sibling_readers = sibling_pipes
        .into_iter()
        .map(|(reader, writer)| {
            drop(writer);
            tokio::net::unix::pipe::Receiver::from_owned_fd(reader)
        })
        .collect::<Result<Vec<_>, _>>();
    let tap_reader = tap.map(|tap| tap.into_reader(&child)).transpose();
    let tap_setup_failure = tap_reader.as_ref().err().map(|error| {
        IndexFailure::new(
            IndexFailureCode::IndexProcessFailed,
            format!("opening the HEVC source tap reader: {error}"),
            0,
        )
        .transient(true)
    });
    if let Some(execution) = source_owned {
        execution
            .hooks
            .slot
            .get()
            .after_spawn(child.id().unwrap_or(0))
            .await;
    }
    let stdout = child.stdout.take();
    #[cfg(unix)]
    let (sibling_readers, tap_reader) = match (stdout.is_some(), sibling_readers, tap_reader) {
        (true, Ok(readers), Ok(tap)) => (Some(readers), Some(tap)),
        _ => (None, None),
    };
    #[cfg(not(unix))]
    let (sibling_readers, tap_reader) = match (stdout.is_some(), tap_reader) {
        (true, Ok(tap)) => (Some(Vec::<tokio::process::ChildStdout>::new()), Some(tap)),
        _ => (None, None),
    };
    let (Some(stdout), Some(sibling_readers), Some(tap_reader)) =
        (stdout, sibling_readers, tap_reader)
    else {
        if source_owned.is_some() || cancel.is_some() {
            let _ = child.start_kill();
            loop {
                match child.wait().await {
                    Ok(_) => break,
                    Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
                }
            }
        }
        #[cfg(target_os = "linux")]
        if let Some(pid) = source_pause_pid {
            settle_original_index_group(pid).await;
        }
        return all(IndexOutcome::Failed(Box::new(
            tap_setup_failure.unwrap_or_else(|| {
                IndexFailure::new(
                    IndexFailureCode::IndexProcessFailed,
                    "the index pipe started without every output it was given",
                    0,
                )
            }),
        )));
    };

    // stderr must be drained on its own task or ffmpeg blocks on a full pipe
    // and the whole build deadlocks — the same discipline `spawn_ffmpeg_pipe`
    // keeps for a live session. One reader serves both the bounded
    // diagnostic tail and, when the pass rides along, the full-stream scan
    // for per-slave failures.
    let stderr_scan = ride_along.as_ref().map(RideAlongPlan::stderr_scan);
    let hevc = matches!(file.video_codec.as_deref(), Some("hevc" | "h265"));
    // The proof describes the source, which every output copies; the lead's
    // recipe says whether its copy promotes in-band parameter sets.
    let promotes_parameter_sets = outputs
        .first()
        .is_some_and(|output| output.video.promotes_parameter_sets());
    let stderr_task = child.stderr.take().map(|stderr| {
        tokio::spawn(read_stderr_tail(
            stderr,
            stderr_scan,
            hevc.then(plurx_core::hevc_configuration::SourceFaults::default),
        ))
    });
    let observed = Arc::new(std::sync::Mutex::new((0_u64, 0_i64, 0_usize)));
    let observed_for_progress = Arc::clone(&observed);
    let caller_progress = progress.clone();
    // What the ride-along adds to each report: its track count, and the
    // bytes in its stage, re-measured at most once a second — a stage is a
    // handful of files, and reports arrive per fragment.
    let ride_meter = ride_along
        .as_ref()
        .map(|plan| (plan.tracks().len(), plan.stage().to_owned()));
    let measured = std::sync::Mutex::new((None::<Instant>, 0_u64));
    #[cfg(unix)]
    let copy_meter = copy_ride.as_ref().map(|ride| ride.meter());
    let record_progress = move |bytes: u64, media_ms: i64, rows: usize| {
        if let Ok(mut current) = observed_for_progress.lock() {
            *current = (bytes, media_ms, rows);
        }
        if let Some(progress) = caller_progress.as_deref() {
            let (pgs_tracks, pgs_bytes_written) = match &ride_meter {
                Some((tracks, stage)) => {
                    let mut measured = measured
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if measured
                        .0
                        .is_none_or(|at| at.elapsed() >= RIDE_ALONG_MEASURE_EVERY)
                    {
                        *measured = (
                            Some(Instant::now()),
                            crate::subtitle_ride_along::stage_bytes(stage),
                        );
                    }
                    (*tracks, measured.1)
                }
                None => (0, 0),
            };
            #[cfg(unix)]
            let (copy_index_riding, copy_index_rows, copy_index_abandoned) =
                copy_meter.as_ref().map_or((false, 0, false), |meter| {
                    (true, meter.rows(), meter.abandoned())
                });
            #[cfg(not(unix))]
            let (copy_index_riding, copy_index_rows, copy_index_abandoned) = (false, 0, false);
            progress(&PassProgress {
                bytes_read: bytes,
                media_ms,
                fragments: rows,
                pgs_tracks,
                pgs_bytes_written,
                copy_index_riding,
                copy_index_rows,
                copy_index_abandoned,
            });
        }
    };
    // Every output is read at once: ffmpeg writes them in lockstep from one
    // demuxer, so an output nobody reads would stall the others behind a full
    // pipe. The lead's stream reports progress for the pass.
    //
    // In a shared pass an output whose own stream is refused — a converting
    // identity over a stream with no RPUs, say — keeps being read to EOF, so
    // its refusal stays its own and its siblings still build, exactly as each
    // would have in a pass of its own. A one-identity pass keeps today's
    // behaviour: its reader closes with the refusal and the child ends early.
    let shared = identities.len() > 1;
    let mut outputs = outputs.into_iter();
    let first = outputs.next().expect("an index pass has an output");
    #[cfg(unix)]
    let lead_tap = copy_ride.as_ref().map(|ride| ride.tap());
    #[cfg(unix)]
    let lead_ride = lead_tap.as_ref().map(|tap| tap as &dyn LeadFragments);
    #[cfg(unix)]
    let tap_ride = lead_tap.as_ref().map(|tap| tap as &dyn TapInspections);
    #[cfg(not(unix))]
    let (lead_ride, tap_ride) = (None, None);
    let mut streams: Vec<OutputRead<'_>> = Vec::with_capacity(identities.len());
    streams.push(Box::pin(index_output(
        stdout,
        identities[0].clone(),
        &expectation,
        first.dolby_vision,
        first.video.retains_hevc_parameter_sets(),
        first.refit,
        first.refit_origin.or(refit_origin),
        first.hdr10plus,
        Some(&record_progress),
        lead_ride,
        shared,
    )));
    for ((reader, identity), output) in sibling_readers
        .into_iter()
        .zip(identities.iter().skip(1))
        .zip(outputs)
    {
        streams.push(Box::pin(index_output(
            reader,
            identity.clone(),
            &expectation,
            output.dolby_vision,
            output.video.retains_hevc_parameter_sets(),
            output.refit,
            output.refit_origin.or(refit_origin),
            output.hdr10plus,
            None,
            None,
            shared,
        )));
    }
    let paused = source_pause
        .as_ref()
        .map_or(Duration::ZERO, |control| control.paused_duration());
    let active_budget = budget.saturating_sub(started.elapsed().saturating_sub(paused));
    let stream = async {
        let collecting = futures_util::future::join(
            futures_util::future::join_all(streams),
            read_source_tap(tap_reader, promotes_parameter_sets, tap_ride),
        );
        match (source_pause_guard.as_ref(), source_pause_pid) {
            (Some(guard), Some(pid)) => {
                guard
                    .run_group(pid, active_budget, async { Ok(collecting.await) })
                    .await
            }
            _ => tokio::time::timeout(active_budget, collecting)
                .await
                .map_err(|_| {
                    std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "index active budget exhausted",
                    )
                }),
        }
    };
    tokio::pin!(stream);
    let result = tokio::select! {
        result = &mut stream => Some(result),
        () = async { match cancel { Some(token) => token.cancelled().await, None => std::future::pending().await } } => None,
    };
    let mut early = vec![false; identities.len()];
    if result.is_some()
        && source_pause
            .as_ref()
            .map(|control| control.observation().revision)
            == pause_revision_at_start
    {
        // A finished or budget-ended pass that ran unpaused measured this
        // node's read rate; a cancelled or held one (playback, lost claim,
        // source pressure) says nothing about storage.
        // Source bytes, estimated from the share of the film covered: the
        // counted bytes are the index output, which omits every other track.
        let (output_bytes, media_ms, _) = observed.lock().map(|value| *value).unwrap_or_default();
        let bytes = match (file.duration_ms, u64::try_from(file.size)) {
            (Some(duration), Ok(size)) if duration > 0 && media_ms > 0 => {
                (u128::from(size) * u128::from(media_ms.min(duration) as u64)
                    / u128::from(duration as u64)) as u64
            }
            _ => output_bytes,
        };
        observe_index_read_rate(bytes, read_started.elapsed());
    }
    let mut tap_scan = None;
    let (mut outcomes, deadline_fired) = match result {
        Some(Ok((answers, tap))) => {
            tap_scan = tap;
            let mut outcomes = Vec::with_capacity(answers.len());
            for (at, (outcome, refused_early)) in answers.into_iter().enumerate() {
                early[at] = refused_early;
                outcomes.push(outcome);
            }
            (outcomes, false)
        }
        Some(Err(_)) | None => {
            let rows = observed.lock().map(|value| value.2).unwrap_or_default();
            (
                identities
                    .iter()
                    .map(|_| {
                        IndexOutcome::Failed(Box::new(IndexFailure::new(
                            IndexFailureCode::IndexBudgetExceeded,
                            format!("exceeded the {}s index budget", budget.as_secs()),
                            rows,
                        )))
                    })
                    .collect::<Vec<_>>(),
                true,
            )
        }
    };
    if deadline_fired {
        #[cfg(target_os = "linux")]
        if let Some(pid) = source_pause_pid {
            unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
        }
        let _ = child.start_kill();
    }
    let status =
        if source_owned.is_some_and(|execution| execution.hooks.slot.get().inject_wait_failure()) {
            Ok(Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "injected initial Source scan wait failure",
            )))
        } else {
            tokio::time::timeout(Duration::from_secs(5), child.wait()).await
        };
    let rows = observed.lock().map(|value| value.2).unwrap_or_default();
    let exit_category = match status {
        Ok(Ok(status)) if status.success() => Some("success".to_owned()),
        Ok(Ok(status)) => {
            if !deadline_fired {
                // One exit status for every output: a pass that failed did
                // not build any of them, whatever a stream managed to parse.
                // A stream's own refusal stands: it is a statement about the
                // content, and a reader that refused closes its pipe, which is
                // itself why ffmpeg exits non-zero.
                for outcome in outcomes
                    .iter_mut()
                    .zip(&early)
                    .filter(|(outcome, early)| !is_refusal(outcome, **early))
                    .map(|(outcome, _)| outcome)
                {
                    *outcome = IndexOutcome::Failed(Box::new(
                        tap_read_failure_before_child_exit(tap_scan.as_ref(), rows)
                            .unwrap_or_else(|| index_process_exit_failure(status, rows)),
                    ));
                }
            }
            Some(format!("{status}"))
        }
        Ok(Err(error)) => {
            if !deadline_fired {
                let transient = matches!(
                    error.kind(),
                    std::io::ErrorKind::Interrupted
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::WouldBlock
                );
                for outcome in outcomes
                    .iter_mut()
                    .zip(&early)
                    .filter(|(outcome, early)| !is_refusal(outcome, **early))
                    .map(|(outcome, _)| outcome)
                {
                    *outcome = IndexOutcome::Failed(Box::new(
                        IndexFailure::new(
                            IndexFailureCode::IndexProcessFailed,
                            format!("waiting for the index pipe: {error}"),
                            rows,
                        )
                        .transient(transient),
                    ));
                }
            }
            Some("wait_failed".to_owned())
        }
        Err(_) => {
            let _ = child.start_kill();
            // A second wait is required after escalating to kill; otherwise
            // the process can remain unreaped while the stderr task is
            // abandoned below.
            let _ = child.wait().await;
            if !deadline_fired {
                for outcome in outcomes
                    .iter_mut()
                    .zip(&early)
                    .filter(|(outcome, early)| !is_refusal(outcome, **early))
                    .map(|(outcome, _)| outcome)
                {
                    *outcome = IndexOutcome::Failed(Box::new(IndexFailure::new(
                        IndexFailureCode::IndexProcessFailed,
                        "index pipe did not exit within the five-second grace",
                        rows,
                    )));
                }
            }
            Some("exit_grace_exceeded".to_owned())
        }
    };
    if (source_owned.is_some() || cancel.is_some())
        && matches!(
            exit_category.as_deref(),
            Some("wait_failed" | "exit_grace_exceeded")
        )
    {
        // Both supervised Source work and an awaited local cancellation retain
        // their admission here. A failed/timed-out wait is not physical exit.
        let _ = child.start_kill();
        if let Some(execution) = source_owned {
            execution.hooks.slot.get().before_reap_retry().await;
        }
        loop {
            match child.wait().await {
                Ok(_) => break,
                Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
            }
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(pid) = source_pause_pid {
        settle_original_index_group(pid).await;
    }
    // `scan` is `None` unless the reader ran to the end of the stream: a
    // scan that did not finish cannot vouch that no slave failed.
    let (stderr_tail, scan, source_faults) = match stderr_task {
        Some(mut task) => match tokio::time::timeout(Duration::from_secs(5), &mut task).await {
            Ok(Ok(read)) => read,
            Ok(Err(error)) => (vec![format!("stderr task failed: {error}")], None, None),
            Err(_) => {
                task.abort();
                let _ = task.await;
                (Vec::new(), None, None)
            }
        },
        None => (Vec::new(), None, None),
    };
    finish_header_scans(&mut outcomes, hevc, source_faults, tap_scan, &expectation);
    for outcome in &mut outcomes {
        if let IndexOutcome::Failed(failure) = outcome {
            // The lead's progress stands for the pass: every output is cut
            // from the same packets, in lockstep.
            let (output_bytes, covered_ms, rows) =
                observed.lock().map(|value| *value).unwrap_or_default();
            failure.rows = failure.rows.max(rows);
            failure.diagnostic.fragment_count =
                Some(u32::try_from(failure.rows).unwrap_or(u32::MAX));
            failure.diagnostic.output_bytes = Some(output_bytes);
            failure.diagnostic.covered_ms = Some(covered_ms);
            failure.diagnostic.expected_ms = expectation.duration_ms_floor();
            failure.diagnostic.container_ms = file.duration_ms;
            failure.diagnostic.selected_stream = Some(expectation.stream_index);
            failure.diagnostic.expectation_provenance =
                Some(expectation.provenance.as_str().to_owned());
            failure.diagnostic.elapsed_ms =
                Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
            failure.diagnostic.budget_ms =
                Some(u64::try_from(budget.as_millis()).unwrap_or(u64::MAX));
            failure.diagnostic.exit_category = exit_category.clone();
            failure.diagnostic.stderr_tail = stderr_tail.clone();
        }
        if let IndexOutcome::Built(index) = &*outcome {
            tracing::info!(
                file_id = file.id,
                fragments = index.rows.len(),
                timescale = index.timescale,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "built a fragment index"
            );
        }
    }
    #[cfg(unix)]
    let mut copy_rows = match copy_ride {
        Some(ride) => {
            ride.finish(matches!(outcomes.first(), Some(IndexOutcome::Built(_))))
                .await
        }
        None => None,
    };
    #[cfg(not(unix))]
    let mut copy_rows = None;
    // The child has been reaped (a `Built` outcome means it exited 0 within
    // the grace), so no slave can still be flushing; the verdict itself is
    // the caller's, outside this future. The tracks belong to the pass, and
    // they travel with its first built output: kept when one built,
    // discarded with the plan otherwise, and the file's next pass does not ride — a riding
    // pass that failed must not be able to fail the same way on every retry.
    let carrier = outcomes
        .iter()
        .position(|outcome| matches!(outcome, IndexOutcome::Built(_)));
    let mut ride_along = match (ride_along, carrier) {
        (Some(plan), Some(_)) => Some(PendingRideAlong::new(plan, scan)),
        (Some(plan), None) => {
            crate::subtitle_ride_along::record_failed_ride(&plan);
            None
        }
        (None, _) => None,
    };
    outcomes
        .into_iter()
        .enumerate()
        .map(|(at, outcome)| IndexBuild {
            outcome,
            ride_along: if Some(at) == carrier {
                ride_along.take()
            } else {
                None
            },
            dv_title: None,
            copy_ride: if at == 0 { copy_rows.take() } else { None },
            source_unchanged: true,
        })
        .collect()
}

/// One output's read, boxed so a pass can read stdout and pipe outputs side
/// by side: the outcome, and whether it was a refusal before the output ended.
type OutputRead<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = (IndexOutcome, bool)> + Send + 'a>>;

/// One output of an index pass: its index, and — in a shared pass — the rest
/// of its pipe read and discarded once the index has its answer, so a refused
/// output never holds its siblings behind a full pipe.
#[allow(clippy::too_many_arguments)]
async fn index_output<R: AsyncRead + Unpin>(
    mut reader: R,
    identity: SourceIdentity,
    expectation: &VideoCompletionExpectation,
    dolby_vision: DolbyVisionPass,
    retains_parameter_sets: bool,
    refit: Option<Arc<plurx_core::transcode::dv_refit_serve::ServedCurveTable>>,
    refit_origin: Option<RefitPacketOrigin>,
    hdr10plus: Option<Arc<plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration>>,
    progress: Option<&IndexProgress>,
    ride: Option<&dyn LeadFragments>,
    drain: bool,
) -> (IndexOutcome, bool) {
    let outcome = index_stream_with_progress(
        &mut reader,
        identity,
        Some(expectation),
        dolby_vision,
        retains_parameter_sets,
        progress,
        refit,
        refit_origin,
        hdr10plus,
        ride,
    )
    .await;
    // Whether the stream answered before its output ended: a refusal of
    // content the stream saw, not the empty or short output of a child that
    // failed. Only the former may stand against a failed exit status.
    let early = !matches!(outcome, IndexOutcome::Built(_)) && {
        let mut byte = [0_u8; 1];
        matches!(reader.read(&mut byte).await, Ok(read) if read > 0)
    };
    if drain {
        let _ = tokio::io::copy(&mut reader, &mut tokio::io::sink()).await;
    }
    (outcome, early)
}

/// A stream's own refusal of content it saw before its output ended, which
/// no exit status overrides: the refusing reader closing its pipe is itself
/// why a one-identity child exits non-zero.
fn is_refusal(outcome: &IndexOutcome, early: bool) -> bool {
    early && matches!(outcome, IndexOutcome::Unsupported(_))
}

/// The read and write ends of one sibling output's pipe, both close-on-exec
/// (`std::io::pipe` sets it on every platform, including macOS, which has no
/// `pipe2`).
#[cfg(unix)]
fn sibling_pipe() -> std::io::Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    let (reader, writer) = std::io::pipe()?;
    Ok((reader.into(), writer.into()))
}

/// Attach the pass's one HEVC decoder-configuration proof to every index it
/// built. The proof reads the source tap, the source's packets before any
/// copy filter, so it describes the parameter sets every output copies.
///
/// `faults` is the damaged-read scan of the child's stderr, `None` when that
/// stream was not read to its end. `evidence` is what the pass's source tap
/// read, `None` when its reader did not finish: it is `Ok` only when the tap
/// was read to its end and every unit of it parsed. A short or unreadable reader is no evidence about the source
/// either way, so it fails the pass as transient and is never stored as a
/// refusal.
///
/// A video shortfall (`index_video_shortfall`) that passes the same evidence
/// becomes `source_video_short`, a verdict about the file: the selected video
/// ends before its own declared duration. One that is still here came from a
/// child that exited successfully (any other exit has replaced it), and it
/// stands only when the damaged-read scan reached the end of stderr and saw
/// no fault, and an HEVC pass's tap was read whole. A damaged read can stop
/// the video early too, so with one observed the pass failed as a built
/// index would, and without the scan nothing vouches for the reads. A tap the
/// scan refused for anything but the source's own configuration (a truncated
/// stream, a parser limit) vouches for nothing either: the plain shortfall
/// stays, which is not a verdict.
fn finish_header_scans(
    outcomes: &mut [IndexOutcome],
    hevc: bool,
    faults: Option<plurx_core::hevc_configuration::SourceFaults>,
    evidence: Option<HevcEvidence>,
    expectation: &VideoCompletionExpectation,
) {
    let shortfall = |outcome: &IndexOutcome| {
        matches!(outcome, IndexOutcome::Failed(failure)
            if failure.code == IndexFailureCode::IndexVideoShortfall)
    };
    if !outcomes
        .iter()
        .any(|outcome| matches!(outcome, IndexOutcome::Built(_)) || shortfall(outcome))
    {
        return;
    }
    // `-xerror` is not on the index argv (it also aborts on a DTS head the muxer
    // corrects), so a truncated or corrupt source no longer fails the child.
    // FFmpeg's own messages for it are matched in the stderr scan instead.
    let fault = faults.as_ref().and_then(|faults| faults.fault());
    let version = || expectation.source_object_version.clone();
    let tap_unsound = matches!(&evidence, Some(Ok(scan))
        if scan.refusal().is_some() && !scan.refused_configuration());
    let proof = match evidence {
        Some(Ok(scan)) => Ok(scan.finish(version(), expectation.stream_index)),
        Some(Err(error)) => Err(error.to_string()),
        None => Err("the pass ended before its HEVC source tap reader did".to_owned()),
    };
    for outcome in outcomes {
        let (rows, short) = match &*outcome {
            IndexOutcome::Built(index) => (index.rows.len(), false),
            IndexOutcome::Failed(failure)
                if failure.code == IndexFailureCode::IndexVideoShortfall =>
            {
                (failure.rows, true)
            }
            _ => continue,
        };
        if let Some(fault) = fault {
            *outcome = IndexOutcome::Failed(Box::new(IndexFailure::new(
                IndexFailureCode::IndexProcessFailed,
                format!(
                    "ffmpeg reported a damaged source packet ({fault}); the index is incomplete"
                ),
                rows,
            )));
        } else if (hevc || short) && faults.is_none() {
            *outcome = IndexOutcome::Failed(Box::new(
                IndexFailure::new(
                    IndexFailureCode::IndexProcessFailed,
                    if short {
                        "the damaged-read scan did not reach stderr EOF; a video shortfall cannot be told from a failed read"
                    } else {
                        "the damaged-read scan did not reach stderr EOF; no proof can be published"
                    },
                    rows,
                )
                .transient(true),
            ));
        } else if hevc {
            match (&proof, &mut *outcome) {
                (Ok(proof), IndexOutcome::Built(index)) => {
                    index.promotion.hevc_configuration = Some(proof.clone());
                }
                (Ok(_), IndexOutcome::Failed(failure)) if !tap_unsound => {
                    failure.code = IndexFailureCode::SourceVideoShort;
                }
                (Ok(_), _) => {}
                (Err(reason), _) => {
                    *outcome = IndexOutcome::Failed(Box::new(
                        IndexFailure::new(
                            IndexFailureCode::IndexProcessFailed,
                            if short {
                                format!(
                                    "{reason}; a video shortfall cannot be told from a failed read"
                                )
                            } else {
                                format!("{reason}; no HEVC proof can be published")
                            },
                            rows,
                        )
                        .transient(true),
                    ));
                }
            }
        } else if let IndexOutcome::Failed(failure) = outcome {
            failure.code = IndexFailureCode::SourceVideoShort;
        }
    }
}

/// What a pass's HEVC source tap reader read to its end, or why it could
/// not.
type HevcEvidence = Result<plurx_core::hevc_configuration::Scan, SourceTapError>;

#[derive(Debug, thiserror::Error)]
enum SourceTapError {
    #[error("reading the HEVC source tap: {0}")]
    Read(std::io::Error),
    #[error("{0}")]
    Incomplete(String),
}

/// A failed read can close the tap and cause the child to exit nonzero.
/// EOF or a broken pipe can also be a consequence of an independent child
/// failure, so those conditions leave the child's exit as the diagnosis.
fn tap_read_failure_before_child_exit(
    evidence: Option<&HevcEvidence>,
    rows: usize,
) -> Option<IndexFailure> {
    let Some(Err(error @ SourceTapError::Read(cause))) = evidence else {
        return None;
    };
    if matches!(
        cause.kind(),
        std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::BrokenPipe
    ) {
        return None;
    }
    Some(
        IndexFailure::new(
            IndexFailureCode::IndexProcessFailed,
            error.to_string(),
            rows,
        )
        .transient(true),
    )
}

#[cfg(test)]
fn finish_header_scan(
    outcome: &mut IndexOutcome,
    hevc: bool,
    faults: Option<plurx_core::hevc_configuration::SourceFaults>,
    evidence: Option<HevcEvidence>,
    expectation: &VideoCompletionExpectation,
) {
    finish_header_scans(
        std::slice::from_mut(outcome),
        hevc,
        faults,
        evidence,
        expectation,
    );
}

/// The fd the HEVC source tap writes to in a pass of `outputs` identities on
/// Unix: the one after the siblings' (`4 .. 3 + outputs`).
fn source_tap_fd(outputs: usize) -> SourceFd {
    3 + outputs as SourceFd
}

/// A pass's argv with its HEVC source tap written to `url`: the global
/// options an extra output needs first, the tap as the last output.
fn with_source_tap(mut args: Vec<String>, url: &str) -> Vec<String> {
    use crate::producer_spawn::ExtraOutput;
    args.splice(
        0..0,
        ExtraOutput::FFMPEG_GLOBAL_ARGS
            .iter()
            .map(|arg| (*arg).to_owned()),
    );
    args.extend(source_tap_output_args(url));
    args
}

/// The tap's output block: [`transcode::hevc_source_tap_args`] with the
/// extra output's own options right before its URL.
fn source_tap_output_args(url: &str) -> Vec<String> {
    let mut tap = transcode::hevc_source_tap_args(url);
    let at = tap.len() - 1;
    tap.splice(
        at..at,
        crate::producer_spawn::ExtraOutput::FFMPEG_OUTPUT_ARGS
            .iter()
            .map(|arg| (*arg).to_owned()),
    );
    tap
}

/// Bounds of the source tap's reader. `hevc_source_tap_args` cuts a fragment
/// at two seconds or a keyframe, so one fragment of a 400 Mbit/s source still
/// fits; anything larger is not the tap that argv describes.
const SOURCE_TAP_BOUNDS: fmp4::FragmentReaderBounds = fmp4::FragmentReaderBounds {
    buffer_bytes: 128 * 1024 * 1024,
    unit_bytes: 128 * 1024 * 1024,
    max_tracks: 1,
    max_runs: 64,
    max_samples: 16 * 1024,
};

/// Read the HEVC source tap to its end and scan every packet. `None` when
/// the pass has no tap. Once the scan refuses, the rest is drained unparsed:
/// ffmpeg writes every output in lockstep, so an unread tap would stall the
/// pass. `Err` means the tap is no evidence (an I/O error, a malformed or
/// over-large unit, a missing record, an early end).
///
/// `ride` observes the same scan: one inspection per packet as it is read,
/// then the range the whole tap made, or why it made none. A tap that is
/// refused or unreadable tells it at once, not at the end of the title: no
/// inspection follows, and the ride would hold fragments it can never pair.
async fn read_source_tap(
    reader: Option<impl AsyncRead + Unpin>,
    promotes_parameter_sets: bool,
    mut ride: Option<&dyn TapInspections>,
) -> Option<HevcEvidence> {
    let mut scan = plurx_core::hevc_configuration::Scan::for_copy(promotes_parameter_sets);
    let read = scan_source_tap(reader?, &mut scan, &mut ride).await;
    if let Some(ride) = ride {
        ride.end(match &read {
            Ok(()) => scan.clone().finish_range(),
            Err(error) => Err(error.to_string()),
        });
    }
    Some(read.map(|()| scan))
}

/// Optional observer of the source tap's scan, as [`LeadFragments`] is of the
/// lead output. It is handed what the proof's own reader found, so an
/// observing pass parses the tap once.
trait TapInspections: Send + Sync {
    fn packet(&self, packet: plurx_core::hevc_configuration::PacketInspection);
    fn end(&self, end: Result<plurx_core::hevc_configuration::RangeInspection, String>);
}

#[cfg(unix)]
impl TapInspections for crate::copy_ride_along::CopyRideTap {
    fn packet(&self, packet: plurx_core::hevc_configuration::PacketInspection) {
        self.inspection(packet);
    }

    fn end(&self, end: Result<plurx_core::hevc_configuration::RangeInspection, String>) {
        self.inspections_end(end);
    }
}

/// Read the tap to its end. A parse error is kept and the rest of the tap is
/// drained unread, like after a refusal: dropping the pipe would make FFmpeg
/// exit on EPIPE, and that exit status would turn a transient tap failure
/// into a terminal index failure that loses the tap's reason. Either end takes
/// `ride`, so it is told once.
async fn scan_source_tap(
    mut reader: impl AsyncRead + Unpin,
    scan: &mut plurx_core::hevc_configuration::Scan,
    ride: &mut Option<&dyn TapInspections>,
) -> Result<(), SourceTapError> {
    let tap_error =
        |error: fmp4::Fmp4Error| SourceTapError::Incomplete(format!("HEVC source tap: {error}"));
    let mut units = fmp4::BoundedFragmentReader::new(SOURCE_TAP_BOUNDS).map_err(tap_error)?;
    let mut track = None;
    let mut failed = None;
    let mut buf = vec![0u8; READ_CHUNK];
    loop {
        let read = reader.read(&mut buf).await.map_err(SourceTapError::Read)?;
        if read == 0 {
            break;
        }
        if failed.is_some() || scan.refusal().is_some() {
            continue;
        }
        if let Err(error) = scan_tap_chunk(&mut units, &mut track, scan, *ride, &buf[..read]) {
            failed = Some(error);
        }
        if let Some(reason) = failed.as_deref().or(scan.refusal()) {
            if let Some(ride) = ride.take() {
                ride.end(Err(reason.to_owned()));
            }
        }
    }
    if let Some(error) = failed {
        return Err(SourceTapError::Incomplete(error));
    }
    if scan.refusal().is_none() && (track.is_none() || units.buffered() > 0) {
        return Err(SourceTapError::Incomplete(
            "the HEVC source tap ended mid-unit".to_owned(),
        ));
    }
    Ok(())
}

fn scan_tap_chunk(
    units: &mut fmp4::BoundedFragmentReader,
    track: &mut Option<u32>,
    scan: &mut plurx_core::hevc_configuration::Scan,
    ride: Option<&dyn TapInspections>,
    chunk: &[u8],
) -> Result<(), String> {
    let tap_error = |error: fmp4::Fmp4Error| format!("HEVC source tap: {error}");
    units.try_push(chunk).map_err(tap_error)?;
    while let Some(unit) = units.next_unit().map_err(tap_error)? {
        match unit {
            Unit::Init(init) => {
                let video = init.video().ok_or("HEVC source tap has no video track")?;
                *track = Some(video.id);
                let record = fmp4::hevc_configuration_record(&init)
                    .map_err(tap_error)?
                    .ok_or("HEVC source tap has no hvcC")?;
                scan.configuration_record(record);
            }
            Unit::Fragment(fragment) => {
                let track = track.ok_or("HEVC source tap fragment before its init")?;
                for (_, bytes) in fragment.samples_with_bytes(track) {
                    let bytes = bytes.ok_or("HEVC source tap sample outside its mdat")?;
                    match ride {
                        Some(ride) => {
                            if let Some(packet) = scan.inspect_packet(bytes) {
                                ride.packet(packet);
                            }
                        }
                        None => scan.packet(bytes),
                    }
                }
            }
            Unit::Trailer => {}
        }
    }
    Ok(())
}

/// Drain the index child's stderr: a bounded tail for diagnostics and, when
/// `scan` is given, every line fed to it. The scan comes back only when the
/// stream was read to its end; a read error leaves it unfinished, so `None`.
async fn read_stderr_tail(
    mut input: impl AsyncRead + Unpin,
    mut scan: Option<StderrScan>,
    mut faults: Option<plurx_core::hevc_configuration::SourceFaults>,
) -> (
    Vec<String>,
    Option<StderrScan>,
    Option<plurx_core::hevc_configuration::SourceFaults>,
) {
    use plurx_core::content_analysis::{MAX_INDEX_STDERR_BYTES, MAX_INDEX_STDERR_LINES};

    let mut tail = VecDeque::with_capacity(MAX_INDEX_STDERR_BYTES);
    let mut chunk = [0_u8; 1_024];
    let mut complete = true;
    loop {
        match input.read(&mut chunk).await {
            Ok(0) => break,
            Err(_) => {
                complete = false;
                break;
            }
            Ok(read) => {
                if let Some(faults) = faults.as_mut() {
                    faults.feed(&chunk[..read]);
                }
                if let Some(scan) = scan.as_mut() {
                    scan.feed(&chunk[..read]);
                }
                for byte in &chunk[..read] {
                    if tail.len() == MAX_INDEX_STDERR_BYTES {
                        tail.pop_front();
                    }
                    tail.push_back(*byte);
                }
            }
        }
    }
    let bytes: Vec<u8> = tail.into_iter().collect();
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<String> = text
        .lines()
        .rev()
        .take(MAX_INDEX_STDERR_LINES)
        .map(str::to_owned)
        .collect();
    lines.reverse();
    let scan = scan.filter(|_| complete).map(|mut scan| {
        scan.finish();
        scan
    });
    (lines, scan, faults.filter(|_| complete))
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests;

#[cfg(all(test, unix))]
pub(crate) mod copy_ride_tests;

#[cfg(test)]
mod equality_tests;

/// The pass's side of the PGS ride-along: what only `build_with_args` can
/// show — the stage it is handed, and what happens to it when the build
/// future is dropped.
#[cfg(test)]
mod ride_along_tests;
#[cfg(all(test, target_os = "linux", feature = "cluster-integration-tests"))]
pub(crate) use ride_along_tests::paced_index_until_reclaimed;

#[cfg(test)]
#[path = "fragindex/refit_acceptance_tests.rs"]
mod refit_acceptance_tests;
