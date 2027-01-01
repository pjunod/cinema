//! Held-source, cancellable execution for the reviewed translation profile.
//!
//! This module does not claim jobs, schedule demands, publish coverage, or make
//! a model ready. The manager owns those transactions and passes one admitted,
//! fenced operation here. Every exit awaits its hash/child before scratch and
//! the caller's admission can retire.

use super::artifacts;
use crate::subtitle_models::artifacts::{RecognizerDevice, RECOGNIZER_CAPTION_BYTES};
use crate::subtitle_models::recognizer_child;
use crate::{
    background_jobs::JobFence,
    fragment_admission::FragmentAdmission,
    fragment_index_cluster::{open_source_playback_fence, SourceFence},
    subtitle_models::artifacts::{Engine, ManagedModel},
};
use plurx_core::{
    domain::MediaFile,
    error::StoreError,
    fs_secure::FileIdentity,
    store::subtitle_translation::{
        RangeRecipe, SegmentDraft, SourceProofKind, SourceRevision, SpeechTask, TranslationCue,
    },
};
#[cfg(unix)]
use plurx_core::{
    fs_secure::local_file_identity,
    store::subtitle_translation::{cue_id, ExecutionProvenance, MAX_TRANSLATION_CUES},
};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::path::Path;
use std::{
    io::{Read, Seek, SeekFrom},
    sync::Arc,
    time::Duration,
};
#[cfg(unix)]
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

/// Borrow only the catalog, verification cache and admitted worker used by
/// the attempt. The manager retains ownership of the fence and admission.
pub struct Execution<'a> {
    pub(super) store: &'a dyn plurx_core::store::Store,
    pub(super) translation: &'a super::Runtime,
    /// This node and boot: the attester of every source the attempt holds.
    pub(super) boot: super::WorkerBoot<'a>,
    pub(super) worker: &'a dyn crate::fragment_admission::SubtitleCapacity,
    #[cfg(unix)]
    pub(super) model_root: &'a Path,
    #[cfg(unix)]
    pub(super) cache_root: &'a Path,
}

#[cfg(unix)]
const RATE: i64 = 16_000;
#[cfg(unix)]
const MAX_PCM_BYTES: u64 = 4 * 1024 * 1024;
/// The decoder writes nothing to stdout; its log is read line by line.
#[cfg(unix)]
const MAX_DECODE_STDOUT_BYTES: usize = 64 * 1024;

/// The whole private attempt stays reserved until TempDir has removed it.
/// Catalog coverage is durable; only these disposable execution files evict.
pub fn register_playback_cache(
    budget: &std::sync::Arc<crate::playback_cache::PlaybackCacheBudget>,
    runtime_root: &std::path::Path,
) {
    budget.register(std::sync::Arc::new(TranslationAttempts {
        root: runtime_root.join("subtitle-translation"),
    }));
}

struct TranslationAttempts {
    root: std::path::PathBuf,
}

#[async_trait::async_trait]
impl crate::playback_cache::CacheOwner for TranslationAttempts {
    async fn candidates(&self) -> std::io::Result<Vec<crate::playback_cache::CacheCandidate>> {
        let mut entries = match tokio::fs::read_dir(&self.root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut candidates = Vec::new();
        while let Some(entry) = entries.next_entry().await? {
            let metadata = tokio::fs::symlink_metadata(entry.path()).await?;
            if metadata.is_dir() && entry.file_name().to_string_lossy().starts_with("attempt-") {
                candidates.push(crate::playback_cache::CacheCandidate {
                    path: entry.path(),
                    last_used: metadata
                        .modified()
                        .unwrap_or(std::time::SystemTime::UNIX_EPOCH),
                });
            }
        }
        Ok(candidates)
    }

    async fn evict(
        &self,
        candidate: &crate::playback_cache::CacheCandidate,
    ) -> std::io::Result<bool> {
        if candidate.path.parent() != Some(self.root.as_path()) {
            return Ok(false);
        }
        let Some(name) = candidate
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| name.starts_with("attempt-"))
        else {
            return Ok(false);
        };
        match plurx_core::fs_secure::remove_bounded_directory_tree_child(&self.root, name, 64, 2)
            .await
        {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

#[cfg(unix)]
fn constrain_child_file(command: &mut tokio::process::Command, bytes: u64) {
    // SAFETY: the child hook performs only async-signal-safe libc operations.
    unsafe {
        command.pre_exec(move || {
            let mut limit = std::mem::MaybeUninit::<libc::rlimit>::uninit();
            if libc::getrlimit(libc::RLIMIT_FSIZE, limit.as_mut_ptr()) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let mut limit = limit.assume_init();
            limit.rlim_cur = limit.rlim_cur.min(bytes as libc::rlim_t);
            if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(unix)]
fn scratch_allowance(engine: &Engine, fixture_bytes: u64) -> u64 {
    let engine_bytes = if cfg!(target_os = "macos") {
        engine.identity.size
    } else {
        0
    };
    MAX_PCM_BYTES
        .saturating_add(256 * 1024)
        .saturating_add(engine_bytes)
        .saturating_add(fixture_bytes)
}

#[cfg(unix)]
#[derive(Debug)]
struct ClockObservation {
    raw_first_sample: i64,
    anchor_sample: i64,
    samples: i64,
}

#[cfg(unix)]
fn log_integer(line: &str, key: &str) -> Option<i64> {
    let (_, tail) = line.split_once(key)?;
    tail.split_whitespace().next()?.parse().ok()
}

/// FFmpeg logs frame records and side-data continuations under the same
/// ashowinfo instance. Only records beginning with `n:` carry clock evidence.
/// Malformed frame records remain selected and fail parsing.
#[cfg(unix)]
fn clock_frame_record(line: &[u8]) -> bool {
    let instance = [
        b"[Parsed_ashowinfo_1 ".as_slice(),
        b"[Parsed_ashowinfo_6 ".as_slice(),
    ]
    .iter()
    .any(|marker| line.starts_with(marker));
    instance
        && line
            .windows(2)
            .rposition(|part| part == b"] ")
            .is_some_and(|end| line[end + 2..].starts_with(b"n:"))
}

/// Whether [`super::input_clock_tolerance`] measured a 1 ms container clock, as
/// Matroska's. Finer ones, such as 1/8000, round too little to need more room.
#[cfg(unix)]
fn millisecond_clock(input_tolerance_samples: i64) -> bool {
    input_tolerance_samples >= 33
}

/// How far sound may be moved, in 16 kHz samples, where a soundtrack changes its
/// sample rate or channels: the 10 ms a window's clock may be off anyway.
#[cfg(unix)]
const MAX_FORMAT_CHANGE_SAMPLES: i64 = RATE / 100;

/// The clock of one decoded window, read from the decoder's log one line at a
/// time. A codec with short frames logs far more than is worth keeping
/// (TrueHD's 40-sample frames make 1,200 records per second of audio at each
/// filter), and the clock only needs the running totals.
#[cfg(unix)]
struct ClockObserver {
    begin: i64,
    end: i64,
    input_tolerance_samples: i64,
    raw_first: Option<i64>,
    raw_previous: Option<(i64, i64, i64)>,
    raw_samples: i128,
    /// The timestamp the sample count starts from: the first in the current
    /// sound format, or the first after missing sound.
    count_from: i64,
    /// Samples the source skipped, written as silence.
    missing: i64,
    /// The current sound format, as logged.
    format: String,
    /// The next output frame is the first after a change of format.
    format_changed: bool,
    anchor: Option<i64>,
    next: Option<i64>,
    samples: i64,
    /// The first line that refused the window; later lines change nothing.
    /// Which check and its numbers go to the node log; the code ends the message.
    refused: Option<String>,
}

#[cfg(unix)]
impl ClockObserver {
    fn new(begin: i64, end: i64, input_tolerance_samples: i64) -> Self {
        Self {
            begin,
            end,
            input_tolerance_samples,
            raw_first: None,
            raw_previous: None,
            raw_samples: 0,
            count_from: 0,
            missing: 0,
            format: String::new(),
            format_changed: false,
            anchor: None,
            next: None,
            samples: 0,
            refused: None,
        }
    }

    /// How far a raw timestamp may sit from the sample count, in 16 kHz samples
    /// times the source rate.
    ///
    /// Two container ticks are not enough for a millisecond clock. Some muxers
    /// advance it by a truncated frame duration for a group of frames and then
    /// correct it: DTS (10.67 ms a frame) steps 10 ms seven times and then 15 or
    /// 16, almost 5 ms off with every frame there. A lost or repeated frame
    /// moves the clock by a whole frame, so half of one tells the two apart. The
    /// filter for such clocks counts up to the same limit.
    /// Frames too short for that keep the two ticks. The cap bounds the error a
    /// window can carry, whatever its cause, to 10 ms where frames are long.
    fn raw_tolerance(&self, frame: i64, rate: i128) -> i128 {
        const CAP: i128 = RATE as i128 / 100;
        let ticks = i128::from(self.input_tolerance_samples) * rate;
        if !millisecond_clock(self.input_tolerance_samples) {
            return ticks;
        }
        let half_frame = i128::from(frame) * i128::from(RATE) / 2;
        ticks.max(half_frame.min(CAP * rate))
    }

    fn line(&mut self, line: &[u8]) {
        if self.refused.is_none() && clock_frame_record(line) {
            self.refused = self.record(line).err();
        }
    }

    fn record(&mut self, line: &[u8]) -> Result<(), String> {
        const UNSUPPORTED: &str = "unreadable clock record: source_clock_unsupported";
        let line = std::str::from_utf8(line).map_err(|_| "decode_failed")?;
        // asettb is explicitly1/16000 before either observed filter. Raw
        // source rate may differ; its pts already uses this declared timebase.
        if line.contains("Parsed_ashowinfo_1 ") {
            let pts = log_integer(line, " pts:").ok_or(UNSUPPORTED)?;
            let count = log_integer(line, " nb_samples:")
                .filter(|n| (1..=1_000_000).contains(n))
                .ok_or(UNSUPPORTED)?;
            let rate = log_integer(line, " rate:")
                .filter(|n| (8_000..=384_000).contains(n))
                .ok_or(UNSUPPORTED)?;
            if !(-14_400_000 * 16..=14_400_000 * 16).contains(&pts) {
                return Err(UNSUPPORTED.into());
            }
            self.raw_first.get_or_insert(pts);
            let format = line
                .split_once(" fmt:")
                .and_then(|(_, tail)| tail.split_once(" nb_samples:"))
                .map_or("", |(format, _)| format);
            if self.format != format {
                // FFmpeg builds the filters anew here, so the count starts over.
                // The sound itself has to run on.
                if let Some((previous, count, rate)) = self.raw_previous {
                    let off = pts - previous - count * RATE / rate;
                    if off.abs() > MAX_FORMAT_CHANGE_SAMPLES {
                        return Err(format!(
                            "source audio at sample {pts} is {off} off where its format \
                             changes, limit {MAX_FORMAT_CHANGE_SAMPLES}: source_clock_unsupported"
                        ));
                    }
                    self.format_changed = true;
                }
                self.format = format.to_owned();
                self.raw_previous = None;
                self.raw_samples = 0;
            }
            if self.raw_previous.is_none() {
                self.count_from = pts;
            }
            if let Some((previous, previous_count, previous_rate)) = self.raw_previous {
                let rate_scale = i128::from(rate);
                let tolerance = self.raw_tolerance(count.max(previous_count), rate_scale);
                let step = i128::from(pts - previous) * rate_scale;
                let expected_step = i128::from(previous_count) * i128::from(RATE);
                let elapsed = i128::from(pts - self.count_from) * rate_scale;
                let expected_elapsed = self.raw_samples * i128::from(RATE);
                let step_off = step - expected_step;
                let elapsed_off = elapsed - expected_elapsed;
                let cumulative = self.input_tolerance_samples > 1;
                // Sound may not run back over what was heard, in one jump or in
                // a run of individually small ones.
                if rate != previous_rate
                    || step < 0
                    || step_off < -tolerance
                    || (cumulative && elapsed_off < -tolerance)
                {
                    return Err(format!(
                        "source audio at sample {pts} is {} from the last frame and {} from \
                         the first off the sample count, limit {} (rate {previous_rate} to \
                         {rate}): source_clock_unsupported",
                        step_off / rate_scale,
                        elapsed_off / rate_scale,
                        tolerance / rate_scale,
                    ));
                }
                // A jump ahead is sound the file does not have, or container
                // damage FFmpeg read past. The filter writes silence there, and
                // both go on counting from the new timestamp.
                let ahead = if cumulative { elapsed_off } else { step_off };
                if ahead > tolerance {
                    self.missing += i64::try_from(ahead / rate_scale).unwrap_or(i64::MAX);
                    self.count_from = pts;
                    self.raw_samples = 0;
                }
            }
            self.raw_samples += i128::from(count);
            self.raw_previous = Some((pts, count, rate));
        }
        if !line.contains("Parsed_ashowinfo_6 ") {
            return Ok(());
        }
        let pts = log_integer(line, " pts:").ok_or(UNSUPPORTED)?;
        let count = log_integer(line, " nb_samples:")
            .filter(|n| *n > 0)
            .ok_or(UNSUPPORTED)?;
        // The old filters keep back a last few samples where the format changes.
        // The sound is written without that hole, so however often it happens,
        // what follows may not leave its place by more than the limit.
        let changed = std::mem::take(&mut self.format_changed);
        let place = self.anchor.unwrap_or(pts) + self.samples;
        if log_integer(line, " rate:") != Some(RATE)
            || pts < self.begin
            || pts >= self.end
            || self
                .next
                .is_some_and(|expected| pts != expected && !changed)
            || (pts - place).abs() > MAX_FORMAT_CHANGE_SAMPLES
        {
            return Err(format!(
                "decoded audio at sample {pts}, expected {:?} in {}..{}: source_clock_unsupported",
                self.next, self.begin, self.end
            ));
        }
        self.anchor.get_or_insert(pts);
        self.samples = self.samples.checked_add(count).ok_or("decode_failed")?;
        self.next = Some(pts.checked_add(count).ok_or("decode_failed")?);
        Ok(())
    }

    fn finish(&self, audio_start: i64) -> Result<ClockObservation, StoreError> {
        if let Some(reason) = &self.refused {
            return Err(failure(reason));
        }
        let (begin, end) = (self.begin, self.end);
        let raw_first = self
            .raw_first
            .ok_or_else(|| failure("source_clock_unsupported"))?;
        let anchor = self.anchor.ok_or_else(|| failure("decode_failed"))?;
        // Never manufacture missing speech by padding an input seek that started
        // after the requested window. Only the selected stream's verified leading
        // delay can justify padding; its rational source anchor stays authoritative.
        // Padding is legitimate only before the selected stream's measured start.
        // A later input seek overshoot is still refused, as are overlaps above.
        let delayed_start = begin < audio_start && (raw_first - audio_start).abs() <= 1;
        if (raw_first > begin && !delayed_start)
            || anchor != begin
            || self.next.is_none_or(|n| n > end)
        {
            return Err(StoreError::Task(format!(
                "window {begin}..{end} with audio from {audio_start} read from {raw_first} and \
                 kept {anchor}..{:?}: source_clock_unsupported",
                self.next
            )));
        }
        if self.missing > 0 {
            tracing::info!(
                begin_ms = begin / (RATE / 1_000),
                missing_ms = self.missing / (RATE / 1_000),
                "subtitle window audio has holes, kept as silence"
            );
        }
        Ok(ClockObservation {
            raw_first_sample: raw_first,
            anchor_sample: anchor,
            samples: self.samples,
        })
    }
}

#[cfg(unix)]
fn inspect_pcm(
    held: &mut std::fs::File,
    clock: &ClockObservation,
    core_begin_sample: i64,
    core_end_sample: i64,
    cancel: &CancellationToken,
) -> Result<bool, StoreError> {
    interrupted(cancel)?;
    let size = held.metadata().map_err(|_| failure("decode_failed"))?.len();
    if !(46..=MAX_PCM_BYTES).contains(&size) {
        return Err(failure("decode_failed"));
    }
    held.seek(SeekFrom::Start(0))
        .map_err(|_| failure("decode_failed"))?;
    let mut header = [0_u8; 12];
    held.read_exact(&mut header)
        .map_err(|_| failure("decode_failed"))?;
    if &header[..4] != b"RIFF"
        || &header[8..] != b"WAVE"
        || u64::from(u32::from_le_bytes(header[4..8].try_into().expect("header"))) + 8 != size
    {
        return Err(failure("decode_failed"));
    }
    let mut position = 12_u64;
    let mut format = false;
    let mut data = false;
    let mut signal = false;
    for _ in 0..64 {
        interrupted(cancel)?;
        if position == size {
            return if format && data {
                Ok(signal)
            } else {
                Err(failure("decode_failed"))
            };
        }
        if size - position < 8 {
            return Err(failure("decode_failed"));
        }
        let mut chunk = [0_u8; 8];
        held.read_exact(&mut chunk)
            .map_err(|_| failure("decode_failed"))?;
        let length = u64::from(u32::from_le_bytes(chunk[4..8].try_into().expect("chunk")));
        let stop = position
            .checked_add(8)
            .and_then(|n| n.checked_add(length))
            .and_then(|n| n.checked_add(length % 2))
            .filter(|n| *n <= size)
            .ok_or_else(|| failure("decode_failed"))?;
        match &chunk[..4] {
            b"fmt " => {
                if format || data || length != 16 {
                    return Err(failure("decode_failed"));
                }
                let mut fmt = [0_u8; 16];
                held.read_exact(&mut fmt)
                    .map_err(|_| failure("decode_failed"))?;
                if fmt != [1, 0, 1, 0, 128, 62, 0, 0, 0, 125, 0, 0, 2, 0, 16, 0] {
                    return Err(failure("decode_failed"));
                }
                format = true;
            }
            b"data" => {
                if !format
                    || data
                    || length == 0
                    || length % 2 != 0
                    || i64::try_from(length / 2).ok() != Some(clock.samples)
                    || core_begin_sample < clock.anchor_sample
                    || core_end_sample > clock.anchor_sample + clock.samples
                {
                    return Err(failure("decode_failed"));
                }
                data = true;
                let mut at = 0_u64;
                let mut buffer = [0_u8; 128 * 1024];
                while at < length {
                    interrupted(cancel)?;
                    let count = usize::try_from((length - at).min(buffer.len() as u64))
                        .map_err(|_| failure("decode_failed"))?;
                    held.read_exact(&mut buffer[..count])
                        .map_err(|_| failure("decode_failed"))?;
                    for (ordinal, pair) in buffer[..count].chunks_exact(2).enumerate() {
                        let sample = clock.anchor_sample + (at / 2) as i64 + ordinal as i64;
                        if sample >= core_begin_sample && sample < core_end_sample && pair != [0, 0]
                        {
                            signal = true;
                        }
                    }
                    at += count as u64;
                }
            }
            _ => {}
        }
        held.seek(SeekFrom::Start(stop))
            .map_err(|_| failure("decode_failed"))?;
        position = stop;
    }
    Err(failure("decode_failed"))
}

async fn phase(
    fence: &JobFence,
    phase: plurx_core::store::background_jobs_transcription::SubtitlePhase,
    cancel: &CancellationToken,
) -> Result<(), StoreError> {
    let valid = tokio::select! {
        () = cancel.cancelled() => return Err(failure("worker_interrupted")),
        result = tokio::time::timeout(Duration::from_secs(2), fence.observe_subtitle(phase)) => {
            result.map_err(|_| failure("worker_interrupted"))??
        }
    };
    if valid {
        Ok(())
    } else {
        Err(failure("worker_interrupted"))
    }
}

/// What every child [`child_output_on`] launches is, and so what a sealed GPU
/// child registers before its confinement.
#[cfg(unix)]
const CHILD_WORK: plurx_core::process::ChildWork =
    plurx_core::process::ChildWork::background("progressive subtitle translation");

#[cfg(unix)]
async fn child_output(
    command: &mut tokio::process::Command,
    wall: Duration,
    limit: usize,
    inference: bool,
) -> Result<plurx_core::process::bounded::Output, StoreError> {
    child_output_on(command, RecognizerDevice::Cpu, None, wall, limit, inference).await
}

/// [`child_output`] for a recognizer run, adding what its device needs to the
/// otherwise empty environment.
#[cfg(unix)]
async fn child_output_on(
    command: &mut tokio::process::Command,
    device: RecognizerDevice,
    shader_cache: Option<&Path>,
    wall: Duration,
    limit: usize,
    inference: bool,
) -> Result<plurx_core::process::bounded::Output, StoreError> {
    let spawned = std::time::Instant::now();
    let output = plurx_core::process::bounded::output_command_bundle_env(
        command,
        wall,
        limit,
        CHILD_WORK,
        &device.environment(shader_cache),
    )
    .await
    .map_err(|error| {
        failure(match error.kind() {
            std::io::ErrorKind::Interrupted => "worker_interrupted",
            std::io::ErrorKind::TimedOut if inference => "inference_timeout",
            _ if inference => "inference_failed",
            _ => "decode_failed",
        })
    })?;
    if inference {
        crate::subtitle_models::selection::record_recognizer_run(spawned.elapsed(), &output.stderr);
    }
    if output.status.success() {
        Ok(output)
    } else {
        Err(failure(if inference {
            super::recognizer_exit(device, output.status, &output.stderr)
        } else {
            "decode_failed"
        }))
    }
}

#[cfg(unix)]
async fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, StoreError> {
    let file = plurx_core::fs_secure::open_read_nofollow(path)
        .await
        .map_err(|_| failure("output_invalid"))?;
    if !file
        .metadata()
        .await
        .map_err(|_| failure("output_invalid"))?
        .is_file()
    {
        return Err(failure("output_invalid"));
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| failure("output_invalid"))?;
    if bytes.len() > limit {
        Err(failure("segment_too_large"))
    } else {
        Ok(bytes)
    }
}

fn failure(reason: &str) -> StoreError {
    StoreError::Task(reason.into())
}

fn interrupted(cancel: &CancellationToken) -> Result<(), StoreError> {
    if cancel.is_cancelled() {
        Err(failure("worker_interrupted"))
    } else {
        Ok(())
    }
}

/// The node-local revision key of a held source: who attested it (this node
/// and boot), which object it held (the complete local identity) and which
/// catalogue revision named it. It proves nothing beyond this boot.
pub(crate) fn local_revision_key(
    node_id: &str,
    boot_id: &str,
    identity: FileIdentity,
    revision: &SourceRevision,
) -> Result<String, StoreError> {
    plurx_core::store::subtitle_translation::digest(&serde_json::json!({
        "kind": "plurx-local-source-v1",
        "node_id": node_id,
        "boot_id": boot_id,
        "identity": artifacts::identity_key(identity),
        "source": revision,
    }))
}

/// A held source, its complete local identity, and the authoritative revision
/// that named it. A scanner/sample attestation cannot construct this.
///
/// Every held source carries this boot's local revision key. Its complete
/// content digest is known once a full hash of the held object finished,
/// either before binding (`verify_source`) or by background promotion.
pub(crate) struct VerifiedSource {
    fence: SourceFence,
    identity: FileIdentity,
    revision: SourceRevision,
    local_key: String,
    content: std::sync::OnceLock<String>,
}

impl VerifiedSource {
    /// This boot's local revision key for the held object.
    pub(crate) fn local_key(&self) -> &str {
        &self.local_key
    }

    /// The complete content digest of the held object, once hashed.
    pub(crate) fn content_sha256(&self) -> Option<&str> {
        self.content.get().map(String::as_str)
    }

    /// Record the complete digest of the held object. The caller hashed
    /// exactly this held identity to its end.
    pub(crate) fn set_content_sha256(&self, sha256: String) {
        let _ = self.content.set(sha256);
    }

    /// Whether this held source alone proves an asset keyed by `key` under
    /// `proof`: a full-digest key needs the complete digest, a local key this
    /// boot's own attestation. A promoted key this boot joined is the
    /// runtime's record (`Runtime::vouches`), kept per file across re-holds.
    pub(crate) fn vouches(&self, proof: SourceProofKind, key: &str) -> bool {
        match proof {
            SourceProofKind::Sha256 => self.content_sha256() == Some(key),
            SourceProofKind::Local => self.local_key == key,
        }
    }

    fn held(
        boot: super::WorkerBoot<'_>,
        fence: SourceFence,
        identity: FileIdentity,
        revision: SourceRevision,
    ) -> Result<Self, StoreError> {
        Ok(Self {
            local_key: local_revision_key(boot.node_id, boot.boot_id, identity, &revision)?,
            fence,
            identity,
            revision,
            content: std::sync::OnceLock::new(),
        })
    }

    pub(crate) fn identity(&self) -> FileIdentity {
        self.identity
    }

    pub(crate) fn revision(&self) -> &SourceRevision {
        &self.revision
    }

    pub(crate) fn object_version(&self) -> &str {
        self.fence.object_version()
    }

    /// Whether the held source is still the verified object. Both reads are
    /// `fstat`s of a media descriptor, so they wait on the media bound.
    pub(crate) async fn unchanged(&self) -> bool {
        self.fence.unchanged().await
            && plurx_core::media_io::identity(&self.fence.handle)
                .await
                .ok()
                == Some(self.identity)
    }

    /// Whether the held object is still the catalogued revision at its path.
    /// The path is reopened without expecting the held object's version, so
    /// another object now at the path reads as `source_changed`, not as an
    /// unavailable source that a later pass would retry forever.
    pub(crate) async fn recheck(
        &self,
        store: &dyn plurx_core::store::Store,
        file: &MediaFile,
        cancel: &CancellationToken,
    ) -> Result<(), StoreError> {
        interrupted(cancel)?;
        if !self.unchanged().await {
            return Err(failure("source_changed"));
        }
        check_revision(store, file, &self.revision, cancel).await?;
        let current = tokio::select! {
            () = cancel.cancelled() => return Err(failure("worker_interrupted")),
            opened = tokio::time::timeout(Duration::from_secs(2),
                open_source_playback_fence(file, None)) => {
                opened.map_err(|_| failure("worker_source_unavailable"))?
                    .map_err(|_| failure("worker_source_unavailable"))?
            }
        };
        if current.object_version() != self.fence.object_version()
            || plurx_core::media_io::identity(&current.handle).await.ok() != Some(self.identity)
        {
            return Err(failure("source_changed"));
        }
        interrupted(cancel)
    }
}

fn revision_matches(file: &MediaFile, expected: &SourceRevision) -> bool {
    file.id == expected.file_id
        && file.size == expected.source_size
        && file.mtime == expected.source_mtime
        && expected.source_size > 0
}

async fn check_revision(
    store: &dyn plurx_core::store::Store,
    file: &MediaFile,
    expected: &SourceRevision,
    cancel: &CancellationToken,
) -> Result<(), StoreError> {
    if !revision_matches(file, expected) {
        return Err(failure("source_changed"));
    }
    let current = tokio::select! {
        () = cancel.cancelled() => return Err(failure("worker_interrupted")),
        result = tokio::time::timeout(Duration::from_secs(2), store.get_file(expected.file_id)) => {
            result.map_err(|_| failure("worker_source_unavailable"))??
        }
    };
    match current {
        Some(current) if revision_matches(&current, expected) && current.path == file.path => {
            Ok(())
        }
        _ => Err(failure("source_changed")),
    }
}

/// Resumable full-content hashing. The producer and read-only attestation use
/// exactly the same byte count, held identity and cancellation checks.
pub(crate) struct SourceHash {
    held: std::fs::File,
    expected: FileIdentity,
    hash: Sha256,
    bytes: u64,
}
impl SourceHash {
    pub(crate) fn new(mut held: std::fs::File, expected: FileIdentity) -> Result<Self, StoreError> {
        if plurx_core::media_io::identity_in_place(&held).ok() != Some(expected) {
            return Err(failure("source_changed"));
        }
        held.seek(SeekFrom::Start(0))
            .map_err(|_| failure("worker_source_unavailable"))?;
        Ok(Self {
            held,
            expected,
            hash: Sha256::new(),
            bytes: 0,
        })
    }
    /// One bounded I/O operation; the caller can relinquish CPU between chunks
    /// without discarding the held file position or already verified prefix.
    #[cfg(test)]
    pub(crate) fn step(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, StoreError> {
        self.step_with_limit(cancel, 128 * 1024)
    }
    pub(crate) fn step_budgeted(
        &mut self,
        cancel: &CancellationToken,
        budget: &crate::background_jobs::SourceReadBudget,
    ) -> Result<Option<String>, StoreError> {
        let limit = budget
            .allowance_blocking(128 * 1024, cancel)
            .map_err(|_| failure("worker_interrupted"))?;
        self.step_with_limit(cancel, limit)
    }
    fn step_with_limit(
        &mut self,
        cancel: &CancellationToken,
        limit: usize,
    ) -> Result<Option<String>, StoreError> {
        interrupted(cancel)?;
        let mut buffer = [0_u8; 128 * 1024];
        let limit = limit.min(buffer.len());
        if limit == 0 {
            return Err(failure("worker_source_unavailable"));
        }
        let length = self
            .held
            .read(&mut buffer[..limit])
            .map_err(|_| failure("worker_source_unavailable"))?;
        // Commit this settled read into the prefix before the async owner
        // observes late cancellation and caches the paused continuation. The
        // file cursor and byte count must advance together exactly once.
        if length == 0 {
            if self.bytes != self.expected.size
                || plurx_core::media_io::identity_in_place(&self.held).ok() != Some(self.expected)
            {
                return Err(failure("source_changed"));
            }
            return Ok(Some(hex::encode(self.hash.clone().finalize())));
        }
        self.bytes = self
            .bytes
            .checked_add(length as u64)
            .ok_or_else(|| failure("source_changed"))?;
        if self.bytes > self.expected.size {
            return Err(failure("source_changed"));
        }
        self.hash.update(&buffer[..length]);
        Ok(None)
    }
}
#[cfg(test)]
fn hash_source(
    held: std::fs::File,
    expected: FileIdentity,
    cancel: &CancellationToken,
) -> Result<String, StoreError> {
    let mut hash = SourceHash::new(held, expected)?;
    interrupted(cancel)?;
    loop {
        if let Some(digest) = hash.step(cancel)? {
            return Ok(digest);
        }
    }
}

/// A background source hash that playback pressure, a waiting reader or a
/// demanded promotion interrupted. The held fence and its verified prefix
/// resume on the next attempt for the same object: a viewer playing the same
/// root keeps interrupting the hash, so restarting at byte zero would never
/// finish.
pub(crate) struct PausedVerification {
    revision: SourceRevision,
    fence: SourceFence,
    identity: FileIdentity,
    hash: SourceHash,
}

impl PausedVerification {
    pub(crate) fn new(
        revision: SourceRevision,
        fence: SourceFence,
        identity: FileIdentity,
        hash: SourceHash,
    ) -> Self {
        Self {
            revision,
            fence,
            identity,
            hash,
        }
    }
    pub(crate) fn identity(&self) -> FileIdentity {
        self.identity
    }
    pub(crate) fn into_parts(self) -> (SourceFence, SourceHash) {
        (self.fence, self.hash)
    }
    pub(crate) fn revision(&self) -> &SourceRevision {
        &self.revision
    }
    pub(crate) fn hashed_bytes(&self) -> u64 {
        self.hash.bytes
    }
}

/// Node-local attestation of the source in milliseconds: the held object,
/// its complete local identity and the catalogue revision that names it. It
/// reads no content. The complete digest follows in the background
/// (`super::promotion`): it promotes a provisional asset, or re-proves the
/// digest an asset already records.
pub(crate) async fn attest_local_source(
    execution: Execution<'_>,
    file: &MediaFile,
    expected: &SourceRevision,
    fence: &JobFence,
    cancel: &CancellationToken,
) -> Result<VerifiedSource, StoreError> {
    use plurx_core::store::background_jobs_transcription::SubtitlePhase;
    expected.validate()?;
    interrupted(cancel)?;
    check_revision(execution.store, file, expected, cancel).await?;
    phase(fence, SubtitlePhase::CheckingSource, cancel).await?;
    hold_local_source(execution.store, execution.boot, file, expected, cancel).await
}

/// Hold the catalogued source and attest it for this node and boot, outside
/// any job: the same held object, identity and revision checks as
/// [`attest_local_source`], so the same object yields the same local key.
pub(crate) async fn hold_local_source(
    store: &dyn plurx_core::store::Store,
    boot: super::WorkerBoot<'_>,
    file: &MediaFile,
    expected: &SourceRevision,
    cancel: &CancellationToken,
) -> Result<VerifiedSource, StoreError> {
    expected.validate()?;
    interrupted(cancel)?;
    check_revision(store, file, expected, cancel).await?;
    let source = tokio::select! {
        () = cancel.cancelled() => return Err(failure("worker_interrupted")),
        opened = tokio::time::timeout(Duration::from_secs(2), open_source_playback_fence(file, None)) => {
            opened.map_err(|_| failure("worker_source_unavailable"))?
                .map_err(|_| failure("worker_source_unavailable"))?
        }
    };
    let identity = plurx_core::media_io::identity(&source.handle)
        .await
        .map_err(|_| failure("worker_source_unavailable"))?;
    if u64::try_from(expected.source_size).ok() != Some(identity.size) {
        return Err(failure("source_changed"));
    }
    let attested = VerifiedSource::held(boot, source, identity, expected.clone())?;
    attested.recheck(store, file, cancel).await?;
    Ok(attested)
}

#[cfg(unix)]
fn timestamp_ms(value: &str) -> Result<i64, StoreError> {
    let invalid = || failure("output_invalid");
    let parts: Vec<_> = value.split(':').collect();
    if parts.len() != 3 || !(2..=6).contains(&parts[0].len()) || parts[1].len() != 2 {
        return Err(invalid());
    }
    let seconds: Vec<_> = parts[2].split('.').collect();
    if seconds.len() != 2 || seconds[0].len() != 2 || seconds[1].len() != 3 {
        return Err(invalid());
    }
    let number = |s: &str| -> Result<i64, StoreError> {
        if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
            return Err(invalid());
        }
        s.parse().map_err(|_| invalid())
    };
    let (hours, minutes, seconds, millis) = (
        number(parts[0])?,
        number(parts[1])?,
        number(seconds[0])?,
        number(seconds[1])?,
    );
    if minutes >= 60 || seconds >= 60 || millis % 10 != 0 {
        return Err(invalid());
    }
    hours
        .checked_mul(3_600_000)
        .and_then(|n| n.checked_add(minutes * 60_000 + seconds * 1_000 + millis))
        .ok_or_else(invalid)
}

/// Cues this core owns, plus how many valid cues the recognizer returned for
/// the whole decoded window (core and context).
#[cfg(unix)]
struct OwnedCues {
    cues: Vec<TranslationCue>,
    recognized: usize,
}

/// A signal-bearing core's result. An empty recognizer result over decoded
/// speech has not established silence, so it stays a failure. When the
/// recognizer did return cues but every one lies in this window's left or
/// right context, it attributed that speech to the neighbouring cores, whose
/// own windows cover it as their core; this core owns no cue, which is a valid
/// empty result. At the source's first and last core there is no context on
/// the outer side, so nothing can be attributed past the file's ends.
#[cfg(unix)]
fn signal_core_cues(owned: OwnedCues, vad_empty: bool) -> Result<Vec<TranslationCue>, StoreError> {
    if owned.recognized == 0 && !vad_empty {
        return Err(failure("output_invalid"));
    }
    Ok(owned.cues)
}

/// Whether a cue holds no speech, only the recognizer's name for a sound:
/// `*music*`, `[Music]`, `(laughing)`, or bare note signs. Speech detection
/// lets some music and noise through, and the recognizer labels it, often for
/// a whole core. Sung words between note signs are speech.
#[cfg(unix)]
fn sound_label(text: &str) -> bool {
    let mut rest = text;
    loop {
        rest = rest
            .trim_start_matches(|c: char| c.is_whitespace() || "♪♫♬♩🎵🎶-–—.,;:!?…\"'".contains(c));
        let Some(open) = rest.chars().next() else {
            return true;
        };
        let close = match open {
            '[' => ']',
            '(' => ')',
            '*' => '*',
            '（' => '）',
            '【' => '】',
            _ => return false,
        };
        let inside = &rest[open.len_utf8()..];
        let Some(end) = inside.find(close) else {
            return false;
        };
        rest = &inside[end + close.len_utf8()..];
    }
}

/// Intersect time domains only. Complete cue text is retained literally, and a
/// cue that only names a sound is left out; this never promises word alignment
/// or silently deduplicates repeated speech.
#[cfg(unix)]
fn owned_cues(
    vtt: &str,
    asset_id: &str,
    core_index: i64,
    anchor_sample: i64,
    decoded_samples: i64,
    core_begin_ms: i64,
    core_end_ms: i64,
) -> Result<OwnedCues, StoreError> {
    if vtt.len() > 256 * 1024 || !vtt.starts_with("WEBVTT\n") || vtt.contains('\r') {
        return Err(failure("output_invalid"));
    }
    let decoded_end = anchor_sample
        .checked_add(decoded_samples)
        .ok_or_else(|| failure("output_invalid"))?;
    let begin = core_begin_ms
        .checked_mul(RATE / 1_000)
        .ok_or_else(|| failure("output_invalid"))?;
    let end = core_end_ms
        .checked_mul(RATE / 1_000)
        .ok_or_else(|| failure("output_invalid"))?;
    if anchor_sample < 0 || decoded_samples <= 0 || end <= begin || anchor_sample > begin {
        return Err(failure("source_clock_unsupported"));
    }
    let mut previous_start = None;
    let mut cues = Vec::new();
    let mut recognized = 0usize;
    let mut blocks = vtt.split("\n\n");
    if blocks.next() != Some("WEBVTT") {
        return Err(failure("output_invalid"));
    }
    for block in blocks {
        if block.trim().is_empty() {
            continue;
        }
        let mut lines = block.lines();
        let first = lines.next().ok_or_else(|| failure("output_invalid"))?;
        let timing = if first.contains(" --> ") {
            first
        } else {
            if first.is_empty() || first.len() > 128 || first.chars().any(char::is_control) {
                return Err(failure("output_invalid"));
            }
            lines.next().ok_or_else(|| failure("output_invalid"))?
        };
        let (from, to) = timing
            .split_once(" --> ")
            .ok_or_else(|| failure("output_invalid"))?;
        let (from, to) = (timestamp_ms(from)?, timestamp_ms(to)?);
        if to <= from || previous_start.is_some_and(|p| from < p) {
            return Err(failure("output_invalid"));
        }
        previous_start = Some(from);
        let text = lines.collect::<Vec<_>>().join("\n");
        if text.trim().is_empty()
            || text.len() > 4_096
            || text
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t')
        {
            return Err(failure("output_invalid"));
        }
        let absolute = |ms: i64| {
            ms.checked_mul(RATE / 1_000)
                .and_then(|sample| anchor_sample.checked_add(sample))
                .ok_or_else(|| failure("output_invalid"))
        };
        // A cue past the decoded audio is not speech any core can own.
        if absolute(from)? < decoded_end {
            recognized += 1;
        }
        // Counted above, because the recognizer did answer; shown to nobody.
        if sound_label(&text) {
            continue;
        }
        let start = absolute(from)?.max(begin);
        let stop = absolute(to)?.min(end).min(decoded_end);
        if stop <= start {
            continue;
        }
        let (start_ms, end_ms) = (start / (RATE / 1_000), stop / (RATE / 1_000));
        if end_ms <= start_ms {
            continue;
        }
        if cues.len() >= MAX_TRANSLATION_CUES {
            return Err(failure("segment_too_large"));
        }
        cues.push(TranslationCue {
            cue_id: cue_id(asset_id, core_index, cues.len(), start_ms, end_ms, &text)?,
            start_ms,
            end_ms,
            text,
        });
    }
    // An actually decoded digital-silent core may use empty coverage, but an
    // empty recognizer result over speech is not established silence. The
    // caller owns that distinction and must not turn failures into coverage.
    Ok(OwnedCues { cues, recognized })
}

#[cfg(unix)]
fn rewind(file: &std::fs::File) -> Result<(), StoreError> {
    let mut reader = file;
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|_| failure("worker_source_unavailable"))?;
    Ok(())
}

/// Capture the selected tool once, preserving explicit overrides while
/// resolving ordinary PATH defaults before the clean child environment drops
/// PATH. Resolution/hashing owns no child; cancellation is checked after it
/// joins so a cancelled request cannot proceed to launch.
#[cfg(unix)]
async fn media_program(
    program: &str,
    cancel: &CancellationToken,
) -> Result<std::path::PathBuf, StoreError> {
    interrupted(cancel)?;
    let captured = crate::ffmpeg::EncodedExecutable::capture_program(program).await;
    interrupted(cancel)?;
    captured
        .map(|executable| executable.path)
        .map_err(|_| failure("engine_unavailable"))
}

// An unavailable byte grant can interrupt HTTP before the periodic
// pressure check may wake up. Signal the same attempt before FFmpeg sees EOF.
#[cfg(unix)]
struct TranslationBudget {
    inner: Arc<dyn crate::source_budget::SourceBudget>,
    attempt: CancellationToken,
}

#[cfg(unix)]
#[async_trait::async_trait]
impl crate::source_budget::SourceBudget for TranslationBudget {
    async fn allowance(&self, want: usize) -> Result<usize, String> {
        self.inner
            .allowance(want)
            .await
            .inspect_err(|_| self.attempt.cancel())
    }
}

/// How long one caption read may be stopped in all before the job gives its
/// turn back and starts over. The node's one viewer lane waits meanwhile, so
/// this is short; but a film of a high bitrate, sharing its disk with playback,
/// stops for its byte quota many times in a single window.
#[cfg(target_os = "linux")]
const MAX_READ_PAUSED: Duration = Duration::from_secs(2 * 60);

/// Run one read of the title, stopping while playback reads the same disk.
///
/// Playback fills its buffer every few seconds. Ending the read each time made
/// the job start again from nothing, so a first caption took minutes while
/// anything else was playing. The child is stopped instead, its reader is given
/// back, and it goes on from the same byte. Time proved stopped does not count
/// against its time limit.
#[cfg(target_os = "linux")]
async fn read_between_playback<T>(
    cancel: &CancellationToken,
    read: impl std::future::Future<Output = Result<T, StoreError>>,
) -> Result<T, StoreError> {
    let Some(budget) = crate::background_jobs::source_budget() else {
        return read.await;
    };
    // The pause driver cancels the budget it drives when this read is
    // cancelled. The job must keep its claim to settle and be queued again.
    let budget = budget.for_one_read();
    let read = crate::background_jobs::budgeted(Arc::clone(&budget), read);
    // A driver that gives up cancels this token, which must reach the child.
    let read = plurx_core::process::bounded::cancellable(cancel.clone(), read);
    let mut outcome = None;
    let paused = crate::decode_facts::pausing_for_playback(
        plurx_core::process::bounded::SourcePauseController::new(MAX_READ_PAUSED),
        budget,
        cancel.clone(),
        // Boxed: the pause scopes would each keep a copy of the read.
        Box::pin(async {
            outcome = Some(read.await);
            Ok(())
        }),
    )
    .await;
    if let Err(error) = paused {
        tracing::debug!(%error, "a caption read could not wait for playback");
        return Err(failure("worker_interrupted"));
    }
    outcome.unwrap_or_else(|| Err(failure("worker_interrupted")))
}

/// Only Linux can prove a whole process group stopped. Elsewhere the read ends
/// and the job starts over.
#[cfg(all(unix, not(target_os = "linux")))]
async fn read_between_playback<T>(
    cancel: &CancellationToken,
    read: impl std::future::Future<Output = Result<T, StoreError>>,
) -> Result<T, StoreError> {
    let Some(budget) = crate::background_jobs::source_budget() else {
        return read.await;
    };
    let mut read = Box::pin(read);
    tokio::select! {
        result = &mut read => result,
        () = budget.wait_pressure() => { cancel.cancel(); read.await }
    }
}

/// Re-probe the held source, then use the same normalized container/audio
/// mapping advertised by options. Multiple audio tracks are selected by ordinal.
#[cfg(unix)]
async fn selected_clock(
    source: &VerifiedSource,
    ordinal: i64,
    container_ms: i64,
    cancel: &CancellationToken,
) -> Result<super::SourceClock, StoreError> {
    let read = probe_clock(source, ordinal, container_ms, cancel);
    read_between_playback(cancel, read).await
}

#[cfg(unix)]
async fn probe_clock(
    source: &VerifiedSource,
    ordinal: i64,
    container_ms: i64,
    cancel: &CancellationToken,
) -> Result<super::SourceClock, StoreError> {
    let probe = media_program(&crate::ffmpeg::ffprobe_bin(), cancel).await?;
    rewind(&source.fence.handle)?;
    let source_input = match crate::background_jobs::source_budget() {
        Some(budget) => Some(
            crate::source_input::SourceInput::open_background_held(
                SourceFence::clone_held(&source.fence.handle, source.fence.object_version())
                    .map_err(|_| failure("source_changed"))?,
                "application/octet-stream",
                Arc::new(TranslationBudget {
                    inner: budget,
                    attempt: cancel.clone(),
                }),
            )
            .await
            .map_err(|_| failure("worker_source_unavailable"))?,
        ),
        None => None,
    };
    let mut command = tokio::process::Command::new(probe);
    command.args([
        "-v",
        "error",
        "-protocol_whitelist",
        if source_input.is_some() {"file,pipe,http,tcp"} else {"file,pipe"},
        "-show_entries",
        "stream=index,codec_type,start_time,start_pts,time_base,duration:stream_tags:format=start_time",
        "-of",
        "json",
        source_input.as_ref().map_or("/dev/fd/3",|input|input.url()),
    ]);
    crate::ffmpeg::inherit_file_descriptors(&mut command, &[(&source.fence.handle, 3)]);
    let output = child_output(&mut command, Duration::from_secs(15), 1024 * 1024, false).await;
    if let Some(input) = source_input {
        input
            .close_and_wait()
            .await
            .map_err(|_| failure("worker_source_unavailable"))?;
    }
    interrupted(cancel)?;
    let output = output?;
    if output.stderr.iter().any(|byte| !byte.is_ascii_whitespace()) {
        return Err(failure(
            "the source probe reported an error: source_clock_unsupported",
        ));
    }
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|_| failure("source_clock_unsupported"))?;
    super::source_clock(&value, ordinal, container_ms).map_err(failure)
}

#[cfg(unix)]
#[derive(Clone, Copy)]
enum Purpose {
    Range,
    TranslationSelfTest,
}

#[cfg(unix)]
#[derive(Clone, Copy)]
struct Window {
    purpose: Purpose,
    core_begin_ms: i64,
    core_end_ms: i64,
    begin_ms: i64,
    end_ms: i64,
    audio_index: i64,
    audio_start_samples: i64,
    input_tolerance_samples: i64,
    /// The selected stream's advertised end. A window ending there may find
    /// the audio ending slightly earlier (see [`title_end_core`]).
    source_end_ms: Option<i64>,
}

/// The advertised end of a title's audio is a millisecond probe estimate,
/// often the container duration, and video commonly outlasts audio. At that
/// end a clean decoder EOF is the audio's real end: a core counts up to the
/// decoded end, and the rest is silence. Only audio that stops within this
/// bound of the title's end is accepted; any earlier stop still fails.
#[cfg(unix)]
const TITLE_END_SHORTFALL_SAMPLES: i64 = 2 * 16_000;

/// The core end `inspect_pcm` must see decoded: the window's own core end,
/// or the decoded end when the audio stops within the bound of the title end.
///
/// The bound is measured from the title end, not the core end, because the
/// audio can stop on either side of the last core boundary. The core before a
/// short final one then ends early too, and the final one holds no audio at
/// all: its left context proves where the audio stopped, and it is silent.
#[cfg(unix)]
fn title_end_core(window: Window, clock: &ClockObservation) -> i64 {
    let core_end = window.core_end_ms * 16;
    let decoded_end = clock.anchor_sample + clock.samples;
    // A window that stops before the title end says nothing about EOF.
    let shortfall = (window.source_end_ms == Some(window.end_ms))
        .then_some(window.end_ms * 16 - decoded_end)
        .filter(|short| *short <= TITLE_END_SHORTFALL_SAMPLES);
    match shortfall {
        Some(shortfall_samples) if clock.samples > 0 && decoded_end < core_end => {
            tracing::info!(
                shortfall_samples,
                "subtitle window audio ends before the advertised title end"
            );
            decoded_end
        }
        _ => core_end,
    }
}

/// The pinned whisper.cpp revision's include/whisper.h declares
/// WHISPER_CHUNK_SIZE=30 (306c88f4d1286aec1bf96e544632897886af5501;
/// scripts/subtitle-engine-manifest.json). A context window can need a second
/// acoustic encoder block even though its owned core is only thirty seconds.
/// Preserve the existing wall budget per block and cap the input at the
/// registered profile's core plus contexts, never at a caller-supplied limit.
#[cfg(unix)]
fn inference_budget(window: Window) -> Result<Duration, StoreError> {
    const ACOUSTIC_BLOCK_MS: i64 = 30_000;
    const SECONDS_PER_BLOCK: u64 = 120;
    let invalid = || failure("output_invalid");
    let span = window
        .end_ms
        .checked_sub(window.begin_ms)
        .filter(|span| *span > 0)
        .ok_or_else(invalid)?;
    let selected = super::profile::selected_profile();
    let maximum = i64::from(selected.core_ms)
        .checked_add(i64::from(selected.left_context_ms))
        .and_then(|span| span.checked_add(i64::from(selected.right_context_ms)))
        .ok_or_else(invalid)?;
    if window.begin_ms < 0
        || span > maximum
        || window.core_begin_ms < window.begin_ms
        || window.core_end_ms > window.end_ms
        || window
            .core_end_ms
            .checked_sub(window.core_begin_ms)
            .is_none_or(|core| core <= 0 || core > i64::from(selected.core_ms))
    {
        return Err(invalid());
    }
    let blocks = span
        .checked_add(ACOUSTIC_BLOCK_MS - 1)
        .ok_or_else(invalid)?
        / ACOUSTIC_BLOCK_MS;
    let seconds = u64::try_from(blocks)
        .map_err(|_| invalid())?
        .checked_mul(SECONDS_PER_BLOCK)
        .ok_or_else(invalid)?;
    Ok(Duration::from_secs(seconds))
}

#[cfg(unix)]
struct DecodedPcm {
    file: std::fs::File,
    identity: FileIdentity,
    clock: ClockObservation,
    has_signal: bool,
}

/// The window's samples at 16 kHz, with its source clock logged before
/// (`ashowinfo_1`) and after (`ashowinfo_6`) resampling. With a millisecond
/// input clock the samples are counted, not placed by their rounded timestamps,
/// until the two part by more than rounding. Missing sound becomes silence.
/// `delayed_start` says that the soundtrack starts inside the window, after
/// silence.
#[cfg(unix)]
fn clock_filter(
    begin_sample: i64,
    end_sample: i64,
    input_tolerance_samples: i64,
    delayed_start: bool,
) -> String {
    let resample = if millisecond_clock(input_tolerance_samples) {
        crate::audio_window::resample_held_from(begin_sample, end_sample, delayed_start)
    } else {
        crate::audio_window::resample_from(begin_sample, end_sample, delayed_start)
    };
    format!(
        "asettb=1/16000,ashowinfo,{resample},atrim=start_pts={begin_sample}:end_pts={end_sample},ashowinfo,asetpts=PTS-({begin_sample})"
    )
}

#[cfg(unix)]
async fn decode_window(
    source: &std::fs::File,
    window: Window,
    scratch: &Path,
    decoder: &str,
    cancel: &CancellationToken,
) -> Result<DecodedPcm, StoreError> {
    let read = decode_window_once(source, window, scratch, decoder, cancel);
    match window.purpose {
        Purpose::Range => read_between_playback(cancel, read).await,
        // It decodes a packaged sample, not a title on a shared disk.
        Purpose::TranslationSelfTest => read.await,
    }
}

#[cfg(unix)]
async fn decode_window_once(
    source: &std::fs::File,
    window: Window,
    scratch: &Path,
    decoder: &str,
    cancel: &CancellationToken,
) -> Result<DecodedPcm, StoreError> {
    interrupted(cancel)?;
    let (begin, end) = (window.begin_ms, window.end_ms);
    let (begin_sample, end_sample) = (begin * 16, end * 16);
    let preroll = (begin - 2_000).max(0);
    let wav = scratch.join("audio.wav");
    let decoder = media_program(decoder, cancel).await?;
    rewind(source)?;
    let source_input = if matches!(window.purpose, Purpose::Range) {
        match crate::background_jobs::source_budget() {
            Some(budget) => Some(
                crate::source_input::SourceInput::open_background_held(
                    SourceFence::clone_current_held(source)
                        .map_err(|_| failure("source_changed"))?,
                    "application/octet-stream",
                    Arc::new(TranslationBudget {
                        inner: budget,
                        attempt: cancel.clone(),
                    }),
                )
                .await
                .map_err(|_| failure("worker_source_unavailable"))?,
            ),
            None => None,
        }
    } else {
        None
    };
    let mut decode = tokio::process::Command::new(decoder);
    let filter = clock_filter(
        begin_sample,
        end_sample,
        window.input_tolerance_samples,
        begin_sample < window.audio_start_samples,
    );
    decode.args([
        "-nostdin",
        // Progress uses carriage returns and can prefix the next clock
        // record on the same stderr line. Keep observed frames separate.
        "-nostats",
        "-v",
        "info",
        "-xerror",
        "-err_detect",
        "explode",
        "-y",
        "-copyts",
        "-start_at_zero",
        "-protocol_whitelist",
        if source_input.is_some() {
            "file,pipe,http,tcp"
        } else {
            "file,pipe"
        },
        "-threads",
        "1",
        "-filter_threads",
        "1",
    ]);
    // An input seek to zero is not a no-op. Matroska resumes after an audio
    // priming packet that sits before zero, and the decoder then loses the
    // first real frame. A window that starts at zero reads from the start.
    if preroll > 0 {
        decode.args([
            "-ss",
            &format!("{}.{:03}", preroll / 1_000, preroll % 1_000),
        ]);
    }
    decode
        .args([
            "-i",
            source_input
                .as_ref()
                .map_or("/dev/fd/3", |input| input.url()),
            "-map",
            &format!("0:a:{}", window.audio_index),
            "-vn",
            "-sn",
            "-dn",
            "-af",
            &filter,
            "-threads",
            "1",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-c:a",
            "pcm_s16le",
            "-fs",
            &(MAX_PCM_BYTES + 1).to_string(),
            // atrim alone is not a demux/decode termination bound. The
            // filter counts retained PTS from zero, so output -t safely
            // terminates after precisely this window while the observed
            // source anchor remains captured before asetpts.
            "-t",
            &format!("{}.{:03}", (end - begin) / 1_000, (end - begin) % 1_000),
        ])
        .arg(&wav);
    constrain_child_file(&mut decode, MAX_PCM_BYTES);
    crate::ffmpeg::inherit_file_descriptors(&mut decode, &[(source, 3)]);
    let wall = match window.purpose {
        Purpose::Range => Duration::from_secs(120),
        Purpose::TranslationSelfTest => Duration::from_secs(30),
    };
    let clock = Arc::new(std::sync::Mutex::new(ClockObserver::new(
        begin_sample,
        end_sample,
        window.input_tolerance_samples,
    )));
    let observed = Arc::clone(&clock);
    let decoded = plurx_core::process::bounded::output_command_clean_env_folding_stderr_lines(
        &mut decode,
        wall,
        MAX_DECODE_STDOUT_BYTES,
        plurx_core::process::ChildWork::background("progressive subtitle translation"),
        Box::new(move |line| {
            observed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .line(line);
        }),
    )
    .await;
    if let Some(input) = source_input {
        input
            .close_and_wait()
            .await
            .map_err(|_| failure("worker_source_unavailable"))?;
    }
    // The manager watches its own token. A lost heavy turn cancels only
    // this child, which must yield after the process and input have drained.
    interrupted(cancel)?;
    // The settled code stays `decode_failed`; the prefix (the child's own
    // error, such as the wall limit, or its exit status) reaches only the
    // node log, which is the one record of why the window was refused.
    let decoded = decoded
        .map_err(|error| StoreError::Task(format!("range decode: {error}: decode_failed")))?;
    if !decoded.status.success() {
        return Err(StoreError::Task(format!(
            "range decode {}: decode_failed",
            decoded.status
        )));
    }
    let clock = clock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .finish(window.audio_start_samples)?;
    let pcm = plurx_core::fs_secure::open_read_nofollow(&wav)
        .await
        .map_err(|_| failure("decode_failed"))?
        .into_std()
        .await;
    let pcm_identity = local_file_identity(&pcm).map_err(|_| failure("decode_failed"))?;
    let mut held = pcm.try_clone().map_err(|_| failure("decode_failed"))?;
    let core_end_sample = title_end_core(window, &clock);
    let scan_cancel = cancel.clone();
    let scan_clock = ClockObservation {
        raw_first_sample: clock.raw_first_sample,
        anchor_sample: clock.anchor_sample,
        samples: clock.samples,
    };
    let has_signal = crate::subtitle_models::admitted_work::spawn_blocking(move || {
        inspect_pcm(
            &mut held,
            &scan_clock,
            window.core_begin_ms * 16,
            core_end_sample,
            &scan_cancel,
        )
    })
    .await
    .map_err(|_| failure("decode_failed"))??;
    interrupted(cancel)?;
    Ok(DecodedPcm {
        file: pcm,
        identity: pcm_identity,
        clock,
        has_signal,
    })
}

#[cfg(unix)]
fn detected_language(output: &[u8]) -> Option<(&str, f32)> {
    std::str::from_utf8(output).ok()?.lines().find_map(|line| {
        let (_, detected) = line.split_once("detected language:")?;
        let (language, probability) = detected.trim().split_once("(p")?;
        let language = language.trim();
        let probability = probability
            .trim_start()
            .strip_prefix('=')?
            .trim_end()
            .strip_suffix(')')?
            .trim()
            .parse::<f32>()
            .ok()?;
        (plurx_core::store::background_jobs_transcription::whisper_language(language)
            && (0.0..=1.0).contains(&probability))
        .then_some((language, probability))
    })
}

pub(crate) struct LanguageProbe<'a> {
    pub audio_index: i64,
    /// Its threads, and the hardware session a GPU probe takes.
    pub admission: &'a FragmentAdmission,
    pub use_vad: bool,
    pub playhead_ms: Option<i64>,
    pub task: SpeechTask,
}

/// What the preparation's recognizer pass found out.
pub(crate) struct SpokenLanguage {
    pub language: String,
    /// Captions at the playhead in `language`'s output, when the pass that
    /// settled the language also produced them.
    pub head: Vec<TranslationCue>,
}

#[cfg(unix)]
fn language_probe_windows(
    audio_start_ms: i64,
    duration_ms: i64,
    playhead_ms: Option<i64>,
) -> Vec<(i64, i64)> {
    const WINDOW_MS: i64 = 30_000;
    let start = audio_start_ms.max(0);
    let last = (duration_ms - WINDOW_MS).max(start);
    let later = if last - start < 2 * WINDOW_MS {
        (start + WINDOW_MS).min(last)
    } else {
        start + (last - start) / 2
    };
    let tail = if last - start < 3 * WINDOW_MS {
        (start + 2 * WINDOW_MS).min(last)
    } else {
        last
    };
    let mut starts = Vec::with_capacity(3);
    for begin in playhead_ms
        .map(|position| position.clamp(start, last))
        .into_iter()
        .chain([start, later, tail])
    {
        if begin < duration_ms
            && starts
                .iter()
                .all(|&prior: &i64| (prior - begin).abs() >= WINDOW_MS / 2)
        {
            starts.push(begin);
        }
        if starts.len() == 3 {
            break;
        }
    }
    starts
        .into_iter()
        .map(|begin| (begin, (begin + WINDOW_MS).min(duration_ms)))
        .collect()
}

/// The owned span of the provisional head around the playhead: long enough
/// to last until the first real range is expected, short enough to keep the
/// pass inside one acoustic block. A little context is decoded either side.
#[cfg(unix)]
fn head_window(audio_start_ms: i64, duration_ms: i64, playhead_ms: i64) -> Option<(i64, i64)> {
    const LEAD_MS: i64 = 2_000;
    const AHEAD_MS: i64 = 15_000;
    let begin = (playhead_ms - LEAD_MS).max(audio_start_ms).max(0);
    let end = (playhead_ms + AHEAD_MS).min(duration_ms);
    (end - begin >= 5_000).then_some((begin, end))
}

/// Whether a failed provisional head condemns the GPU engine that ran it: only
/// a crash does. The head's limit is a quarter of a range's, so a healthy but
/// slow GPU can miss it, and a recorded timeout would keep that GPU out of use
/// until the server restarts. Detection still judges a timeout, or unusable
/// output, on its own evidence.
#[cfg(unix)]
fn head_failure_is_the_accelerators(device: RecognizerDevice, error: &StoreError) -> bool {
    device != RecognizerDevice::Cpu
        && matches!(error, StoreError::Task(reason) if reason == "inference_failed" || reason == super::KILLED)
}

/// Detect the language of the speech at the playhead and caption it in the
/// same recognizer run. `None` when the run did not settle both, which leaves
/// the answer to the detection windows.
#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
async fn caption_head(
    source: &VerifiedSource,
    clock: &super::SourceClock,
    span: (i64, i64),
    audio_index: i64,
    task: SpeechTask,
    threads: usize,
    engine: &Engine,
    model: &ManagedModel,
    vad: Option<&ManagedModel>,
    invocation: &crate::subtitle_transcription::EngineInvocation,
    shader_cache: Option<&Path>,
    scratch: &Path,
    fence: &JobFence,
    cancel: &CancellationToken,
) -> Result<Option<(String, Vec<TranslationCue>)>, StoreError> {
    use plurx_core::store::background_jobs_transcription::SubtitlePhase;
    const CONTEXT_MS: i64 = 2_000;
    phase(fence, SubtitlePhase::Decoding, cancel).await?;
    let window = Window {
        purpose: Purpose::Range,
        core_begin_ms: span.0,
        core_end_ms: span.1,
        begin_ms: (span.0 - CONTEXT_MS).max(0),
        end_ms: (span.1 + CONTEXT_MS).min(clock.duration_ms),
        audio_index,
        audio_start_samples: clock.audio_start_samples,
        input_tolerance_samples: clock.input_tolerance_samples,
        source_end_ms: Some(clock.duration_ms),
    };
    let decoded = decode_window(
        &source.fence.handle,
        window,
        scratch,
        &crate::ffmpeg::ffmpeg_bin(),
        cancel,
    )
    .await?;
    if !decoded.has_signal {
        return Ok(None);
    }
    phase(fence, SubtitlePhase::Transcribing, cancel).await?;
    crate::subtitle_transcription::managed_artifacts_unchanged(engine, model)?;
    rewind(&decoded.file)?;
    rewind(&model.handle)?;
    let output_base = scratch.join("head");
    let mut whisper = tokio::process::Command::new(&invocation.program);
    // Greedy and without retries: the real range words these captions with
    // the profile's own settings a few seconds later.
    whisper
        .args([
            "--threads",
            &threads.to_string(),
            "--processors",
            "1",
            "--language",
            "auto",
            "--beam-size",
            "1",
            "--best-of",
            "1",
            "--no-fallback",
            "--output-vtt",
            "--model",
            "/dev/fd/5",
            "--file",
            "/dev/fd/3",
            "--output-file",
        ])
        .arg(recognizer_child::output_file(engine.device, &output_base));
    whisper.args(engine.device.arguments());
    if task.is_translation() {
        whisper.arg("--translate");
    }
    limit_caption_file(&mut whisper, engine)?;
    configure_recognizer(&mut whisper, &decoded, model, engine, vad)?;
    let (output, vtt) = recognize_captions(
        &mut whisper,
        engine,
        invocation,
        shader_cache,
        &output_base,
        vad,
        Duration::from_secs(30),
    )
    .await?;
    crate::subtitle_transcription::managed_artifacts_unchanged(engine, model)?;
    if local_file_identity(&decoded.file).ok() != Some(decoded.identity) {
        return Err(failure("artifact_changed"));
    }
    let Some((language, probability)) =
        detected_language(&output.stderr).or_else(|| detected_language(&output.stdout))
    else {
        return Ok(None);
    };
    if probability < CONFIDENT_LANGUAGE {
        return Ok(None);
    }
    let owned = owned_cues(
        &vtt,
        source.local_key(),
        0,
        decoded.clock.anchor_sample,
        decoded.clock.samples,
        span.0,
        span.1,
    )?;
    Ok(Some((language.to_owned(), owned.cues)))
}

/// How sure the recognizer must be of a window's language to stop there.
#[cfg(unix)]
const CONFIDENT_LANGUAGE: f32 = 0.7;

// A detector deadline leaves no confident answer. Only a supported tag
// from the selected soundtrack can substitute for that missing evidence.
#[cfg(unix)]
fn language_probe_result<T>(
    result: Result<T, StoreError>,
    hint: Option<&str>,
) -> Result<Option<T>, StoreError> {
    match result {
        Err(StoreError::Task(reason))
            if reason == "inference_timeout"
                && hint.is_some_and(
                    plurx_core::store::background_jobs_transcription::whisper_language,
                ) =>
        {
            Ok(None)
        }
        other => other.map(Some),
    }
}

#[cfg(unix)]
pub(crate) async fn detect_spoken_language(
    execution: Execution<'_>,
    file: &MediaFile,
    source: &VerifiedSource,
    probe: LanguageProbe<'_>,
    spec: &artifacts::CatalogModel,
    fence: &JobFence,
    cancel: &CancellationToken,
) -> Result<SpokenLanguage, StoreError> {
    use plurx_core::store::background_jobs_transcription::{whisper_language, SubtitlePhase};
    let LanguageProbe {
        audio_index,
        admission,
        use_vad,
        playhead_ms,
        task,
    } = probe;
    let threads = admission.cpu_threads();
    let hint = file
        .audio_streams
        .iter()
        .find(|audio| audio.index == audio_index)
        .and_then(|audio| audio.language.as_deref())
        .map(crate::subtitle_transcription::normalized_language)
        .filter(|language| whisper_language(language));
    let engines = artifacts::inspect_engines()
        .await
        .map_err(StoreError::Task)?;
    let model = artifacts::open_model_cancellable(execution.model_root, spec, cancel)
        .await
        .map_err(StoreError::Task)?;
    let proofs =
        crate::subtitle_models::selection::Proofs::load(execution.store, execution.boot.node_id)
            .await?;
    let chosen = proofs.choose(
        execution.translation,
        execution.boot,
        spec,
        &engines,
        model.identity,
        crate::subtitle_models::selection::Work::Window,
    );
    let engine =
        crate::subtitle_models::selection::admitted(execution.worker, admission, &engines, chosen)
            .await;
    let vad = if use_vad {
        Some(
            artifacts::open_model_cancellable(
                execution.model_root,
                &super::profile::vad_spec(),
                cancel,
            )
            .await
            .map_err(StoreError::Task)?,
        )
    } else {
        None
    };
    let clock = selected_clock(
        source,
        audio_index,
        file.duration_ms
            .ok_or_else(|| failure("source_clock_unsupported"))?,
        cancel,
    )
    .await?;
    let job_id = fence
        .snapshot()
        .await
        .map(|token| token.job_id)
        .unwrap_or_default();
    let root = execution.cache_root.join("subtitle-translation");
    let _reservation = crate::playback_cache::reserve(&root, scratch_allowance(engine, 0))
        .await
        .map_err(|_| failure("output_invalid"))?;
    tokio::fs::create_dir_all(&root)
        .await
        .map_err(|_| failure("output_invalid"))?;
    let scratch = crate::subtitle_transcription::private_attempt(&root)
        .map_err(|_| failure("output_invalid"))?;
    let invocation =
        crate::subtitle_transcription::engine_invocation(engine, scratch.path(), cancel)
            .await
            .map_err(|error| {
                execution
                    .translation
                    .attempt_error(engine, &spec.id, &job_id, error)
            })?;
    let shader_cache = recognizer_child::shader_cache(execution.cache_root, engine).await;
    if let Some(span) = playhead_ms.and_then(|playhead| {
        head_window(clock.audio_start_samples / 16, clock.duration_ms, playhead)
    }) {
        source.recheck(execution.store, file, cancel).await?;
        let head = caption_head(
            source,
            &clock,
            span,
            audio_index,
            task,
            threads,
            engine,
            &model,
            vad.as_ref(),
            &invocation,
            shader_cache.as_deref(),
            scratch.path(),
            fence,
            cancel,
        )
        .await;
        interrupted(cancel)?;
        if !invocation.unchanged() {
            return Err(failure("artifact_changed"));
        }
        source.recheck(execution.store, file, cancel).await?;
        match head {
            Ok(Some((language, head))) => return Ok(SpokenLanguage { language, head }),
            Ok(None) => {}
            // A GPU engine that crashed here would do so again in detection.
            // Mark it now, so the retry starts on the CPU.
            Err(error) if head_failure_is_the_accelerators(engine.device, &error) => {
                return Err(execution.translation.attempt_error(
                    engine,
                    &spec.id,
                    &job_id,
                    super::recognizer_stage_error(engine.device, error),
                ));
            }
            // The head is a shortcut. Detection below decides on its own
            // evidence whether this source can be captioned at all.
            Err(error) => tracing::info!(%error, "no provisional captions at the playhead"),
        }
    }
    let mut best = None;
    for (begin, end) in language_probe_windows(
        clock.audio_start_samples / 16,
        clock.duration_ms,
        playhead_ms,
    ) {
        source.recheck(execution.store, file, cancel).await?;
        phase(fence, SubtitlePhase::Decoding, cancel).await?;
        let decoded = decode_window(
            &source.fence.handle,
            Window {
                purpose: Purpose::Range,
                core_begin_ms: begin,
                core_end_ms: end,
                begin_ms: begin,
                end_ms: end,
                audio_index,
                audio_start_samples: clock.audio_start_samples,
                input_tolerance_samples: clock.input_tolerance_samples,
                source_end_ms: Some(clock.duration_ms),
            },
            scratch.path(),
            &crate::ffmpeg::ffmpeg_bin(),
            cancel,
        )
        .await?;
        if !decoded.has_signal {
            continue;
        }
        phase(fence, SubtitlePhase::Transcribing, cancel).await?;
        crate::subtitle_transcription::managed_artifacts_unchanged(engine, &model).map_err(
            |error| {
                execution
                    .translation
                    .attempt_error(engine, &spec.id, &job_id, error)
            },
        )?;
        rewind(&decoded.file)?;
        rewind(&model.handle)?;
        let mut command = tokio::process::Command::new(&invocation.program);
        command.args([
            "--detect-language",
            "--language",
            "auto",
            "--threads",
            &threads.to_string(),
            "--model",
            "/dev/fd/5",
            "--file",
            "/dev/fd/3",
        ]);
        command.args(engine.device.arguments());
        configure_recognizer(&mut command, &decoded, &model, engine, vad.as_ref())?;
        if engine.device.captions_on_stdout() {
            recognizer_child::seal_gpu_child(
                &mut command,
                engine.device,
                CHILD_WORK.class,
                shader_cache.as_deref(),
            )
            .map_err(|_| {
                execution.translation.attempt_error(
                    engine,
                    &spec.id,
                    &job_id,
                    super::recognizer_stage_error(engine.device, failure("inference_failed")),
                )
            })?;
        }
        let output = language_probe_result(
            child_output_on(
                &mut command,
                engine.device,
                shader_cache.as_deref(),
                Duration::from_secs(45),
                64 * 1024,
                true,
            )
            .await,
            hint.as_deref(),
        )
        .map_err(|error| {
            execution.translation.attempt_error(
                engine,
                &spec.id,
                &job_id,
                super::recognizer_stage_error(engine.device, error),
            )
        })?;
        interrupted(cancel)?;
        check_vad(vad.as_ref())?;
        if output
            .as_ref()
            .is_some_and(|output| !engine.device.initialized(&output.stderr))
        {
            return Err(execution.translation.attempt_error(
                engine,
                &spec.id,
                &job_id,
                super::recognizer_stage_error(engine.device, failure("inference_failed")),
            ));
        }
        if !invocation.unchanged()
            || local_file_identity(&decoded.file).ok() != Some(decoded.identity)
        {
            return Err(failure("artifact_changed"));
        }
        crate::subtitle_transcription::managed_artifacts_unchanged(engine, &model).map_err(
            |error| {
                execution
                    .translation
                    .attempt_error(engine, &spec.id, &job_id, error)
            },
        )?;
        source.recheck(execution.store, file, cancel).await?;
        let Some(output) = output else {
            interrupted(cancel)?;
            break;
        };
        if vad.is_some() && vad_reports_no_speech(&output.stderr) {
            continue;
        }
        if let Some((language, probability)) =
            detected_language(&output.stderr).or_else(|| detected_language(&output.stdout))
        {
            if probability >= CONFIDENT_LANGUAGE {
                return Ok(SpokenLanguage {
                    language: language.to_owned(),
                    head: Vec::new(),
                });
            }
            if best
                .as_ref()
                .is_none_or(|(_, previous)| probability > *previous)
            {
                best = Some((language.to_owned(), probability));
            }
        }
    }
    source.recheck(execution.store, file, cancel).await?;
    hint.or_else(|| best.map(|(language, _)| language))
        .map(|language| SpokenLanguage {
            language,
            head: Vec::new(),
        })
        .ok_or_else(|| failure("spoken_language_unknown"))
}

#[cfg(not(unix))]
pub(crate) async fn detect_spoken_language(
    _execution: Execution<'_>,
    _file: &MediaFile,
    _source: &VerifiedSource,
    _probe: LanguageProbe<'_>,
    _spec: &artifacts::CatalogModel,
    _fence: &JobFence,
    _cancel: &CancellationToken,
) -> Result<SpokenLanguage, StoreError> {
    Err(failure("engine_unavailable"))
}

#[cfg(unix)]
fn configure_recognizer(
    command: &mut tokio::process::Command,
    decoded: &DecodedPcm,
    model: &ManagedModel,
    engine: &Engine,
    vad: Option<&ManagedModel>,
) -> Result<(), StoreError> {
    let mut descriptors = vec![(&decoded.file, 3), (&model.handle, 5), (&engine.handle, 7)];
    if let Some(vad) = vad {
        rewind(&vad.handle)?;
        command.args(["--vad", "--vad-model", "/dev/fd/9"]);
        descriptors.push((&vad.handle, 9));
    }
    crate::ffmpeg::inherit_file_descriptors(command, &descriptors);
    Ok(())
}

#[cfg(unix)]
fn vad_reports_no_speech(log: &[u8]) -> bool {
    log.split(|byte| *byte == b'\n').any(|line| {
        line == b"whisper_vad_segments_from_probs: Final speech segments after filtering: 0"
    })
}

#[cfg(unix)]
fn check_vad(vad: Option<&ManagedModel>) -> Result<(), StoreError> {
    if vad.is_some_and(|vad| local_file_identity(&vad.handle).ok() != Some(vad.identity)) {
        return Err(failure("artifact_changed"));
    }
    Ok(())
}

/// Bound the caption file of a recognizer that writes one.
#[cfg(unix)]
fn limit_caption_file(
    whisper: &mut tokio::process::Command,
    engine: &Engine,
) -> Result<(), StoreError> {
    if engine.device.captions_on_stdout() {
        return Ok(());
    }
    // One past the bound, with `SIGXFSZ` ignored, so an oversize window is
    // seen as one rather than as a crashed engine.
    crate::subtitle_ride_along::configure_stage_file_limit(
        whisper,
        RECOGNIZER_CAPTION_BYTES as u64 + 1,
    )
    .map_err(|_| failure("output_invalid"))
}

/// Run a configured captioning recognizer on its engine's device and read the
/// WebVTT it leaves behind.
#[cfg(unix)]
async fn recognize_captions(
    whisper: &mut tokio::process::Command,
    engine: &Engine,
    invocation: &crate::subtitle_transcription::EngineInvocation,
    shader_cache: Option<&Path>,
    output_base: &Path,
    vad: Option<&ManagedModel>,
    budget: Duration,
) -> Result<(plurx_core::process::bounded::Output, String), StoreError> {
    if engine.device.captions_on_stdout() {
        recognizer_child::seal_gpu_child(whisper, engine.device, CHILD_WORK.class, shader_cache)
            .map_err(|_| failure("inference_failed"))?;
    }
    let output = child_output_on(
        whisper,
        engine.device,
        shader_cache,
        budget,
        // One past the bound: the pipe drops the rest without saying so.
        RECOGNIZER_CAPTION_BYTES + 1,
        true,
    )
    .await?;
    check_vad(vad)?;
    if !engine.device.initialized(&output.stderr) {
        return Err(failure("inference_failed"));
    }
    if !invocation.unchanged() {
        return Err(failure("packaged_engine_changed"));
    }
    let written;
    let bytes = if engine.device.captions_on_stdout() {
        &output.stdout
    } else {
        written = read_bounded(
            &output_base.with_extension("vtt"),
            RECOGNIZER_CAPTION_BYTES + 1,
        )
        .await?;
        &written
    };
    if bytes.len() > RECOGNIZER_CAPTION_BYTES {
        return Err(failure("output_too_large"));
    }
    let vtt = std::str::from_utf8(bytes)
        .map_err(|_| failure("output_invalid"))?
        .replace("\r\n", "\n");
    Ok((output, vtt))
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
async fn infer_window(
    decoded: &DecodedPcm,
    window: Window,
    asset_id: &str,
    core_index: i64,
    language: &str,
    task: SpeechTask,
    threads: usize,
    engine: &Engine,
    model: &ManagedModel,
    vad: Option<&ManagedModel>,
    fast_decode: bool,
    scratch: &Path,
    cache_root: &Path,
    fence: &JobFence,
    cancel: &CancellationToken,
) -> Result<Vec<TranslationCue>, StoreError> {
    use plurx_core::store::background_jobs_transcription::SubtitlePhase;
    interrupted(cancel)?;
    crate::subtitle_transcription::managed_artifacts_unchanged(engine, model)?;
    let mut cues = Vec::new();
    if decoded.has_signal {
        phase(fence, SubtitlePhase::Transcribing, cancel).await?;
        rewind(&decoded.file)?;
        rewind(&model.handle)?;
        let invocation =
            crate::subtitle_transcription::engine_invocation(engine, scratch, cancel).await?;
        let output_base = scratch.join("caption");
        let mut whisper = tokio::process::Command::new(&invocation.program);
        whisper
            .args([
                "--threads",
                &threads.to_string(),
                "--processors",
                "1",
                "--language",
                language,
                "--output-vtt",
                "--model",
                "/dev/fd/5",
                "--file",
                "/dev/fd/3",
                "--output-file",
            ])
            .arg(recognizer_child::output_file(engine.device, &output_base));
        whisper.args(engine.device.arguments());
        if vad.is_none() {
            whisper.args(crate::subtitle_models::selection::quiet_arguments(
                engine.device,
            ));
        }
        if fast_decode {
            whisper.args(["--beam-size", "2", "--best-of", "2"]);
        }
        if task.is_translation() {
            whisper.arg("--translate");
        }
        let shader_cache = recognizer_child::shader_cache(cache_root, engine).await;
        limit_caption_file(&mut whisper, engine)?;
        configure_recognizer(&mut whisper, decoded, model, engine, vad)?;
        let budget = inference_budget(window)?;
        // The recognizer stage: the child and the captions it leaves behind.
        // Whatever goes wrong in here on a GPU engine is that engine's
        // failure.
        let recognized = async {
            let (output, vtt) = recognize_captions(
                &mut whisper,
                engine,
                &invocation,
                shader_cache.as_deref(),
                &output_base,
                vad,
                budget,
            )
            .await?;
            signal_core_cues(
                owned_cues(
                    &vtt,
                    asset_id,
                    core_index,
                    decoded.clock.anchor_sample,
                    decoded.clock.samples,
                    window.core_begin_ms,
                    window.core_end_ms,
                )?,
                vad.is_some() && vad_reports_no_speech(&output.stderr),
            )
        };
        cues = recognized
            .await
            .map_err(|error| super::recognizer_stage_error(engine.device, error))?;
    }
    crate::subtitle_transcription::managed_artifacts_unchanged(engine, model)?;
    if local_file_identity(&decoded.file).ok() != Some(decoded.identity) {
        return Err(failure("output_invalid"));
    }
    interrupted(cancel)?;
    Ok(cues)
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn translate_range(
    execution: Execution<'_>,
    file: &MediaFile,
    source: &VerifiedSource,
    recipe: &RangeRecipe,
    engine: &Engine,
    model: &ManagedModel,
    fence: &JobFence,
    admission: &FragmentAdmission,
    manager_cancel: &CancellationToken,
) -> Result<SegmentDraft, StoreError> {
    let cancel = manager_cancel.child_token();
    let operation = plurx_core::process::bounded::cancellable(cancel.clone(), async {
        use plurx_core::store::background_jobs_transcription::SubtitlePhase;
        recipe.validate()?;
        interrupted(&cancel)?;
        if recipe.source != source.revision
            || !execution
                .translation
                .vouches(source, recipe.source_proof, &recipe.source_sha256)
            || !file
                .audio_streams
                .iter()
                .any(|audio| audio.index == recipe.audio_index)
        {
            return Err(failure("source_changed"));
        }
        if recipe.profile.model_sha256 != model.sha256 {
            return Err(failure("artifact_digest_mismatch"));
        }
        if recipe.profile.adapter_contract != engine.adapter_contract {
            return Err(failure("packaged_engine_unqualified"));
        }
        crate::subtitle_transcription::managed_artifacts_unchanged(engine, model)?;
        source.recheck(execution.store, file, &cancel).await?;
        phase(fence, SubtitlePhase::Decoding, &cancel).await?;
        let clock = selected_clock(
            source,
            recipe.audio_index,
            file.duration_ms
                .ok_or_else(|| failure("source_clock_unsupported"))?,
            &cancel,
        )
        .await?;
        let catalog = super::selected_file_capability(execution.store, file, recipe.audio_index)
            .await
            .map_err(failure)?;
        if clock.origin_samples != catalog.origin_samples
            || clock.audio_start_samples != catalog.audio_start_samples
            || clock.duration_ms != recipe.duration_ms
        {
            return Err(failure("source_changed"));
        }
        let (core_begin, core_end) = recipe.core_bounds()?;
        let begin = (core_begin - i64::from(recipe.profile.left_context_ms)).max(0);
        let end = (core_end + i64::from(recipe.profile.right_context_ms)).min(recipe.duration_ms);
        let root = execution.cache_root.join("subtitle-translation");
        let _scratch_reservation =
            crate::playback_cache::reserve(&root, scratch_allowance(engine, 0))
                .await
                .map_err(|_| failure("output_invalid"))?;
        tokio::fs::create_dir_all(&root)
            .await
            .map_err(|_| failure("output_invalid"))?;
        let scratch = crate::subtitle_transcription::private_attempt(&root)
            .map_err(|_| failure("output_invalid"))?;
        let window = Window {
            purpose: Purpose::Range,
            core_begin_ms: core_begin,
            core_end_ms: core_end,
            begin_ms: begin,
            end_ms: end,
            audio_index: recipe.audio_index,
            audio_start_samples: clock.audio_start_samples,
            input_tolerance_samples: clock.input_tolerance_samples,
            source_end_ms: Some(recipe.duration_ms),
        };
        let decoded = decode_window(
            &source.fence.handle,
            window,
            scratch.path(),
            &crate::ffmpeg::ffmpeg_bin(),
            &cancel,
        )
        .await?;
        let ttfc = |stage| {
            execution.translation.ttfc.stage(
                super::ttfc::Kind::Audio,
                &recipe.operation_id,
                recipe.operation_epoch,
                stage,
                crate::clock::clock_ms(),
            )
        };
        ttfc(super::ttfc::Stage::Decoded);
        source.recheck(execution.store, file, &cancel).await?;
        let vad = if super::profile::uses_vad(&recipe.profile) {
            Some(
                artifacts::open_model_cancellable(
                    execution.model_root,
                    &super::profile::vad_spec(),
                    &cancel,
                )
                .await
                .map_err(StoreError::Task)?,
            )
        } else {
            None
        };
        let cues = infer_window(
            &decoded,
            window,
            &recipe.asset_id,
            recipe.core_index,
            &recipe.spoken_language,
            recipe.profile.task,
            admission.cpu_threads(),
            engine,
            model,
            vad.as_ref(),
            super::profile::fast_decode(&recipe.profile),
            scratch.path(),
            execution.cache_root,
            fence,
            &cancel,
        )
        .await?;
        ttfc(super::ttfc::Stage::Inferred);
        phase(fence, SubtitlePhase::Validating, &cancel).await?;
        crate::subtitle_transcription::managed_artifacts_unchanged(engine, model)?;
        if local_file_identity(&decoded.file).ok() != Some(decoded.identity) {
            return Err(failure("output_invalid"));
        }
        source.recheck(execution.store, file, &cancel).await?;
        let token = tokio::select! {
            () = cancel.cancelled() => return Err(failure("worker_interrupted")),
            result = tokio::time::timeout(Duration::from_secs(2), fence.snapshot()) => {
                result.map_err(|_| failure("worker_interrupted"))?
                    .ok_or_else(|| failure("worker_interrupted"))?
            }
        };
        interrupted(&cancel)?;
        let draft = SegmentDraft {
            asset_id: recipe.asset_id.clone(),
            core_index: recipe.core_index,
            start_ms: core_begin,
            end_ms: core_end,
            cues,
            provenance: ExecutionProvenance {
                engine_sha256: engine.binary_sha256.clone(),
                model_sha256: model.sha256.clone(),
                operation_epoch: recipe.operation_epoch,
                platform: engine.platform.clone(),
                profile_id: recipe.profile.id()?,
                source_sha256: recipe.source_sha256.clone(),
                worker_fence: token.fence,
            },
        };
        draft
            .validate(recipe)
            .map_err(|_| failure("output_invalid"))?;
        tracing::debug!(
            raw_first_sample = decoded.clock.raw_first_sample,
            retained_anchor_sample = decoded.clock.anchor_sample,
            decoded_samples = decoded.clock.samples,
            "translation source clock observed"
        );
        Ok(draft)
    });
    tokio::pin!(operation);
    tokio::select! {
        result = &mut operation => result,
        () = crate::subtitle_transcription::watch_speech_capacity(execution.worker, admission) => {
            cancel.cancel();
            operation.await
        }
    }
}

#[cfg(not(unix))]
#[allow(clippy::too_many_arguments, unused_variables)]
pub(crate) async fn translate_range(
    execution: Execution<'_>,
    file: &MediaFile,
    source: &VerifiedSource,
    recipe: &RangeRecipe,
    engine: &Engine,
    model: &ManagedModel,
    fence: &JobFence,
    admission: &FragmentAdmission,
    manager_cancel: &CancellationToken,
) -> Result<SegmentDraft, StoreError> {
    Err(failure("source_clock_unsupported"))
}

/// Qualify the actual foreign-input→English executable path under the same
/// owned decoder, observed clock, PCM validation, fixed argv and cue validator.
/// This returns no readiness receipt and makes no source/coverage publication.
#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
/// The multilingual model self-test: the compiled German clip through the
/// production decode and inference path for `task`, checked against the
/// publisher's words. Its success is the one model receipt that both speech
/// tasks and whole-file transcription accept.
pub(crate) async fn self_test_translation(
    execution: Execution<'_>,
    engine: &Engine,
    model: &ManagedModel,
    spec: &crate::subtitle_models::artifacts::CatalogModel,
    task: SpeechTask,
    fence: &JobFence,
    admission: &FragmentAdmission,
    manager_cancel: &CancellationToken,
) -> Result<(), StoreError> {
    let cancel = manager_cancel.child_token();
    let operation = plurx_core::process::bounded::cancellable(cancel.clone(), async {
        use super::profile as selected;
        use plurx_core::store::background_jobs_transcription::SubtitlePhase;
        if model.sha256 != spec.sha256 {
            return Err(failure("artifact_digest_mismatch"));
        }
        if engine.adapter_contract != crate::subtitle_models::catalog().adapter_contract {
            return Err(failure("packaged_engine_unqualified"));
        }
        crate::subtitle_transcription::managed_artifacts_unchanged(engine, model)?;
        if hex::encode(Sha256::digest(selected::SELF_TEST_FIXTURE)) != selected::SELF_TEST_SHA256 {
            return Err(failure("model_self_test_failed"));
        }
        // Keep the compiled fixture's redistribution descriptor bounded too;
        // packaging installs this attribution and the complete source license.
        if selected::self_test_notice().len() > 64 * 1024 {
            return Err(failure("model_self_test_failed"));
        }
        let root = execution.cache_root.join("subtitle-translation");
        let _scratch_reservation = crate::playback_cache::reserve(
            &root,
            scratch_allowance(engine, selected::SELF_TEST_FIXTURE.len() as u64),
        )
        .await
        .map_err(|_| failure("output_invalid"))?;
        tokio::fs::create_dir_all(&root)
            .await
            .map_err(|_| failure("output_invalid"))?;
        let scratch = crate::subtitle_transcription::private_attempt(&root)
            .map_err(|_| failure("output_invalid"))?;
        let fixture_path = scratch.path().join("foreign-source.wav");
        let write_cancel = cancel.clone();
        // The compiled rights-cleared source is staged once in this exclusive
        // 0700 attempt. Close the writer and hand the decoder a read-only FD.
        let source = crate::subtitle_models::admitted_work::spawn_blocking(move || {
            use std::{io::Write, os::unix::fs::OpenOptionsExt};
            interrupted(&write_cancel)?;
            let mut output = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&fixture_path)
                .map_err(|_| failure("output_invalid"))?;
            for chunk in selected::SELF_TEST_FIXTURE.chunks(128 * 1024) {
                interrupted(&write_cancel)?;
                output
                    .write_all(chunk)
                    .map_err(|_| failure("output_invalid"))?;
            }
            output.flush().map_err(|_| failure("output_invalid"))?;
            drop(output);
            interrupted(&write_cancel)?;
            plurx_core::fs_secure::open_read_nofollow_blocking(&fixture_path)
                .map_err(|_| failure("output_invalid"))
        })
        .await
        .map_err(|_| failure("output_invalid"))??;
        let source_identity =
            local_file_identity(&source).map_err(|_| failure("output_invalid"))?;
        phase(fence, SubtitlePhase::Decoding, &cancel).await?;
        let duration_ms = selected::SELF_TEST_SAMPLES / 16;
        let window = Window {
            purpose: Purpose::TranslationSelfTest,
            core_begin_ms: 0,
            core_end_ms: duration_ms,
            begin_ms: 0,
            end_ms: duration_ms,
            audio_index: 0,
            audio_start_samples: 0,
            input_tolerance_samples: 1,
            source_end_ms: None,
        };
        let decoded = decode_window(
            &source,
            window,
            scratch.path(),
            &crate::ffmpeg::ffmpeg_bin(),
            &cancel,
        )
        .await?;
        let vad = if selected::model_specs()
            .iter()
            .any(|model| model.id == spec.id)
        {
            Some(
                artifacts::open_model_cancellable(
                    execution.model_root,
                    &selected::vad_spec(),
                    &cancel,
                )
                .await
                .map_err(StoreError::Task)?,
            )
        } else {
            None
        };
        let cues = infer_window(
            &decoded,
            window,
            selected::SELF_TEST_SHA256,
            0,
            selected::SELF_TEST_LANGUAGE,
            task,
            admission.cpu_threads(),
            engine,
            model,
            vad.as_ref(),
            false,
            scratch.path(),
            execution.cache_root,
            fence,
            &cancel,
        )
        .await?;
        phase(fence, SubtitlePhase::Validating, &cancel).await?;
        if local_file_identity(&source).ok() != Some(source_identity) {
            return Err(failure("source_changed"));
        }
        crate::subtitle_transcription::managed_artifacts_unchanged(engine, model)?;
        interrupted(&cancel)?;
        if !(match task {
            SpeechTask::TranslateToEnglish => selected::english_self_test(&cues),
            SpeechTask::Transcribe => selected::transcription_self_test(&cues),
        }) {
            return Err(failure("model_self_test_failed"));
        }
        Ok(())
    });
    tokio::pin!(operation);
    tokio::select! {
        result = &mut operation => result,
        () = crate::subtitle_transcription::watch_speech_capacity(execution.worker, admission) => {
            cancel.cancel();
            operation.await
        }
    }
}

#[cfg(not(unix))]
#[allow(clippy::too_many_arguments, unused_variables)]
pub(crate) async fn self_test_translation(
    execution: Execution<'_>,
    engine: &Engine,
    model: &ManagedModel,
    spec: &crate::subtitle_models::artifacts::CatalogModel,
    task: SpeechTask,
    fence: &JobFence,
    admission: &FragmentAdmission,
    manager_cancel: &CancellationToken,
) -> Result<(), StoreError> {
    Err(failure("source_clock_unsupported"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn only_a_crash_on_the_provisional_head_takes_a_gpu_out_of_use() {
        let condemned = |device, reason| head_failure_is_the_accelerators(device, &failure(reason));
        for device in [RecognizerDevice::Vulkan, RecognizerDevice::Metal] {
            assert!(condemned(device, "inference_failed"));
            assert!(condemned(device, super::super::KILLED));
            // A slow GPU misses the head's short limit and is still healthy.
            for reason in ["inference_timeout", "output_invalid", "output_too_large"] {
                assert!(!condemned(device, reason), "{reason}");
            }
        }
        // The CPU engine has nothing to fall back to.
        assert!(!condemned(RecognizerDevice::Cpu, "inference_failed"));
    }

    #[cfg(unix)]
    #[test]
    fn only_a_supported_language_hint_can_survive_a_detector_timeout() {
        let detector_timeout = || Err::<(), _>(failure("inference_timeout"));
        assert_eq!(
            language_probe_result(detector_timeout(), Some("en"))
                .expect("supported language fallback"),
            None
        );
        for tag in [None, Some("und"), Some("not-a-tag")] {
            assert!(matches!(language_probe_result(detector_timeout(), tag),
                Err(StoreError::Task(reason)) if reason == "inference_timeout"));
        }
        assert!(language_probe_result::<()>(Err(failure("inference_failed")), Some("en")).is_err());
        assert_eq!(
            language_probe_result(Ok("de"), Some("en")).expect("detected language"),
            Some("de")
        );
    }

    #[cfg(unix)]
    #[test]
    fn language_probe_prioritizes_the_playhead_and_keeps_bounded_fallbacks() {
        assert_eq!(
            language_probe_windows(0, 600_000, Some(240_000)),
            [(240_000, 270_000), (0, 30_000), (285_000, 315_000)]
        );
        assert_eq!(
            language_probe_windows(0, 600_000, Some(1)),
            [(1, 30_001), (285_000, 315_000), (570_000, 600_000)]
        );
        assert_eq!(
            language_probe_windows(10_000, 35_000, Some(34_999)),
            [(10_000, 35_000)]
        );
        assert_eq!(
            language_probe_windows(0, 600_000, Some(599_999))[0],
            (570_000, 600_000)
        );
    }

    #[test]
    fn the_provisional_head_surrounds_the_playhead_and_needs_enough_audio() {
        assert_eq!(head_window(0, 600_000, 240_000), Some((238_000, 255_000)));
        assert_eq!(head_window(0, 600_000, 0), Some((0, 15_000)));
        assert_eq!(head_window(10_000, 600_000, 0), Some((10_000, 15_000)));
        assert_eq!(head_window(20_000, 600_000, 0), None, "audio starts later");
        assert_eq!(head_window(0, 600_000, 599_000), None, "at the end");
    }

    #[test]
    fn a_captioning_run_names_the_language_it_detected() {
        let log = b"whisper_full_with_state: auto-detected language: ja (p = 0.974113)\n";
        let (language, probability) = detected_language(log).expect("language line");
        assert_eq!(language, "ja");
        assert!(probability >= CONFIDENT_LANGUAGE);
    }

    #[test]
    fn inference_budget_counts_pinned_acoustic_blocks_within_registered_window_bounds() {
        let window = |span: i64| Window {
            purpose: Purpose::Range,
            core_begin_ms: 0,
            core_end_ms: span.min(30_000),
            begin_ms: 0,
            end_ms: span,
            audio_index: 2,
            audio_start_samples: 0,
            input_tolerance_samples: 1,
            source_end_ms: None,
        };
        for (span, seconds) in [
            (12_960, 120),
            (30_000, 120),
            (30_001, 240),
            (35_000, 240),
            (40_000, 240),
        ] {
            assert_eq!(
                inference_budget(window(span)).expect("qualified span"),
                Duration::from_secs(seconds)
            );
        }
        let mut self_test = window(12_960);
        self_test.purpose = Purpose::TranslationSelfTest;
        assert_eq!(
            inference_budget(self_test).expect("self-test budget"),
            Duration::from_secs(120)
        );
        for span in [0, -1, 40_001, i64::MAX] {
            assert!(inference_budget(window(span)).is_err());
        }
        let mut overflowing = window(1);
        overflowing.begin_ms = i64::MIN;
        overflowing.end_ms = i64::MAX;
        assert!(inference_budget(overflowing).is_err());
        let mut invalid_core = window(30_000);
        invalid_core.core_end_ms = 30_001;
        assert!(inference_budget(invalid_core).is_err());
    }

    fn observe_clock(log: &[u8], begin: i64, end: i64) -> Result<ClockObservation, StoreError> {
        observe_source_clock(log, begin, end, 0, 1)
    }

    fn observe_source_clock(
        log: &[u8],
        begin: i64,
        end: i64,
        audio_start: i64,
        tolerance: i64,
    ) -> Result<ClockObservation, StoreError> {
        let mut clock = ClockObserver::new(begin, end, tolerance);
        for line in log.split_inclusive(|byte| *byte == b'\n') {
            clock.line(line);
        }
        clock.finish(audio_start)
    }

    fn frame(filter: u8, pts: i64, samples: i64) -> String {
        format!(
            "[Parsed_ashowinfo_{filter} @0] n:0 pts:{pts} pts_time:0 fmt:s16 channels:1 rate:16000 nb_samples:{samples}\n"
        )
    }

    #[test]
    fn clock_record_selector_ignores_foreign_log_messages() {
        for filter in [1, 6] {
            let record = frame(filter, 0, 16_000);
            assert!(clock_frame_record(record.as_bytes()));
            // Demuxer metadata and another logger can quote a frame marker;
            // neither is evidence emitted by the observed filter instance.
            for prefix in ["    title : ", "[demuxer @0] "] {
                let quoted = format!("{prefix}{record}");
                assert!(!clock_frame_record(quoted.as_bytes()));
            }
            let malformed = record.replace("pts:0 ", "missing_pts ");
            assert!(
                clock_frame_record(malformed.as_bytes()),
                "actual malformed frame records must still reach strict parsing"
            );
        }
    }

    #[test]
    fn observed_clock_ignores_side_data_but_rejects_malformed_frame_records() {
        // E-AC-3 surround emits these continuation records for each frame.
        // Values come from a real deep-seek decoder observation, without media
        // paths or content. They retain the exact 48k-to-16k source clock.
        let log = "[Parsed_ashowinfo_1 @0] n:0 pts:5648000 pts_time:353 fmt:fltp channels:6 rate:48000 nb_samples:1152\n\
                   [Parsed_ashowinfo_1 @0] side data - matrix encoding: none\n\
                   [Parsed_ashowinfo_1 @0] side data - downmix: preferred type: Lt/Rt\n\
                   [Parsed_ashowinfo_1 @0] n:1 pts:5648384 pts_time:353.024 fmt:fltp channels:6 rate:48000 nb_samples:1536\n\
                   [Parsed_ashowinfo_6 @0] n:0 pts:5680000 pts_time:355 fmt:s16 channels:1 rate:16000 nb_samples:111\n\
                   [Parsed_ashowinfo_6 @0] side data - matrix encoding: none\n\
                   [Parsed_ashowinfo_6 @0] n:1 pts:5680111 pts_time:355.007 fmt:s16 channels:1 rate:16000 nb_samples:529\n";
        let clock = observe_clock(log.as_bytes(), 5_680_000, 5_680_640)
            .expect("side data is not malformed clock evidence");
        assert_eq!(
            (clock.raw_first_sample, clock.anchor_sample, clock.samples),
            (5_648_000, 5_680_000, 640)
        );
        let malformed = log.replace("pts:5680111 ", "missing_pts ");
        assert!(observe_clock(malformed.as_bytes(), 5_680_000, 5_680_640).is_err());
        assert!(clock_frame_record(
            b"[Parsed_ashowinfo_6 @0] n:1 missing_pts nb_samples:529"
        ));
        assert!(!clock_frame_record(
            b"[Parsed_ashowinfo_6 @0] side data - matrix encoding: none"
        ));
    }

    #[test]
    fn observed_clock_follows_a_new_sound_format_only_without_a_gap() {
        let log = |raw_at: i64, kept_at: i64| {
            [
                "[Parsed_ashowinfo_1 @0] n:0 pts:0 pts_time:0 fmt:fltp channels:2 rate:48000 nb_samples:48000\n".to_owned(),
                frame(6, 0, 15_984),
                format!("[Parsed_ashowinfo_1 @1] n:0 pts:{raw_at} pts_time:1 fmt:fltp channels:6 rate:44100 nb_samples:44100\n"),
                frame(6, kept_at, 32_000 - kept_at),
            ]
            .concat()
        };
        let clock = observe_clock(log(16_000, 16_000).as_bytes(), 0, 32_000).expect("runs on");
        assert_eq!((clock.anchor_sample, clock.samples), (0, 31_984));
        for (raw_at, kept_at) in [(16_161, 16_161), (15_839, 15_839), (16_000, 16_145)] {
            assert!(
                observe_clock(log(raw_at, kept_at).as_bytes(), 0, 32_000).is_err(),
                "{raw_at} {kept_at}"
            );
        }
        // Without a new format, not one sample may be missing.
        let hole = [
            frame(1, 0, 32_000),
            frame(6, 0, 15_984),
            frame(6, 16_000, 16_000),
        ]
        .concat();
        assert!(observe_clock(hole.as_bytes(), 0, 32_000).is_err());
    }

    #[test]
    fn observed_clock_accepts_coarse_timestamp_rounding_without_losing_its_sample_anchor() {
        // Decoded 48 kHz DTS frames from a source with a 1 ms container clock.
        // The timestamp correction at frame 24 jumps by more than 16 samples
        // between adjacent frames, while remaining close to the sample clock.
        let timestamps = [
            0, 168, 339, 504, 675, 845, 1_016, 1_187, 1_357, 1_528, 1_699, 1_864, 2_035, 2_205,
            2_376, 2_547, 2_717, 2_888, 3_059, 3_224, 3_395, 3_565, 3_736, 3_907, 4_096, 4_264,
        ];
        let raw_frames = |times: &[i64]| {
            times
                .iter()
                .map(|pts| frame(1, *pts, 512).replace("rate:16000", "rate:48000"))
                .collect::<String>()
        };
        let post = frame(6, 0, 4_400);
        let log = raw_frames(&timestamps) + &post;
        let tolerance = super::super::input_clock_tolerance(&serde_json::json!({
            "time_base": "1/1000",
        }));
        assert_eq!(tolerance, 33);
        assert!(observe_clock(log.as_bytes(), 0, 4_400).is_err());
        let observed = observe_source_clock(log.as_bytes(), 0, 4_400, 0, tolerance)
            .expect("coarse source clock and strictly contiguous output");
        assert_eq!((observed.anchor_sample, observed.samples), (0, 4_400));

        // A clock 5% fast leaves the sample count by half a frame in ten frames.
        let drifting: Vec<i64> = (0..12).map(|frame| frame * 161).collect();
        let drifting = raw_frames(&drifting) + &post;
        assert!(observe_source_clock(drifting.as_bytes(), 0, 4_400, 0, tolerance).is_err());
        // After missing sound the count goes on from the new timestamp: it holds
        // there, and may not run back to where it was.
        let gap = raw_frames(&[0, 168, 339, 600, 768, 939]) + &post;
        assert!(observe_source_clock(gap.as_bytes(), 0, 4_400, 0, tolerance).is_ok());
        let back = raw_frames(&[0, 168, 339, 600, 683, 854]) + &post;
        assert!(observe_source_clock(back.as_bytes(), 0, 4_400, 0, tolerance).is_err());
        let post_gap = raw_frames(&timestamps) + &frame(6, 0, 1_500) + &frame(6, 1_501, 2_899);
        assert!(observe_source_clock(post_gap.as_bytes(), 0, 4_400, 0, tolerance).is_err());
    }

    #[test]
    fn a_clock_corrected_every_few_frames_is_accepted_but_a_repeated_frame_is_not() {
        // DTS in Matroska, 512 samples a frame at 48 kHz, from two real films.
        // One steps 10 ms a frame and corrects itself every eighth.
        let grouped = |frame: i64| (frame / 8 * 8 * 512 / 48 + frame % 8 * 10) * 16;
        // The other is regular but for a 13 ms step 773.654 s in, 34.3 samples
        // more than its frame, just past two container ticks.
        const LATE_STEP: [i64; 24] = [
            0, 171, 341, 512, 683, 848, 1_008, 1_179, 1_344, 1_515, 1_680, 1_851, 2_056, 2_224,
            2_395, 2_560, 2_731, 2_901, 3_072, 3_243, 3_413, 3_584, 3_755, 3_920,
        ];
        let late_step = |frame: i64| {
            let regular = frame * 512 / 3;
            LATE_STEP.get(frame as usize).copied().unwrap_or(regular)
        };
        let window = |frames: &mut dyn Iterator<Item = i64>| {
            let raw: String = frames
                .map(|pts| frame(1, pts, 512).replace("rate:16000", "rate:48000"))
                .collect();
            observe_source_clock((raw + &frame(6, 0, 16_000)).as_bytes(), 0, 16_000, 0, 33)
        };
        for clock in [&grouped as &dyn Fn(i64) -> i64, &late_step] {
            window(&mut (0..3_750).map(clock)).expect("rounded, nothing missing");
            for at in 1..24 {
                window(&mut (0..100).filter(|n| *n != at).map(clock)).expect("silence there");
                let repeated = window(&mut (0..100).map(|n| clock(n - i64::from(n >= at))));
                let refusal = repeated.expect_err("a frame is repeated").to_string();
                // The node log names the check; the settled code is unchanged.
                assert!(
                    refusal.contains("off the sample count, limit 85"),
                    "{refusal}"
                );
                assert_eq!(
                    crate::subtitle_translation::manager::safe_reason(&refusal),
                    "source_clock_unsupported"
                );
            }
        }
    }

    #[test]
    fn long_frames_and_fine_clocks_keep_a_close_bound() {
        // Half of a 4,096-sample frame is 43 ms; the bound stays at 10.
        let long = ClockObserver::new(0, 1, 33);
        assert_eq!(long.raw_tolerance(4_096, 48_000), 160 * 48_000);
        // Short frames keep the two container ticks.
        assert_eq!(long.raw_tolerance(40, 48_000), 33 * 48_000);
        // A finer clock, such as 8 kHz audio in MP4, has little to round.
        for (time_base, samples) in [("1/8000", 5), ("1/48000", 1)] {
            let tolerance =
                super::super::input_clock_tolerance(&serde_json::json!({ "time_base": time_base }));
            assert_eq!(tolerance, samples);
            let fine = ClockObserver::new(0, 1, tolerance);
            assert_eq!(
                fine.raw_tolerance(4_096, 48_000),
                i128::from(samples) * 48_000
            );
            assert!(!clock_filter(0, 1, tolerance, false).contains("round("));
        }
    }

    #[test]
    fn observed_clock_allows_only_verified_leading_audio_delay_and_negative_preroll() {
        let delayed = frame(1, 8_000, 8_000) + &frame(6, 0, 16_000);
        assert!(observe_source_clock(delayed.as_bytes(), 0, 16_000, 8_000, 1).is_ok());
        assert!(observe_source_clock(delayed.as_bytes(), 0, 16_000, 7_000, 1).is_err());
        let negative = frame(1, -1_000, 17_000) + &frame(6, 0, 16_000);
        assert!(observe_source_clock(negative.as_bytes(), 0, 16_000, -1_000, 1).is_ok());
        let seek_overshoot = frame(1, 18_000, 1_000) + &frame(6, 16_000, 3_000);
        assert!(observe_source_clock(seek_overshoot.as_bytes(), 16_000, 19_000, 8_000, 1).is_err());
    }

    #[test]
    fn observed_clock_refuses_seek_overshoot_hidden_by_padding_and_overlap() {
        let valid = frame(1, 14_000, 2_000) + &frame(1, 16_000, 2_000) + &frame(6, 16_000, 2_000);
        let clock = observe_clock(valid.as_bytes(), 16_000, 18_000).expect("test setup");
        assert_eq!(
            (clock.raw_first_sample, clock.anchor_sample, clock.samples),
            (14_000, 16_000, 2_000)
        );
        let overshoot = frame(1, 17_000, 1_000) + &frame(6, 16_000, 2_000);
        assert!(observe_clock(overshoot.as_bytes(), 16_000, 18_000).is_err());
        let at = |second: i64| {
            let log = frame(1, 14_000, 2_000) + &frame(1, second, 2_000);
            observe_clock((log + &frame(6, 16_000, 2_000)).as_bytes(), 16_000, 18_000)
        };
        assert!(at(16_500).is_ok(), "missing sound is silence");
        assert!(at(15_900).is_err(), "sound twice");
        assert!(observe_clock(b"requested -ss1.000", 16_000, 18_000).is_err());
    }

    #[test]
    fn cues_use_observed_absolute_clock_preserve_literals_and_reject_invalid_times() {
        let asset = "ab".repeat(32);
        let cues = owned_cues(
            "WEBVTT\n\n00:00:00.000 --> 00:00:04.000\nA & B <b> literal\n\n",
            &asset,
            1,
            18 * RATE,
            24 * RATE,
            20_000,
            40_000,
        )
        .expect("test setup")
        .cues;
        assert_eq!(cues.len(), 1);
        assert_eq!((cues[0].start_ms, cues[0].end_ms), (20_000, 22_000));
        assert_eq!(cues[0].text, "A & B <b> literal");
        assert_eq!(
            cues[0].cue_id,
            cue_id(&asset, 1, 0, 20_000, 22_000, &cues[0].text).expect("test setup")
        );
        for invalid in [
            "00:00:00.000 --> 00:00:00.000",
            "00:00:02.000 --> 00:00:01.000",
            "00:00:00.001 --> 00:00:02.000",
            "00:00:60.000 --> 00:01:01.000",
            "99999999999999999999:00:00.000 --> 99999999999999999999:00:01.000",
        ] {
            assert!(owned_cues(
                &format!("WEBVTT\n\n{invalid}\nx\n\n"),
                &asset,
                1,
                18 * RATE,
                24 * RATE,
                20_000,
                40_000
            )
            .is_err());
        }
    }

    #[test]
    fn cue_overlap_is_ordered_but_no_text_deduplication_is_fabricated() {
        let asset = "ab".repeat(32);
        let vtt = "WEBVTT\n\n00:00:00.000 --> 00:00:03.000\nrepeat\n\n00:00:02.000 --> 00:00:04.000\nrepeat\n\n00:00:04.000 --> 00:00:05.000\noutside\n\n";
        let cues = owned_cues(vtt, &asset, 0, 0, 4 * RATE, 0, 4_000)
            .expect("test setup")
            .cues;
        assert_eq!(cues.len(), 2);
        assert!(cues.iter().all(|cue| cue.text == "repeat"));
        let decreasing = vtt.replace("00:00:02.000 -->", "00:00:00.000 -->").replace(
            "00:00:00.000 --> 00:00:03.000",
            "00:00:01.000 --> 00:00:03.000",
        );
        assert!(owned_cues(&decreasing, &asset, 0, 0, 4 * RATE, 0, 4_000).is_err());
    }

    #[test]
    fn a_core_of_sound_labels_is_empty_rather_than_captioned_or_failed() {
        let asset = "a".repeat(64);
        let labels = "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\n *music*\n\n00:00:02.000 --> 00:00:03.000\n[Music] (audience laughing)\n\n00:00:03.000 --> 00:00:04.000\n♪♪\n\n";
        let owned = owned_cues(labels, &asset, 0, 0, 4 * RATE, 0, 4_000).expect("labels");
        assert_eq!((owned.recognized, owned.cues.len()), (3, 0));
        assert!(signal_core_cues(owned, false)
            .expect("the recognizer answered; nothing was said")
            .is_empty());

        let mixed = "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\n*Song*\n\n00:00:01.000 --> 00:00:02.000\n(laughs) No!\n\n00:00:02.000 --> 00:00:04.000\n♪ The sky is blue ♪\n\n";
        let cues = owned_cues(mixed, &asset, 0, 0, 4 * RATE, 0, 4_000)
            .expect("mixed")
            .cues;
        assert_eq!(
            cues.iter().map(|cue| cue.text.as_str()).collect::<Vec<_>>(),
            ["(laughs) No!", "♪ The sky is blue ♪"]
        );
        // The store recomputes each ID from its place among the kept cues.
        for (index, cue) in cues.iter().enumerate() {
            assert_eq!(
                cue.cue_id,
                cue_id(&asset, 0, index, cue.start_ms, cue.end_ms, &cue.text).expect("id")
            );
        }
        assert!(!sound_label("*unclosed"));
    }

    #[test]
    fn context_attributed_speech_leaves_core_empty_but_silent_recognizer_still_fails() {
        let asset = "ab".repeat(32);
        // The last short core of a 61.14 s source: decoded window 55.0-61.14 s,
        // core 60.0-61.14 s. The recognizer dated the closing sentence 0-3.48 s
        // into the window, inside the left context the previous core owns.
        let tail = "WEBVTT\n\n00:00:00.000 --> 00:00:03.480\n normally in combination with practical experience\n\n";
        let owned = owned_cues(tail, &asset, 2, 55 * RATE, 98_240, 60_000, 61_140)
            .expect("valid recognizer output");
        assert_eq!((owned.cues.len(), owned.recognized), (0, 1));
        assert!(signal_core_cues(owned, false)
            .expect("context-owned speech")
            .is_empty());
        let silent = owned_cues("WEBVTT\n\n", &asset, 2, 55 * RATE, 98_240, 60_000, 61_140)
            .expect("well-formed empty output");
        assert_eq!(silent.recognized, 0);
        assert!(signal_core_cues(silent, false).is_err());
        let log = b"whisper_vad_segments_from_probs: Final speech segments after filtering: 0\n";
        assert!(vad_reports_no_speech(log));
        assert!(!vad_reports_no_speech(
            b"Final speech segments after filtering: 0\n"
        ));
        let silent = OwnedCues {
            recognized: 0,
            cues: Vec::new(),
        };
        assert!(signal_core_cues(silent, vad_reports_no_speech(log))
            .expect("verified no-speech coverage")
            .is_empty());
        // A cue dated past the decoded audio is no neighbour's speech either.
        let past = "WEBVTT\n\n00:00:07.000 --> 00:00:08.000\n invented\n\n";
        let owned = owned_cues(past, &asset, 2, 55 * RATE, 98_240, 60_000, 61_140)
            .expect("valid recognizer output");
        assert_eq!(owned.recognized, 0);
        assert!(signal_core_cues(owned, false).is_err());
    }

    fn wav(samples: &[i16]) -> std::fs::File {
        let mut file = tempfile::tempfile().expect("test setup");
        let bytes = u32::try_from(samples.len() * 2).expect("test setup");
        file.write_all(b"RIFF").expect("test setup");
        file.write_all(&(36 + bytes).to_le_bytes())
            .expect("test setup");
        file.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data")
            .expect("test setup");
        file.write_all(&bytes.to_le_bytes()).expect("test setup");
        for sample in samples {
            file.write_all(&sample.to_le_bytes()).expect("test setup");
        }
        file
    }

    #[test]
    fn exact_owned_zero_pcm_is_empty_coverage_but_short_or_cancelled_pcm_is_not() {
        let clock = ClockObservation {
            raw_first_sample: 0,
            anchor_sample: 0,
            samples: 4,
        };
        let cancel = CancellationToken::new();
        let mut file = wav(&[7, 0, 0, 9]);
        assert!(!inspect_pcm(&mut file, &clock, 1, 3, &cancel).expect("test setup"));
        assert!(inspect_pcm(&mut file, &clock, 0, 3, &cancel).expect("test setup"));
        assert!(inspect_pcm(&mut file, &clock, 1, 5, &cancel).is_err());
        cancel.cancel();
        assert!(inspect_pcm(&mut file, &clock, 1, 3, &cancel).is_err());
        let mut malformed = wav(&[0, 0]);
        malformed.seek(SeekFrom::Start(0)).expect("test setup");
        malformed.write_all(b"BAD!").expect("test setup");
        assert!(inspect_pcm(&mut malformed, &clock, 0, 2, &CancellationToken::new()).is_err());
    }

    /// A 60.031 s title whose audio decodes to 3 samples short of 60 s. The
    /// 30-60 s core ends early and the 31 ms final core has no audio, so both
    /// used to fail and the title never finished.
    #[test]
    fn audio_that_ends_before_the_last_core_boundary_finishes_both_cores() {
        const TITLE_END_MS: i64 = 60_031;
        let audio_end = 60_000 * 16 - 3;
        let window = |core_begin_ms: i64, core_end_ms: i64| Window {
            purpose: Purpose::Range,
            core_begin_ms,
            core_end_ms,
            begin_ms: core_begin_ms - 5_000,
            end_ms: (core_end_ms + 5_000).min(TITLE_END_MS),
            audio_index: 0,
            audio_start_samples: 0,
            input_tolerance_samples: 33,
            source_end_ms: Some(TITLE_END_MS),
        };
        let cancel = CancellationToken::new();
        for (window, heard) in [
            (window(30_000, 60_000), true),
            (window(60_000, TITLE_END_MS), false),
        ] {
            let anchor = window.begin_ms * 16;
            let clock = ClockObservation {
                raw_first_sample: anchor,
                anchor_sample: anchor,
                samples: audio_end - anchor,
            };
            let core_end = title_end_core(window, &clock);
            assert_eq!(core_end, audio_end);
            let samples = usize::try_from(clock.samples).expect("fixture samples");
            let mut pcm = wav(&vec![3; samples]);
            let core_begin = window.core_begin_ms * 16;
            assert_eq!(
                inspect_pcm(&mut pcm, &clock, core_begin, core_end, &cancel).expect("clean end"),
                heard
            );
        }
        // The bound counts from the title end, not from the core's own end: a
        // 61 s title can stop at exactly 59 s, and one sample earlier is a cut.
        let penultimate = Window {
            end_ms: 61_000,
            source_end_ms: Some(61_000),
            ..window(30_000, 60_000)
        };
        let anchor = penultimate.begin_ms * 16;
        let stopped = |end: i64| ClockObservation {
            raw_first_sample: anchor,
            anchor_sample: anchor,
            samples: end - anchor,
        };
        let bound = 61_000 * 16 - TITLE_END_SHORTFALL_SAMPLES;
        assert_eq!(title_end_core(penultimate, &stopped(bound)), bound);
        assert_eq!(
            title_end_core(penultimate, &stopped(bound - 1)),
            penultimate.core_end_ms * 16
        );
    }

    /// File 7065: the final window ends at the advertised 3608.131 s, but the
    /// DTS track's last packet ends 590 samples earlier. A clean decode there
    /// covers the final core up to the decoded end; the same shortfall before
    /// the title end, or one past the bound, still fails the range.
    #[test]
    fn a_final_window_accepts_audio_that_ends_just_before_the_title_end() {
        let window = |end_ms: i64, source_end_ms: Option<i64>| Window {
            purpose: Purpose::Range,
            core_begin_ms: 3_600_000,
            core_end_ms: end_ms,
            begin_ms: 3_598_000,
            end_ms,
            audio_index: 0,
            audio_start_samples: 0,
            input_tolerance_samples: 1,
            source_end_ms,
        };
        let decoded = |samples: i64| ClockObservation {
            raw_first_sample: 3_600_000 * 16,
            anchor_sample: 3_600_000 * 16,
            samples,
        };
        let title_end = 3_608_131;
        let short = (title_end - 3_600_000) * 16 - 590;
        let core_end = title_end * 16;
        let decoded_end = 3_600_000 * 16 + short;
        // At the title end: the decoded end bounds the core, so the strict
        // inspection that follows accepts exactly the samples that exist.
        let last = title_end_core(window(title_end, Some(title_end)), &decoded(short));
        assert_eq!(last, decoded_end);
        assert!(last <= decoded(short).anchor_sample + decoded(short).samples);
        // Full coverage at the title end keeps the window's own core end.
        let full = (title_end - 3_600_000) * 16;
        assert_eq!(
            title_end_core(window(title_end, Some(title_end)), &decoded(full)),
            core_end
        );
        // The same shortfall before the title end is still a decode failure.
        assert_eq!(
            title_end_core(window(title_end, Some(title_end + 30_000)), &decoded(short)),
            core_end
        );
        assert_eq!(
            title_end_core(window(title_end, None), &decoded(short)),
            core_end
        );
        // A shortfall past the bound, or a window with no audio at all, is
        // not the title's natural end.
        let far = (title_end - 3_600_000) * 16 - TITLE_END_SHORTFALL_SAMPLES - 1;
        assert_eq!(
            title_end_core(window(title_end, Some(title_end)), &decoded(far)),
            core_end
        );
        let short_title = 3_601_000;
        assert_eq!(
            title_end_core(window(short_title, Some(short_title)), &decoded(0)),
            short_title * 16
        );
        // Exactly the bound is still the title's natural end.
        let bound = (title_end - 3_600_000) * 16 - TITLE_END_SHORTFALL_SAMPLES;
        assert_eq!(
            title_end_core(window(title_end, Some(title_end)), &decoded(bound)),
            3_600_000 * 16 + bound
        );
        // The core before a short final one, whose audio outlasts its own core
        // end: it keeps that end, whatever the shortfall at the title end.
        let penultimate = Window {
            end_ms: title_end,
            ..window(title_end - 5_000, Some(title_end))
        };
        assert_eq!(
            title_end_core(penultimate, &decoded(short)),
            (title_end - 5_000) * 16
        );

        // The strict inspection accepts the clamped end and refuses the
        // unclamped one, which is what failed the operation on the fleet.
        let tiny = Window {
            core_begin_ms: 0,
            core_end_ms: 1,
            begin_ms: 0,
            end_ms: 1,
            ..window(1, Some(1))
        };
        let clock = ClockObservation {
            raw_first_sample: 0,
            anchor_sample: 0,
            samples: 10,
        };
        let cancel = CancellationToken::new();
        let mut pcm = wav(&[3; 10]);
        let clamped = title_end_core(tiny, &clock);
        assert_eq!(clamped, 10);
        assert!(inspect_pcm(&mut pcm, &clock, 0, clamped, &cancel).expect("clamped end"));
        assert!(inspect_pcm(&mut pcm, &clock, 0, 16, &cancel).is_err());
    }

    #[test]
    fn source_hash_checks_initial_cancellation_and_held_identity_before_qualification() {
        let mut source = tempfile::tempfile().expect("test setup");
        source.write_all(b"exact source bytes").expect("test setup");
        let identity = local_file_identity(&source).expect("test setup");
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(hash_source(source.try_clone().expect("test setup"), identity, &cancel).is_err());
        let expected = hex::encode(Sha256::digest(b"exact source bytes"));
        assert_eq!(
            hash_source(
                source.try_clone().expect("test setup"),
                identity,
                &CancellationToken::new()
            )
            .expect("test setup"),
            expected
        );
        source.write_all(b"changed").expect("test setup");
        assert!(hash_source(source, identity, &CancellationToken::new()).is_err());
    }

    #[test]
    fn resumed_source_hash_rejects_changed_content_and_cancellation_between_chunks() {
        let mut source = tempfile::tempfile().expect("source");
        source
            .write_all(&vec![1_u8; 128 * 1024 + 1])
            .expect("bytes");
        let identity = local_file_identity(&source).expect("identity");
        let mut hash = SourceHash::new(source.try_clone().expect("held"), identity).expect("hash");
        let cancel = CancellationToken::new();
        assert!(hash.step(&cancel).expect("prefix").is_none());
        cancel.cancel();
        assert!(
            hash.step(&cancel).is_err(),
            "a paused cancelled read must not publish"
        );
        // Some filesystems give consecutive writes the same ctime. Advance
        // the fixture to an observably different identity before asserting
        // that the previously captured identity is rejected.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            source.seek(SeekFrom::Start(0)).expect("rewind");
            source
                .write_all(&[2])
                .expect("replace byte without changing length");
            if local_file_identity(&source).expect("changed identity") != identity {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "fixture ctime did not advance"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            SourceHash::new(source, identity).is_err(),
            "same-sized mutation changes held identity"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn denied_source_allowance_interrupts_only_this_attempt_before_eof() {
        use crate::source_budget::SourceBudget;
        struct Denied;
        #[async_trait::async_trait]
        impl SourceBudget for Denied {
            async fn allowance(&self, _: usize) -> Result<usize, String> {
                Err("source owner cancelled".into())
            }
        }
        let parent = CancellationToken::new();
        let attempt = parent.child_token();
        let budget = TranslationBudget {
            inner: Arc::new(Denied),
            attempt: attempt.clone(),
        };
        assert_eq!(
            budget.allowance(1024).await,
            Err("source owner cancelled".into())
        );
        assert!(
            matches!(interrupted(&attempt), Err(StoreError::Task(code)) if code == "worker_interrupted")
        );
        assert!(!parent.is_cancelled());
        assert!(!parent.child_token().is_cancelled());
    }

    /// A decoder that says it started, works for two seconds and says so.
    /// Returns its path and the file it writes one line to per start.
    #[cfg(target_os = "linux")]
    fn slow_decoder(root: &Path) -> (String, std::path::PathBuf) {
        let program = root.join("decoder");
        let starts = root.join("starts");
        crate::write_test_executable(
            &program,
            format!(
                "#!/bin/sh\necho start >> '{0}'\n/bin/sleep 2\necho end >> '{0}'\nexit 3\n",
                starts.display()
            ),
            0o700,
        );
        (program.to_str().expect("decoder path").to_owned(), starts)
    }

    /// Someone watching the job's own title, so both need one disk.
    #[cfg(target_os = "linux")]
    async fn start_watching(
        store: &Arc<dyn plurx_core::store::Store>,
        job: &str,
    ) -> plurx_core::store::background_jobs_resources::ForegroundSourceToken {
        use plurx_core::store::background_jobs_resources::{
            ForegroundSourceOwner, ForegroundSourcePolicy,
        };
        let job = store
            .background_job(job)
            .await
            .expect("read job")
            .expect("job");
        let plurx_core::store::background_jobs::JobPayload::FragmentIndexBuild {
            file_id,
            source_size,
            source_mtime,
            ..
        } = serde_json::from_value(job.payload).expect("typed payload")
        else {
            panic!("the fixture is an index build");
        };
        let now = crate::clock::clock_ms();
        store
            .register_foreground_source(
                ForegroundSourceOwner {
                    owner_id: uuid::Uuid::new_v4().to_string(),
                    lifetime_id: "caption-read".into(),
                    session_incarnation: uuid::Uuid::new_v4().to_string(),
                    producer_attempt: "producer-1".into(),
                    node_id: "node-a".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    file_id,
                    source_size,
                    source_mtime,
                    source_generation: "caption-read".into(),
                    policy: ForegroundSourcePolicy::Rolling,
                },
                now,
                now + 20_000,
            )
            .await
            .expect("register")
            .expect("the viewer reads")
    }

    #[cfg(target_os = "linux")]
    const WHOLE_FIRST_RANGE: Window = Window {
        purpose: Purpose::Range,
        core_begin_ms: 0,
        core_end_ms: 30_000,
        begin_ms: 0,
        end_ms: 30_000,
        audio_index: 0,
        audio_start_samples: 0,
        input_tolerance_samples: 1,
        source_end_ms: None,
    };

    #[cfg(target_os = "linux")]
    async fn until_written(path: &Path, text: &str) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !std::fs::read_to_string(path).is_ok_and(|have| have.contains(text)) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the decoder reaches this point");
    }

    /// The job gave its disk reader back, which it does only once its child is
    /// proved stopped.
    #[cfg(target_os = "linux")]
    async fn until_reader_given_back(store: &Arc<dyn plurx_core::store::Store>) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let holders = store
                    .source_io_holders(crate::clock::clock_ms())
                    .await
                    .expect("holders");
                if holders
                    .iter()
                    .any(|held| held.phase.as_deref() == Some("source_paused"))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the job gives its reader back");
    }

    /// Playback that needs the disk used to end the decoder, and the job began
    /// again from nothing at every buffer fill.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_caption_decode_stops_for_playback_and_goes_on_where_it_was() {
        let (store, job, active) = crate::background_jobs::tests::active().await;
        let dir = tempfile::tempdir().expect("decoder workspace");
        let root = dir.path().canonicalize().expect("canonical workspace");
        let (decoder, starts) = slow_decoder(&root);
        let source = tempfile::tempfile().expect("held file");
        let cancel = CancellationToken::new();
        let decode = crate::background_jobs::budgeted(
            active.fence().source_budget(),
            decode_window(&source, WHOLE_FIRST_RANGE, &root, &decoder, &cancel),
        );
        let viewer = async {
            until_written(&starts, "start").await;
            let watching = start_watching(&store, &job).await;
            until_reader_given_back(&store).await;
            // Twice the decoder's own run time.
            tokio::time::sleep(Duration::from_secs(4)).await;
            assert_eq!(
                std::fs::read_to_string(&starts).expect("starts"),
                "start\n",
                "the decoder is stopped while playback reads"
            );
            assert!(store
                .release_foreground_source(watching, crate::clock::clock_ms())
                .await
                .expect("the viewer's read ends"));
        };
        let (decoded, ()) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(decode, viewer)
        })
        .await
        .expect("the decode finishes");
        // Its own exit status proves the one child ran to its end.
        let error = decoded.err().expect("the fixture decoder exits 3");
        assert!(
            error.to_string().contains("exit status: 3"),
            "the decoder was ended instead of stopped: {error}"
        );
        assert_eq!(
            std::fs::read_to_string(&starts).expect("starts"),
            "start\nend\n"
        );
        assert!(!cancel.is_cancelled());
        active.finish().await;
    }

    /// Leaving while the decoder is stopped ends the read, not the job's claim,
    /// which the job still needs to settle.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_caption_decode_cancelled_while_stopped_keeps_the_jobs_claim() {
        let (store, job, active) = crate::background_jobs::tests::active().await;
        let dir = tempfile::tempdir().expect("decoder workspace");
        let root = dir.path().canonicalize().expect("canonical workspace");
        let (decoder, starts) = slow_decoder(&root);
        let source = tempfile::tempfile().expect("held file");
        let cancel = CancellationToken::new();
        let decode = plurx_core::process::bounded::cancellable(
            cancel.clone(),
            crate::background_jobs::budgeted(
                active.fence().source_budget(),
                decode_window(&source, WHOLE_FIRST_RANGE, &root, &decoder, &cancel),
            ),
        );
        let viewer = async {
            until_written(&starts, "start").await;
            let _watching = start_watching(&store, &job).await;
            until_reader_given_back(&store).await;
            cancel.cancel();
        };
        let (decoded, ()) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(decode, viewer)
        })
        .await
        .expect("a stopped decoder still ends");
        let error = decoded.err().expect("the read was cancelled");
        assert!(error.to_string().contains("worker_interrupted"), "{error}");
        assert_eq!(std::fs::read_to_string(&starts).expect("starts"), "start\n");
        assert!(!active.fence().loss_token().is_cancelled());
        assert!(
            active
                .fence()
                .settle(plurx_core::store::background_jobs::JobSettlement::Yield {
                    error_code: Some("worker_interrupted".into()),
                    checkpoint: None,
                    not_before_ms: crate::clock::clock_ms(),
                })
                .await
                .expect("settle"),
            "the job is queued again at once"
        );
        active.finish().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelled_range_decoder_yields_without_cancelling_its_manager() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("decoder workspace");
        let root = dir.path().canonicalize().expect("canonical workspace");
        let program = root.join("decoder");
        std::fs::write(
            &program,
            "#!/bin/sh\nfor out do :; done\necho ready > \"$out\"\nexec /bin/sleep 10\n",
        )
        .expect("write decoder");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700))
            .expect("executable decoder");
        let source = tempfile::tempfile().expect("held file");
        let parent = CancellationToken::new();
        let child = parent.child_token();
        let window = Window {
            purpose: Purpose::Range,
            core_begin_ms: 0,
            core_end_ms: 30_000,
            begin_ms: 0,
            end_ms: 30_000,
            audio_index: 0,
            audio_start_samples: 0,
            input_tolerance_samples: 1,
            source_end_ms: None,
        };
        let decode = plurx_core::process::bounded::cancellable(
            child.clone(),
            decode_window(
                &source,
                window,
                &root,
                program.to_str().expect("decoder path"),
                &child,
            ),
        );
        tokio::pin!(decode);
        let marker = root.join("audio.wav");
        tokio::select! {
            result = &mut decode => panic!("decoder exited before cancellation: {:?}", result.err()),
            () = async { while !marker.exists() { tokio::time::sleep(Duration::from_millis(10)).await; } } => child.cancel(),
        }
        let error = decode.await.err().expect("interrupted decoder");
        assert!(
            matches!(&error, StoreError::Task(code) if code == "worker_interrupted"),
            "{error:?}"
        );
        assert!(!parent.is_cancelled());

        // A failed decoder without preemption must still fail the range, with
        // its exit status kept for the node log ahead of the stable code.
        let failure = decode_window(&source, window, &root, "/usr/bin/false", &parent)
            .await
            .err()
            .expect("decoder reported an error");
        assert!(
            matches!(&failure, StoreError::Task(message)
                if message.starts_with("range decode exit status: 1")
                    && message.ends_with(": decode_failed")),
            "{failure:?}"
        );
        assert_eq!(
            crate::subtitle_translation::manager::safe_reason(&failure.to_string()),
            "decode_failed"
        );
    }

    fn test_decoder() -> String {
        let configured = crate::ffmpeg::ffmpeg_bin();
        if Path::new(&configured).is_absolute() {
            return configured;
        }
        // Unit input discovery only. Production always obtains its trusted
        // absolute packaged utility and the common launcher rejects bare PATH.
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|directory| directory.join(&configured))
            .find(|path| path.is_file())
            .and_then(|path| path.canonicalize().ok())
            .expect("actual FFmpeg is required for the decoder regression")
            .to_string_lossy()
            .into_owned()
    }

    #[tokio::test]
    async fn actual_multichannel_decoder_keeps_clock_frames_past_side_data_log_budget() {
        decode_surround_window("eac3", "5.1", "640k", 1).await;
    }

    #[tokio::test]
    async fn full_dts_surround_window_retains_every_clock_frame() {
        // 512 samples per frame at 48 kHz produce three times as many
        // clock records as E-AC-3, even with all side data filtered out.
        decode_surround_window("dca", "5.1(side)", "768k", 1).await;
    }

    #[tokio::test]
    async fn full_truehd_window_reads_a_clock_log_too_long_to_keep() {
        // 40 samples per frame at 48 kHz: over 100,000 clock records for one
        // window, more than 10 MiB of log. Matroska's 1 ms clock rounds the
        // 0.83 ms frames, hence the measured container allowance.
        decode_surround_window("truehd", "5.1(side)", "0", 33).await;
    }

    /// Runs generated film audio through the window filter: the observed clock
    /// and the 16 kHz sound.
    async fn filtered_window(
        input: &str,
        begin: i64,
        end: i64,
        audio_start: i64,
        tolerance: i64,
    ) -> (ClockObservation, Vec<u8>) {
        let root = tempfile::tempdir().expect("owned output directory");
        let pcm = root.path().join("late.pcm");
        let seconds = ((end - begin) / RATE).to_string();
        let mut decode = tokio::process::Command::new(test_decoder());
        decode
            .args(["-nostdin", "-nostats", "-v", "info", "-y", "-copyts"])
            .args(["-threads", "1", "-filter_threads", "1", "-f", "lavfi", "-i"])
            .arg(input)
            .args([
                "-af",
                &clock_filter(begin, end, tolerance, begin < audio_start),
            ])
            .args(["-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"])
            .args(["-t", &seconds, "-f", "s16le"])
            .arg(&pcm);
        let clock = Arc::new(std::sync::Mutex::new(ClockObserver::new(
            begin, end, tolerance,
        )));
        let observed = Arc::clone(&clock);
        let output = plurx_core::process::bounded::output_command_clean_env_folding_stderr_lines(
            &mut decode,
            Duration::from_secs(60),
            MAX_DECODE_STDOUT_BYTES,
            plurx_core::process::ChildWork::background("late window fixture"),
            Box::new(move |line| observed.lock().expect("clock").line(line)),
        )
        .await
        .expect("the window ends");
        assert!(output.status.success());
        let clock = clock
            .lock()
            .expect("clock")
            .finish(audio_start)
            .expect("window clock");
        (clock, std::fs::read(&pcm).expect("decoded window"))
    }

    /// 40-sample frames in eight channels, 18 minutes into a film. The input is
    /// generated at that position, so no long file is needed.
    #[tokio::test]
    async fn a_late_eight_channel_window_starts_where_it_was_asked_to() {
        let (begin, end) = (1_075 * RATE, 1_115 * RATE);
        let (clock, pcm) =
            filtered_window(crate::audio_window::LATE_SURROUND, begin, end, 0, 33).await;
        assert_eq!(clock.anchor_sample, begin);
        assert_eq!(clock.samples, end - begin);
        crate::audio_window::assert_late_surround(&pcm, 40);
    }

    /// A tone in 512-sample frames whose timestamps step 10 ms and are corrected
    /// every eighth frame, as some films carry DTS. It starts 1,080 s in.
    #[tokio::test]
    async fn sound_with_grouped_timestamps_is_heard_without_cuts() {
        let (begin, end) = (1_075 * RATE, 1_085 * RATE);
        let input = "aevalsrc=gte(t\\,7)*0.5*sin(880*PI*t):s=48000:d=14,asetnsamples=512,asetpts=1073*48000+48*(floor(floor(N/4096)*4096/48)+10*mod(floor(N/512)\\,8))";
        let (clock, pcm) = filtered_window(input, begin, end, 0, 33).await;
        assert_eq!(clock.anchor_sample, begin);
        assert_eq!(clock.samples, end - begin);
        let sound: Vec<f64> = pcm
            .chunks_exact(2)
            .map(|sample| f64::from(i16::from_le_bytes([sample[0], sample[1]])))
            .collect();
        assert_eq!(sound.len(), 160_000);
        let start = sound.iter().position(|sample| sample.abs() > 1_000.0);
        let start = start.expect("the tone is heard");
        assert!(start.abs_diff(80_000) <= 85, "the tone starts at {start}");
        // Clear of the resampler's ringing at the start.
        let broken = crate::audio_window::tone_breaks(&sound[start + 200..]);
        assert_eq!(broken, Vec::<usize>::new(), "the tone is cut");
        assert!(sound.iter().any(|sample| *sample > 8_000.0));
    }

    /// A film's TrueHD began with one 40-sample frame at 32 ms and the next at
    /// 100 ms, and was refused captions from start to end for it. Here 250 ms
    /// more are missing from 4 s on, and two hours from 8 s on.
    #[tokio::test]
    async fn missing_sound_is_silence_and_the_rest_stays_on_time() {
        // A millisecond clock with very short frames, and an exact clock.
        keeps_missing_sound_as_silence(40, "floor", 33).await;
        keeps_missing_sound_as_silence(480, "", 1).await;
        // Without the cap FFmpeg takes gigabytes for the two hours.
        for tolerance in [33, 1] {
            assert!(clock_filter(0, 160_000, tolerance, true).contains("min(PTS,176000)"));
        }
    }

    async fn keeps_missing_sound_as_silence(frame: i64, rounded: &str, tolerance: i64) {
        let input = format!(
            "aevalsrc=0.5*sin(880*PI*t):s=48000:d=12,asetnsamples={frame},asetpts=48*{rounded}((N+if(gte(N\\,{frame})\\,4800-{frame}\\,1536))/48+250*gte(N\\,192000)+7200000*gte(N\\,384000))"
        );
        let (clock, pcm) = filtered_window(&input, 0, 10 * RATE, 512, tolerance).await;
        assert_eq!((clock.anchor_sample, clock.samples), (0, 10 * RATE));
        let sound: Vec<f64> = pcm
            .chunks_exact(2)
            .map(|sample| f64::from(i16::from_le_bytes([sample[0], sample[1]])))
            .collect();
        assert_eq!(sound.len(), 160_000);
        // Clear of the resampler's ringing and settling at each edge.
        let loudest = |from: usize, to: usize| {
            let part = &sound[from + 200..to - 200];
            part.iter().fold(0.0_f64, |most, now| most.max(now.abs()))
        };
        for (from, to) in [(600, 1_600), (65_600, 69_600), (133_600, 160_000)] {
            assert!(loudest(from, to) < 20.0, "{from}..{to} is silent");
        }
        for (from, to) in [(1_600, 65_600), (69_600, 133_600)] {
            assert!(loudest(from, to) > 8_000.0, "{from}..{to} is heard");
            let breaks = crate::audio_window::tone_breaks(&sound[from + 240..to - 240]);
            assert_eq!(breaks, Vec::<usize>::new(), "{from}..{to} is cut");
        }
    }

    /// Recorded television goes from stereo to surround partway. A window with
    /// that in it used to be refused.
    #[tokio::test]
    async fn a_window_is_heard_across_a_change_of_sound_format() {
        let root = tempfile::tempdir().expect("owned fixture");
        let root = root.path().canonicalize().expect("canonical fixture root");
        let path = root.join("both.ts");
        crate::audio_window::tests::write_changing_soundtrack(&root, &path).await;
        let source = plurx_core::fs_secure::open_read_nofollow(&path)
            .await
            .expect("held fixture")
            .into_std()
            .await;
        let scratch = root.join("decode");
        std::fs::create_dir(&scratch).expect("owned decode directory");
        let window = Window {
            purpose: Purpose::Range,
            begin_ms: 3_000,
            end_ms: 7_000,
            core_begin_ms: 3_500,
            core_end_ms: 6_500,
            audio_index: 0,
            audio_start_samples: 0,
            input_tolerance_samples: 1,
            source_end_ms: None,
        };
        let decoded = decode_window(
            &source,
            window,
            &scratch,
            &test_decoder(),
            &CancellationToken::new(),
        )
        .await
        .expect("the window is decoded");
        assert!(decoded.clock.samples.abs_diff(64_000) <= 160);
        let bytes = std::fs::read(scratch.join("audio.wav")).expect("decoded sound");
        let sound: Vec<f64> = bytes[bytes.len() - decoded.clock.samples as usize * 2..]
            .chunks_exact(2)
            .map(|sample| f64::from(i16::from_le_bytes([sample[0], sample[1]])))
            .collect();
        let heard = crate::audio_window::tests::heard(&sound);
        // Stereo to 5 s, silence to 6 s, then surround.
        assert_eq!(&heard[..20], "#".repeat(20), "{heard}");
        assert_eq!(&heard[22..29], ".......", "{heard}");
        assert_eq!(&heard[31..39], "#".repeat(8), "{heard}");
    }

    async fn decode_surround_window(
        codec: &str,
        layout: &str,
        bitrate: &str,
        input_tolerance_samples: i64,
    ) {
        let root = tempfile::tempdir().expect("owned surround fixture");
        let root = root.path().canonicalize().expect("canonical fixture root");
        let source_path = root.join("surround.mkv");
        let decoder = test_decoder();
        let mut generate = tokio::process::Command::new(&decoder);
        generate
            .args([
                "-nostdin",
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=44",
                "-ac",
                "6",
                "-channel_layout",
                layout,
                "-c:a",
                codec,
                "-strict",
                "experimental",
                "-b:a",
                bitrate,
                "-threads",
                "1",
                "-f",
                "matroska",
            ])
            .arg(&source_path);
        // Two seconds on an idle machine, more than twenty beside a full test run.
        child_output(&mut generate, Duration::from_secs(120), 8192, false)
            .await
            .expect("actual surround fixture encoder");
        let source = plurx_core::fs_secure::open_read_nofollow(&source_path)
            .await
            .expect("held surround fixture")
            .into_std()
            .await;
        let scratch = root.join("decode");
        std::fs::create_dir(&scratch).expect("owned decode directory");
        let decoded = decode_window(
            &source,
            Window {
                purpose: Purpose::Range,
                begin_ms: 2_000,
                end_ms: 42_000,
                core_begin_ms: 7_000,
                core_end_ms: 37_000,
                audio_index: 0,
                audio_start_samples: 0,
                input_tolerance_samples,
                source_end_ms: None,
            },
            &scratch,
            &decoder,
            &CancellationToken::new(),
        )
        .await
        .expect("full surround window retains observed timestamps despite side data");
        assert_eq!(decoded.clock.anchor_sample, 32_000);
        assert_eq!(decoded.clock.samples, 640_000);
        assert!(decoded.has_signal);
    }

    #[tokio::test]
    async fn opening_window_keeps_the_first_frame_after_matroska_audio_priming() {
        let root = tempfile::tempdir().expect("owned priming fixture");
        let root = root.path().canonicalize().expect("canonical fixture root");
        let source_path = root.join("primed.mkv");
        let decoder = test_decoder();
        let mut generate = tokio::process::Command::new(&decoder);
        // The AAC priming packet lands at -21 ms and real audio starts at zero.
        generate
            .args([
                "-nostdin",
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=8",
                "-c:a",
                "aac",
                "-avoid_negative_ts",
                "disabled",
                "-f",
                "matroska",
            ])
            .arg(&source_path);
        child_output(&mut generate, Duration::from_secs(20), 8192, false)
            .await
            .expect("actual primed fixture encoder");
        let source = plurx_core::fs_secure::open_read_nofollow(&source_path)
            .await
            .expect("held primed fixture")
            .into_std()
            .await;
        // 33 samples is the measured allowance for a 1 ms container clock.
        for (index, (begin_ms, end_ms)) in [(0, 4_000), (3_000, 7_000)].into_iter().enumerate() {
            let scratch = root.join(format!("decode-{index}"));
            std::fs::create_dir(&scratch).expect("owned decode directory");
            let decoded = decode_window(
                &source,
                Window {
                    purpose: Purpose::Range,
                    begin_ms,
                    end_ms,
                    core_begin_ms: begin_ms,
                    core_end_ms: end_ms,
                    audio_index: 0,
                    audio_start_samples: 0,
                    input_tolerance_samples: 33,
                    source_end_ms: None,
                },
                &scratch,
                &decoder,
                &CancellationToken::new(),
            )
            .await
            .expect("primed Matroska audio keeps a verified source clock");
            assert!(decoded.clock.raw_first_sample <= begin_ms * 16);
            assert_eq!(decoded.clock.anchor_sample, begin_ms * 16);
            assert_eq!(decoded.clock.samples, 64_000);
            assert!(decoded.has_signal);
        }
    }

    #[tokio::test]
    async fn actual_decoder_bounds_long_source_deep_seek_and_rewinds_held_fd() {
        let mut source = tempfile::tempfile().expect("test setup");
        let bytes = 3_600_u32 * 16_000 * 2;
        source.write_all(b"RIFF").expect("test setup");
        source
            .write_all(&(36 + bytes).to_le_bytes())
            .expect("test setup");
        source
            .write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data")
            .expect("test setup");
        source.write_all(&bytes.to_le_bytes()).expect("test setup");
        source.set_len(44 + u64::from(bytes)).expect("test setup");
        for sample in [8_000_u64, 1_800 * 16_000 + 8_000] {
            source
                .seek(SeekFrom::Start(44 + sample * 2))
                .expect("test setup");
            source
                .write_all(&12_000_i16.to_le_bytes())
                .expect("test setup");
        }
        let decoder = test_decoder();
        let cancel = CancellationToken::new();
        let started = std::time::Instant::now();
        for (begin_ms, end_ms, core_begin_ms, core_end_ms) in [
            (0, 3_000, 0, 2_000),
            (1_799_000, 1_802_000, 1_800_000, 1_801_000),
        ] {
            source.seek(SeekFrom::End(0)).expect("test setup");
            let scratch = tempfile::tempdir().expect("test setup");
            let window = Window {
                purpose: Purpose::Range,
                begin_ms,
                end_ms,
                core_begin_ms,
                core_end_ms,
                audio_index: 0,
                audio_start_samples: 0,
                input_tolerance_samples: 1,
                source_end_ms: None,
            };
            // The held-capability opener rejects symlinked ancestors such as
            // macOS /var. Match the canonical runtime root used in production.
            let scratch_root = scratch.path().canonicalize().expect("canonical scratch");
            let pcm = decode_window(&source, window, &scratch_root, &decoder, &cancel)
                .await
                .expect("test setup");
            assert_eq!(pcm.clock.anchor_sample, begin_ms * 16);
            assert_eq!(pcm.clock.samples, 48_000);
            assert!(pcm.clock.raw_first_sample <= pcm.clock.anchor_sample);
            assert!(pcm.has_signal);
            assert!((96_044..=96_512).contains(&pcm.identity.size)); // bounded actual WAV metadata
        }
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "short/deep windows must not decode the full hour"
        );
    }

    #[cfg(target_os = "linux")]
    const OWNED_GROUP_TEST: &str = "subtitle_translation::runtime::tests::actual_timeout_and_cancellation_reap_owned_child_group_before_return";

    fn announced_children(path: &Path) -> Option<(i32, i32)> {
        let text = std::fs::read_to_string(path).ok()?;
        let mut fields = text.split_whitespace();
        let leader = fields.next()?.parse::<i32>().ok()?;
        let descendant = fields.next()?.parse::<i32>().ok()?;
        (fields.next().is_none() && leader > 1 && descendant > 1 && leader != descendant)
            .then_some((leader, descendant))
    }

    #[cfg(target_os = "linux")]
    fn linux_process_identity(pid: i32) -> Option<(i32, i32, String)> {
        let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let fields: Vec<_> = text
            .get(text.rfind(')')? + 2..)?
            .split_whitespace()
            .collect();
        Some((
            fields.get(1)?.parse().ok()?,
            fields.get(2)?.parse().ok()?,
            fields.first()?.to_string(),
        ))
    }

    #[cfg(target_os = "linux")]
    fn cleanup_announced_groups(root: &Path, owner: i32) {
        for mode in ["timeout", "cancel"] {
            let Some((leader, descendant)) = announced_children(&root.join(format!("{mode}.pid")))
            else {
                continue;
            };
            let leader_owned = linux_process_identity(leader)
                .is_some_and(|(parent, group, _)| parent == owner && group == leader);
            let descendant_owned =
                linux_process_identity(descendant).is_some_and(|(parent, group, _)| {
                    group == leader && (parent == owner || (parent == leader && leader_owned))
                });
            if leader_owned || descendant_owned {
                // A fresh private announcement plus a live PPID/PGID match binds this signal.
                unsafe {
                    libc::kill(-leader, libc::SIGKILL);
                }
            }
            if owner == std::process::id() as i32 {
                // Only this isolated subreaper can adopt this exact announced descendant.
                let until = std::time::Instant::now() + Duration::from_secs(2);
                loop {
                    let result =
                        unsafe { libc::waitpid(descendant, std::ptr::null_mut(), libc::WNOHANG) };
                    if result != 0 || std::time::Instant::now() >= until {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn validate_reaper_guard(
        root: &Path,
        nonce: &str,
        parent: u32,
        args: &[String],
    ) -> std::io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let refuse = || {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid isolated reaper protocol",
            )
        };
        if nonce.len() != 32
            || !nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
            || !args.iter().map(String::as_str).eq([
                "--exact",
                OWNED_GROUP_TEST,
                "--nocapture",
                "--test-threads=1",
            ])
            || root.canonicalize()? != root
        {
            return Err(refuse());
        }
        let directory = std::fs::symlink_metadata(root)?;
        let guard = std::fs::symlink_metadata(root.join("guard"))?;
        if !directory.is_dir()
            || directory.mode() & 0o7777 != 0o700
            || !guard.is_file()
            || guard.mode() & 0o7777 != 0o600
            || guard.nlink() != 1
            || directory.uid() != unsafe { libc::geteuid() }
            || guard.uid() != directory.uid()
            || std::fs::read_to_string(root.join("guard"))?
                != format!("{nonce}\n{parent}\n{OWNED_GROUP_TEST}\n")
        {
            return Err(refuse());
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn claim_reaper_guard(
        root: &Path,
        nonce: &str,
        parent: u32,
        args: &[String],
    ) -> std::io::Result<std::fs::File> {
        use std::os::unix::fs::OpenOptionsExt;
        validate_reaper_guard(root, nonce, parent, args)?;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(root.join("claim"))
    }

    #[cfg(target_os = "linux")]
    #[allow(clippy::disallowed_methods)] // Re-exec isolates test-only process-wide subreaper state.
    fn isolated_reaper_process() -> Option<std::path::PathBuf> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        const NONCE: &str = "PLURX_TEST_SUBTITLE_REAPER_NONCE";
        const ROOT: &str = "PLURX_TEST_SUBTITLE_REAPER_ROOT";
        match (std::env::var(NONCE), std::env::var_os(ROOT)) {
            (Ok(nonce), Some(root)) => {
                let root = std::path::PathBuf::from(root);
                let args: Vec<_> = std::env::args().skip(1).collect();
                let mut claim =
                    claim_reaper_guard(&root, &nonce, unsafe { libc::getppid() } as u32, &args)
                        .expect("isolated reaper protocol must be fresh, exact and exclusive");
                write!(claim, "{nonce}\n{}\n", std::process::id()).expect("write isolated claim");
                // The exact filter isolates this test body; its Tokio runtime is not created yet.
                assert_eq!(
                    unsafe {
                        libc::prctl(
                            libc::PR_SET_CHILD_SUBREAPER,
                            1 as libc::c_ulong,
                            0 as libc::c_ulong,
                            0 as libc::c_ulong,
                            0 as libc::c_ulong,
                        )
                    },
                    0,
                    "subreaper setup failed: {}",
                    std::io::Error::last_os_error()
                );
                Some(root)
            }
            (Err(std::env::VarError::NotPresent), None) => {
                let scratch = tempfile::tempdir().expect("isolated reaper directory");
                std::fs::set_permissions(scratch.path(), std::fs::Permissions::from_mode(0o700))
                    .expect("secure fresh empty reaper directory");
                let root = scratch
                    .path()
                    .canonicalize()
                    .expect("canonical isolated directory");
                let nonce = uuid::Uuid::new_v4().simple().to_string();
                let mut guard = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(root.join("guard"))
                    .expect("fresh isolated guard");
                write!(
                    guard,
                    "{nonce}\n{}\n{OWNED_GROUP_TEST}\n",
                    std::process::id()
                )
                .expect("write guard");
                let log = std::fs::OpenOptions::new()
                    .read(true)
                    .append(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(root.join("output"))
                    .expect("private child capture");
                let mut child =
                    std::process::Command::new(std::env::current_exe().expect("test executable"))
                        .args([
                            "--exact",
                            OWNED_GROUP_TEST,
                            "--nocapture",
                            "--test-threads=1",
                        ])
                        .env(NONCE, &nonce)
                        .env(ROOT, &root)
                        .stdin(std::process::Stdio::null())
                        .stdout(log.try_clone().expect("capture clone"))
                        .stderr(log)
                        .spawn()
                        .expect("spawn isolated reaper test");
                let until = std::time::Instant::now() + Duration::from_secs(30);
                let mut refusal = None;
                let status = loop {
                    let bytes = std::fs::metadata(root.join("output"))
                        .expect("capture size")
                        .len();
                    if bytes > 8 * 1024 * 1024 || std::time::Instant::now() >= until {
                        refusal = Some(if bytes > 8 * 1024 * 1024 {
                            "capture exceeds 8 MiB"
                        } else {
                            "30 s isolated protocol deadline"
                        });
                        cleanup_announced_groups(&root, child.id() as i32);
                        if child.try_wait().expect("observe refused child").is_none() {
                            if let Err(error) = child.kill() {
                                assert!(
                                    child.try_wait().expect("observe kill race").is_some(),
                                    "isolated child kill failed: {error}"
                                );
                            }
                            let reap_until = std::time::Instant::now() + Duration::from_secs(2);
                            while child.try_wait().expect("reap refused child").is_none() {
                                assert!(
                                    std::time::Instant::now() < reap_until,
                                    "refused isolated child PID={} did not reap after SIGKILL; identity={:?}",
                                    child.id(),
                                    linux_process_identity(child.id() as i32)
                                );
                                std::thread::sleep(Duration::from_millis(10));
                            }
                        }
                        break None;
                    }
                    if let Some(status) = child.try_wait().expect("observe isolated child") {
                        break Some(status);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                };
                let mut output =
                    std::fs::File::open(root.join("output")).expect("open child diagnostics");
                let begin = output
                    .metadata()
                    .expect("capture metadata")
                    .len()
                    .saturating_sub(16 * 1024);
                output
                    .seek(SeekFrom::Start(begin))
                    .expect("seek diagnostics tail");
                let mut tail = Vec::new();
                output
                    .take(16 * 1024)
                    .read_to_end(&mut tail)
                    .expect("read bounded diagnostics tail");
                let tail = String::from_utf8_lossy(&tail);
                let expected = format!("{nonce}\n{}\n", child.id());
                assert!(
                    status.is_some_and(|status| status.success())
                        && std::fs::read(root.join("claim")).ok().as_deref()
                            == Some(expected.as_bytes())
                        && std::fs::read(root.join("done")).ok().as_deref()
                            == Some(expected.as_bytes()),
                    "isolated owned-group test failed: status={status:?}, refusal={refusal:?}\n{tail}"
                );
                None
            }
            _ => panic!("partial isolated reaper environment is forbidden"),
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn isolated_reaper_guard_refuses_wrong_filter_nonce_parent_and_replay() {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let scratch = tempfile::tempdir().expect("test setup");
        std::fs::set_permissions(scratch.path(), std::fs::Permissions::from_mode(0o700))
            .expect("secure fresh empty reaper directory");
        let root = scratch.path().canonicalize().expect("test setup");
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let parent = std::process::id();
        let mut guard = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(root.join("guard"))
            .expect("test setup");
        write!(guard, "{nonce}\n{parent}\n{OWNED_GROUP_TEST}\n").expect("test setup");
        let args: Vec<String> = [
            "--exact",
            OWNED_GROUP_TEST,
            "--nocapture",
            "--test-threads=1",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        validate_reaper_guard(&root, &nonce, parent, &args).expect("valid exact child protocol");
        let mut wrong_filter = args.clone();
        wrong_filter[1] = "another_test".into();
        assert!(claim_reaper_guard(&root, &nonce, parent, &wrong_filter).is_err());
        let mut wrong_nonce = nonce.clone().into_bytes();
        wrong_nonce[0] = if wrong_nonce[0] == b'0' { b'1' } else { b'0' };
        let wrong_nonce = String::from_utf8(wrong_nonce).expect("hex nonce");
        assert!(claim_reaper_guard(&root, &wrong_nonce, parent, &args).is_err());
        assert!(claim_reaper_guard(&root, &nonce, parent + 1, &args).is_err());
        assert!(
            !root.join("claim").exists(),
            "validation must not mutate or activate a subreaper"
        );
        let claim = claim_reaper_guard(&root, &nonce, parent, &args).expect("first exact claim");
        assert_eq!(
            claim_reaper_guard(&root, &nonce, parent, &args)
                .expect_err("replay must fail")
                .kind(),
            std::io::ErrorKind::AlreadyExists
        );
        drop(claim);
    }

    #[test]
    fn actual_timeout_and_cancellation_reap_owned_child_group_before_return() {
        #[cfg(target_os = "linux")]
        let root = match isolated_reaper_process() {
            Some(root) => root,
            None => return,
        };
        #[cfg(not(target_os = "linux"))]
        let scratch = tempfile::tempdir().expect("test setup");
        #[cfg(not(target_os = "linux"))]
        let root = scratch.path().to_path_buf();
        let result = std::panic::catch_unwind(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(check_owned_child_groups(&root));
        });
        #[cfg(target_os = "linux")]
        if result.is_err() {
            cleanup_announced_groups(&root, std::process::id() as i32);
        }
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let claim = std::fs::read(root.join("claim")).expect("read isolated claim");
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(root.join("done"))
                .expect("fresh completion receipt")
                .write_all(&claim)
                .expect("record successful isolated checks");
        }
    }

    async fn check_owned_child_groups(root: &Path) {
        for cancelled in [false, true] {
            let mode = if cancelled { "cancel" } else { "timeout" };
            let pid_path = root.join(format!("{mode}.pid"));
            let mut command = tokio::process::Command::new("/bin/sh");
            command
                .args([
                    "-c",
                    "/bin/sleep 60 & child=$!; printf '%s %s\\n' \"$$\" \"$child\" > \"$1\"; wait",
                    "owned-group",
                ])
                .arg(&pid_path);
            let cancel = CancellationToken::new();
            let operation = plurx_core::process::bounded::cancellable(
                cancel.clone(),
                child_output(
                    &mut command,
                    if cancelled {
                        Duration::from_secs(10)
                    } else {
                        Duration::from_millis(300)
                    },
                    4096,
                    false,
                ),
            );
            tokio::pin!(operation);
            if cancelled {
                tokio::select! {
                    result = &mut operation => panic!("mode={mode}: child exited before cancellation: {result:?}"),
                    result = tokio::time::timeout(Duration::from_secs(2), async {
                        while announced_children(&pid_path).is_none() { tokio::time::sleep(Duration::from_millis(10)).await; }
                    }) => { result.expect("owned child pair must be observed before cancellation"); cancel.cancel(); },
                }
            }
            let error = operation.await.expect_err("owned operation must fail");
            let expected = if cancelled {
                "worker_interrupted"
            } else {
                "decode_failed"
            };
            assert!(
                matches!(&error, StoreError::Task(reason) if reason == expected),
                "mode={mode}: expected mapped errorKind={expected}, actual={error:?}"
            );
            let (leader, descendant) =
                announced_children(&pid_path).expect("complete owned PID pair");
            let until = tokio::time::Instant::now() + Duration::from_secs(3);
            let mut empty = 0;
            #[cfg(target_os = "linux")]
            let mut descendant_reaped = false;
            loop {
                #[cfg(target_os = "linux")]
                if !descendant_reaped {
                    let mut status = 0;
                    let waited = unsafe { libc::waitpid(descendant, &mut status, libc::WNOHANG) };
                    let wait_error = (waited < 0).then(std::io::Error::last_os_error);
                    assert!(
                        waited >= 0,
                        "mode={mode} PID={descendant} identity={:?} errorKind={:?}: {}",
                        linux_process_identity(descendant),
                        wait_error.as_ref().map(std::io::Error::kind),
                        wait_error
                            .as_ref()
                            .map(ToString::to_string)
                            .unwrap_or_default()
                    );
                    if waited == descendant {
                        assert!(
                            libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGKILL,
                            "mode={mode} PID={descendant}: descendant was not killed by the owned group operation, status={status}"
                        );
                        descendant_reaped = true;
                    }
                }
                let mut ps = tokio::process::Command::new("/bin/ps");
                ps.args(["-e", "-o", "pid=,ppid=,pgid=,stat="]);
                let output = child_output(&mut ps, Duration::from_secs(2), 1024 * 1024, false)
                    .await
                    .expect("process snapshot");
                assert!(output.status.success());
                let text = String::from_utf8(output.stdout).expect("process snapshot text");
                let members: Vec<_> = text
                    .lines()
                    .filter(|line| {
                        line.split_whitespace()
                            .nth(2)
                            .and_then(|group| group.parse::<i32>().ok())
                            == Some(leader)
                    })
                    .collect();
                empty = if members.is_empty() { empty + 1 } else { 0 };
                if empty >= 2 {
                    #[cfg(target_os = "linux")]
                    assert!(
                        descendant_reaped,
                        "mode={mode} PID={descendant}: exact adopted descendant was not reaped"
                    );
                    break;
                }
                assert!(
                    tokio::time::Instant::now() < until,
                    "mode={mode} mapped errorKind={expected} leader={leader} descendant={descendant}; owned group outlived return; PID PPID PGID STAT={members:?}"
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
}

#[cfg(all(test, unix))]
#[path = "runtime_tests.rs"]
mod lifecycle_tests;
