//! The Dolby Vision levels pass: reads each DV title's selected video stream
//! once and records which display-metadata levels it carries
//! (`plurx_dv_levels_v1`), for the Playback info `In the file` row, and the
//! title's Level 5 active-area outcome (`dv_active_area`), the caption
//! placement hint of `docs/clients/DV-LEVEL5-CAPTION-HINT.md`.
//!
//! One FFmpeg stream copy feeds both: a tee writes the Annex B payload to
//! stdout and a `framecrc` listing of the same packets to descriptor 7. The
//! listing's sizes cut the payload into packets, which gives each RPU the
//! presentation time of the picture it belongs to.
//!
//! Each source generation has one durable job. Its claim owns the background
//! source budget until the stream copy and input bridge have both joined.
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

use crate::background_jobs::{claim_with_resolution, ActiveBackgroundJob};
use crate::fragment_index_cluster::{open_source_playback_fence, SourceFence};
use plurx_core::domain::MediaFile;
use plurx_core::error::StoreError;
use plurx_core::scan::dv_active_area::{self, Frame, Level5, StoredOutcome};
use plurx_core::scan::dv_levels::{AnnexBSplitter, DvLevelsAccumulator, DvLevelsRecord};
use plurx_core::store::background_jobs::{
    BackgroundJob, ClaimJob, JobKind, JobSettlement, JobState,
};
use tokio_util::sync::CancellationToken;

use super::ProbeDeps;
use crate::source_input::SourceInput;

use super::dv_title::{
    rpu_stream_index, selected_video_frame, source_read, SourceRead, TitleScanError,
};

/// The pass streams the whole selected video stream, so it gets the title
/// scanner's wall time.
const WALL_TIME: Duration = Duration::from_secs(6 * 60 * 60);
/// No RPU is larger; anything longer is a slice and is dropped as it streams.
const MAX_HELD_NAL: usize = 64 * 1024;
const READ_CHUNK: usize = 1 << 20;
/// The packet listing is held whole until the read ends: about 60 bytes a
/// picture, so this covers some two million pictures (six hours at 90 fps).
const MAX_LISTING_BYTES: u64 = 128 << 20;
/// A read that did not finish is retried after 15 min, doubling to a day.
const RETRY_FIRST: Duration = Duration::from_secs(15 * 60);
const RETRY_MAX: Duration = Duration::from_secs(24 * 60 * 60);
/// Inspect one source per maintenance tick, even when the whole library is blocked.
const PAGE: i64 = 1;

fn retry_delay(failed_attempts: i64) -> Duration {
    RETRY_FIRST
        .saturating_mul(1 << failed_attempts.clamp(0, 16))
        .min(RETRY_MAX)
}

pub(super) struct LevelsTask {
    pub(super) work: Pin<Box<dyn Future<Output = bool> + Send>>,
    cancel: CancellationToken,
    probe_pipeline: String,
    probe_after: Option<plurx_core::store::background_jobs::CandidateCursor>,
    /// The read's record feeds playback decisions (audio equivalence), so
    /// background title and F+ work may not take the lane from it.
    feeds_decisions: bool,
}

impl LevelsTask {
    /// Another read sharing this lane, its single background admission and
    /// its preemption by playback qualification and ordinary probes: the
    /// audio equivalence pass, whose record feeds playback decisions.
    pub(super) fn from_work(
        work: Pin<Box<dyn Future<Output = bool> + Send>>,
        cancel: CancellationToken,
        probe_pipeline: String,
    ) -> Self {
        Self {
            work,
            cancel,
            probe_pipeline,
            probe_after: None,
            feeds_decisions: true,
        }
    }

    /// Starts at most one read, after the title and F+ lanes found nothing to
    /// run. `after` walks the DV sources lacking a record across ticks.
    pub(super) async fn start(
        state: &ProbeDeps,
        after: &mut i64,
        boot: &str,
    ) -> Result<Option<Self>, StoreError> {
        if !state
            .jobs
            .execution_authority()
            .may_run_cluster_jobs()
            .await
        {
            return Ok(None);
        }
        let page = state.store.files_missing_dv_levels(*after, PAGE).await?;
        let Some(file) = page.into_iter().next() else {
            *after = 0;
            return Ok(None);
        };
        if !state
            .store
            .scans_behind_subtitles(&[file.id], &state.node_id, super::now_ms())
            .await?
            .is_empty()
        {
            *after = file.id;
            return Ok(None);
        }
        let Some(probe_pipeline) = plurx_core::scan::probe::pipeline_digest().await else {
            return Ok(None);
        };
        // The read is the title scan's kind of work (one software stream
        // copy, no GPU), so it takes the title scan's admission. Without it
        // the cursor stays put and the source is offered again next tick.
        let Some(admission) = state.transcode.admit_dv_title(false).await else {
            return Ok(None);
        };
        *after = file.id;
        // A voter with a missing or stale mount must leave the shared job
        // available to a peer that can read this generation.
        let Ok(source) = open_source_playback_fence(&file, None).await else {
            return Ok(None);
        };
        let Some(ffmpeg) = crate::ffmpeg::encoder_executable_path() else {
            return Ok(None);
        };
        let Some(job) = super::dv_levels_job(state.store.as_ref(), &file).await? else {
            return Ok(None);
        };
        let now = super::now_ms();
        if job.not_before_ms > now
            || job.state == JobState::Cancelling
            || job
                .token
                .as_ref()
                .is_some_and(|token| token.lease_expires_ms > now)
        {
            return Ok(None);
        }
        if state
            .store
            .claim_verdict(&job.id, JobKind::DvLevelsScan, &state.node_id, now)
            .await?
            .is_some_and(|verdict| verdict.block.is_some())
        {
            crate::background_jobs::want_reader(
                state.store.as_ref(),
                &state.node_id,
                std::slice::from_ref(&job.id),
            )
            .await;
            return Ok(None);
        }
        let Some((job, deadline)) = claim_with_resolution(
            state.store.as_ref(),
            &job,
            ClaimJob {
                job_id: job.id.clone(),
                expected_revision: job.revision,
                node_id: state.node_id.clone(),
                boot_id: boot.to_owned(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::DvLevelsScan,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            },
        )
        .await?
        else {
            return Ok(None);
        };
        let token = job
            .token
            .clone()
            .ok_or_else(|| StoreError::Task("claimed levels job has no token".into()))?;
        let active = ActiveBackgroundJob::start(
            Arc::clone(&state.store),
            state.jobs.execution_authority(),
            token,
            deadline,
            JobKind::DvLevelsScan,
        )
        .await?;
        let cancel = CancellationToken::new();
        let work = Box::pin(run(
            Arc::clone(&state.store),
            state.transcode.clone(),
            LevelsRead {
                file,
                source,
                ffmpeg,
            },
            Arc::new(admission),
            cancel.clone(),
            job,
            active,
        ));
        Ok(Some(Self {
            work,
            cancel,
            probe_pipeline,
            probe_after: None,
            feeds_decisions: false,
        }))
    }

    /// Whether background title and F+ starts must leave this read running.
    pub(super) fn feeds_decisions(&self) -> bool {
        self.feeds_decisions
    }

    /// An ordinary probe or loss of voter authority preempts a levels read.
    pub(super) async fn should_yield(&mut self, state: &ProbeDeps) -> Result<bool, StoreError> {
        if !state
            .jobs
            .execution_authority()
            .may_run_cluster_jobs()
            .await
        {
            return Ok(true);
        }
        super::title_work::probe_preempts(state, None, &self.probe_pipeline, &mut self.probe_after)
            .await
    }

    pub(super) async fn stop(mut self) -> bool {
        self.cancel.cancel();
        // Reap the child before releasing the lane, as the other lanes do.
        self.work.as_mut().await
    }
}

struct LevelsRead {
    file: MediaFile,
    source: SourceFence,
    ffmpeg: std::path::PathBuf,
}

/// What one finished read publishes: the levels record and the active-area
/// outcome, which always agree on whether the title was readable.
struct LevelsOutput {
    record: DvLevelsRecord,
    active_area: StoredOutcome,
}

impl LevelsOutput {
    fn unreadable(reason: String) -> Self {
        Self {
            record: DvLevelsRecord::unreadable(reason),
            active_area: StoredOutcome::unreadable(),
        }
    }
}

async fn run(
    store: Arc<dyn plurx_core::store::Store>,
    worker: Arc<dyn crate::fragment_admission::FragmentWorker + Send>,
    input: LevelsRead,
    admission: Arc<crate::fragment_admission::FragmentAdmission>,
    shutdown: CancellationToken,
    job: BackgroundJob,
    active: ActiveBackgroundJob,
) -> bool {
    let fence = active.fence();
    let cancel = fence.loss_token().child_token();
    let file = &input.file;
    let read = super::run_source_admitted_probe(
        worker.as_ref(),
        &admission,
        &cancel,
        &shutdown,
        None,
        &fence,
        || async {
            crate::fragment_index_cluster::inspect_source(file)
                .await
                .as_deref()
                == Ok(input.source.object_version())
        },
        read_levels(store.as_ref(), &input, fence.source_budget()),
    )
    .await;
    let now = super::now_ms();
    let outcome = match read {
        _ if cancel.is_cancelled() || shutdown.is_cancelled() => Err(JobSettlement::Yield {
            error_code: Some("levels_preempted".into()),
            checkpoint: None,
            not_before_ms: now,
        }),
        Ok(output) => Ok(output),
        Err(TitleScanError::SourceInterrupted(error)) => {
            tracing::debug!(file_id=file.id,%error,"DV levels source temporarily unavailable");
            Err(JobSettlement::Yield {
                error_code: Some("levels_source_interrupted".into()),
                checkpoint: None,
                not_before_ms: now
                    .saturating_add(retry_delay(job.failed_attempts).as_millis() as i64),
            })
        }
        Err(error) if job.failed_attempts + 1 >= job.attempt_limit => {
            Ok(LevelsOutput::unreadable(format!(
                "{} reads did not finish; last: {error}",
                job.failed_attempts + 1
            )))
        }
        Err(error) => {
            tracing::debug!(file_id=file.id,%error,"DV levels read deferred");
            Err(JobSettlement::Retry {
                error_code: "levels_read_failed".into(),
                not_before_ms: now
                    .saturating_add(retry_delay(job.failed_attempts).as_millis() as i64),
            })
        }
    };
    let settlement = match outcome {
        Ok(output) => match fence
            .publish_dv_levels(&output.record, &output.active_area)
            .await
        {
            Ok(true) => None,
            Ok(false) => Some(JobSettlement::Stop {
                error_code: "levels_source_changed".into(),
            }),
            Err(error) => {
                tracing::warn!(file_id=file.id,%error,"DV levels publication unavailable");
                None
            }
        },
        Err(settlement) => Some(settlement),
    };
    if let Some(settlement) = settlement {
        if let Err(error) = fence.settle(settlement).await {
            tracing::warn!(file_id=file.id,%error,"DV levels settlement unavailable");
        }
    }
    active.finish().await;
    drop(admission);
    true
}

#[cfg(unix)]
async fn read_levels(
    store: &dyn plurx_core::store::Store,
    input: &LevelsRead,
    budget: Arc<crate::background_jobs::SourceReadBudget>,
) -> Result<LevelsOutput, TitleScanError> {
    use crate::producer_spawn::{ChildStdio, ChildStdios, Descriptors};

    let LevelsRead {
        file,
        source,
        ffmpeg,
    } = input;
    let document = store
        .get_file_probe_json(file.id)
        .await
        .map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?
        .ok_or_else(|| TitleScanError::SourceInterrupted("probe document withdrawn".into()))?;
    let document: serde_json::Value =
        serde_json::from_str(&document).map_err(|error| error.to_string())?;
    let index = rpu_stream_index(&document).ok_or("unknown selected video stream")?;
    // Neither decides whether the levels can be read: without them the
    // levels are still recorded and only the active area is refused.
    let geometry = selected_video_frame(&document)
        .ok_or("unknown selected video size")
        .and_then(|frame| Ok((frame, format_origin_us(&document)?)));
    let (reader, writer) =
        std::io::pipe().map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?;
    let writer: std::fs::File = std::os::fd::OwnedFd::from(writer).into();
    let (listing_reader, listing_writer) =
        std::io::pipe().map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?;
    let listing_writer: std::fs::File = std::os::fd::OwnedFd::from(listing_writer).into();
    let mut command = tokio::process::Command::new(ffmpeg);
    let manifest = Descriptors::from_files(None, None, None, false)
        .with_metadata_listing(&listing_writer)
        .prepare(
            &mut command,
            ChildStdios {
                stdin: ChildStdio::Null,
                stdout: ChildStdio::File(&writer),
                stderr: ChildStdio::Piped,
            },
        )
        .map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?;
    let input = SourceInput::open_background_held(
        crate::fragment_index_cluster::SourceFence::clone_held(
            &source.handle,
            source.object_version(),
        )
        .map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?,
        crate::source_input::file_range::file_content_type(&file.path),
        budget,
    )
    .await
    .map_err(TitleScanError::SourceInterrupted)?;
    command.args(stream_copy_args(input.url(), index));
    // Both readers drain their pipes while the child runs, so neither output
    // can stall the other; each sees EOF once the child has exited and the
    // parent's write end is dropped.
    let folding = tokio::task::spawn_blocking(move || fold(reader));
    let listing = tokio::task::spawn_blocking(move || read_listing(listing_reader));
    let output = plurx_core::process::bounded::output_command_bundle_env_to_file(
        &mut command,
        WALL_TIME,
        64 * 1024,
        // Stdout is a pipe, which no file-size limit applies to; ffmpeg
        // writes no regular file here, so any such write is refused early.
        64 * 1024,
        plurx_core::process::ChildWork::background("Dolby Vision metadata levels read"),
        &[],
        writer,
        Some(manifest),
    );
    let output = plurx_core::process::source_lifetime::mediated(output).await;
    drop(command);
    // The child has exited (or never ran): the last write end of the listing.
    drop(listing_writer);
    let read = source_read(Some(&input));
    let closed = input.close_and_wait().await;
    let folded = folding
        .await
        .map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?
        .map_err(TitleScanError::SourceInterrupted)?;
    // The listing's own refusal (over its bound, not text) is judged only
    // once the read and the source are known good: then rereading the same
    // bytes with the same FFmpeg refuses the same way, so it refuses the
    // active area.
    let listing = listing
        .await
        .map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?;
    closed.map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?;
    verdict(output, read)?;
    if !source.unchanged().await || source.reopen(file).await.is_err() {
        return Err(TitleScanError::SourceInterrupted(
            "source changed during the DV levels read".into(),
        ));
    }
    // A clean read to the end with no display metadata is itself a verdict.
    let record = folded.accumulator.finish();
    let active_area = active_area(
        file.id,
        &record,
        listing,
        &folded.rpus,
        folded.total,
        geometry,
    );
    Ok(LevelsOutput {
        record,
        active_area,
    })
}

/// The selected video stream as an Annex B elementary stream on stdout, and
/// a `framecrc` listing of the same packets on descriptor 7: a stream copy,
/// so no picture is decoded. The bitstream filter runs before the tee, so
/// each listed size is the bytes that packet occupies on stdout.
fn stream_copy_args(input: &str, index: u8) -> Vec<String> {
    [
        "-nostdin",
        "-v",
        "error",
        // Raw source PTS: without it FFmpeg rebases on the start of the
        // streams it maps, which for MPEG-TS is this video stream alone and
        // not the container start the source timeline counts from.
        "-copyts",
        "-i",
        input,
        "-map",
        &format!("0:{index}"),
        "-c:v",
        "copy",
        "-bsf:v",
        "hevc_mp4toannexb",
        "-f",
        "tee",
        "[f=hevc]pipe:1|[f=framecrc]pipe:7",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// The stdout payload, folded as it arrives.
struct Folded {
    accumulator: DvLevelsAccumulator,
    /// Each RPU's stream offset and Level 5 reading, in stream order.
    rpus: Vec<(u64, Level5)>,
    /// Bytes the payload carried.
    total: u64,
}

/// Every RPU in the stream, folded into the levels as it arrives and read
/// for Level 5 at its stream offset.
fn fold(mut reader: impl std::io::Read) -> Result<Folded, String> {
    let mut splitter = AnnexBSplitter::default();
    let mut accumulator = DvLevelsAccumulator::default();
    let mut rpus = Vec::new();
    let mut total = 0u64;
    let mut observe = |nal: &[u8], offset: u64| {
        accumulator.observe_nal(nal);
        if nal.first().is_some_and(|header| (header >> 1) & 0x3f == 62) {
            rpus.push((offset, dv_active_area::read_level5(nal)));
        }
    };
    let mut buffer = vec![0; READ_CHUNK];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                total += read as u64;
                splitter.push_at(&buffer[..read], MAX_HELD_NAL, &mut observe);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    splitter.finish_at(&mut observe);
    Ok(Folded {
        accumulator,
        rpus,
        total,
    })
}

/// The whole `framecrc` listing, refused past [`MAX_LISTING_BYTES`]. The
/// pipe is drained to its end either way, so an oversized listing never
/// fails the stream copy (and with it the levels) on a closed descriptor.
fn read_listing(reader: impl std::io::Read) -> Result<String, String> {
    use std::io::Read as _;
    let mut reader = reader;
    let mut listing = Vec::new();
    (&mut reader)
        .take(MAX_LISTING_BYTES + 1)
        .read_to_end(&mut listing)
        .map_err(|error| error.to_string())?;
    if listing.len() as u64 > MAX_LISTING_BYTES {
        drop(listing);
        std::io::copy(&mut reader, &mut std::io::sink()).map_err(|error| error.to_string())?;
        return Err("the packet listing exceeds its bound".into());
    }
    String::from_utf8(listing).map_err(|_| "the packet listing is not text".into())
}

/// The container's format start time in microseconds, from the probe
/// document's `format.start_time` (six decimals, as FFmpeg prints it).
fn format_origin_us(document: &serde_json::Value) -> Result<i64, &'static str> {
    const UNKNOWN: &str = "unknown container start time";
    let raw = document["format"]["start_time"].as_str().ok_or(UNKNOWN)?;
    let (negative, raw) = raw
        .strip_prefix('-')
        .map_or((false, raw), |raw| (true, raw));
    let (seconds, fraction) = raw.split_once('.').unwrap_or((raw, ""));
    if seconds.is_empty()
        || seconds.len() > 9
        || fraction.len() > 6
        || !seconds
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(UNKNOWN);
    }
    let fraction = format!("{fraction:0<6}");
    let micros = seconds.parse::<i64>().map_err(|_| UNKNOWN)? * 1_000_000
        + fraction.parse::<i64>().map_err(|_| UNKNOWN)?;
    Ok(if negative { -micros } else { micros })
}

/// The active-area outcome of a read whose levels are `record`. An
/// unreadable record has none to report. Otherwise a listing that does not
/// cover the payload exactly, timing the timeline cannot order, or an
/// unknown frame size or origin refuses the active area as a whole: a
/// partial timeline is never stored, and the levels stand.
fn active_area(
    file_id: i64,
    record: &DvLevelsRecord,
    listing: Result<String, String>,
    rpus: &[(u64, Level5)],
    total: u64,
    geometry: Result<(Frame, i64), &'static str>,
) -> StoredOutcome {
    if matches!(record, DvLevelsRecord::Unreadable { .. }) {
        return StoredOutcome::unreadable();
    }
    timeline(listing, rpus, total, geometry).unwrap_or_else(|reason| {
        tracing::warn!(file_id, %reason, "DV active area refused; the levels stand");
        StoredOutcome::refused()
    })
}

/// The stored outcome of a timeline built from the listing, or why none can be.
fn timeline(
    listing: Result<String, String>,
    rpus: &[(u64, Level5)],
    total: u64,
    geometry: Result<(Frame, i64), &'static str>,
) -> Result<StoredOutcome, String> {
    let (frame, origin_us) = geometry?;
    let listing = dv_active_area::parse_listing(&listing?)?;
    let pictures = dv_active_area::assign(&listing, rpus, total)?;
    let outcome = dv_active_area::build(frame, listing.time_base, origin_us, &pictures)
        .map_err(|error| format!("timeline {error:?}"))?;
    Ok(StoredOutcome::of(&outcome))
}

/// A failed source read outranks the stream copy's own exit, as it does for
/// the title scan: levels folded from truncated input are never recorded.
#[cfg(unix)]
fn verdict(
    output: std::io::Result<plurx_core::process::bounded::Output>,
    read: SourceRead,
) -> Result<(), TitleScanError> {
    match (read, output) {
        (SourceRead::StorageFailed, _) => Err(TitleScanError::SourceReadFailed(
            "source storage read failed during the DV levels read".into(),
        )),
        (SourceRead::Interrupted, _) => Err(TitleScanError::SourceInterrupted(
            "source service interrupted the DV levels read".into(),
        )),
        (SourceRead::Clean, Ok(output)) if output.status.success() => Ok(()),
        (SourceRead::Clean, Ok(output)) => {
            let tail = super::dv_title::stderr_tail(&output.stderr);
            Err(TitleScanError::Failed(if tail.is_empty() {
                format!("the video stream copy failed ({})", output.status)
            } else {
                format!(
                    "the video stream copy failed ({}; stderr: {tail})",
                    output.status
                )
            }))
        }
        (SourceRead::Clean, Err(error)) => Err(TitleScanError::SourceInterrupted(format!(
            "the video stream copy did not run: {error}"
        ))),
    }
}

#[cfg(not(unix))]
async fn read_levels(
    _: &dyn plurx_core::store::Store,
    _: &LevelsRead,
    _: Arc<crate::background_jobs::SourceReadBudget>,
) -> Result<LevelsOutput, TitleScanError> {
    Err(TitleScanError::SourceInterrupted(
        "the DV levels read needs a Unix descriptor handoff".into(),
    ))
}

/// The levels read is processing work like its title-scan sibling: the
/// lane holds the title scan's admission from start until the read is
/// reaped, a source is not taken while no admission is free, and the
/// slot comes back once the read settles.
#[cfg(feature = "test-support")]
pub async fn the_levels_read_is_admitted_and_releases_its_admission<A>(
    app: impl FnOnce(&std::path::Path, Arc<dyn plurx_core::store::Store>, &str) -> (super::ProbeDeps, A),
) {
    use plurx_core::domain::{
        DolbyVisionFacts, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult,
    };
    use plurx_core::store::{SqliteStore, Store};

    plurx_core::testfixtures::require_ffmpeg();
    let dir = super::daemon_tests::test_tempdir().expect("scratch");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "1")
        .await
        .expect("budget");
    let (state, _app) = app(dir.path(), Arc::clone(&store), "levels-node");
    let library = store
        .create_library(&NewLibrary {
            name: "levels".into(),
            kind: LibraryKind::Movies,
            paths: vec![dir.path().into()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "levels".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let path = dir.path().join("levels.mp4");
    tokio::fs::write(
        &path,
        include_bytes!("../../../plurx-core/tests/fixtures/dv-runtime/authored.mp4"),
    )
    .await
    .expect("source");
    let metadata = tokio::fs::metadata(&path).await.expect("metadata");
    let mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix mtime")
        .as_secs() as i64;
    store
        .upsert_file(
            item,
            path.to_str().expect("path"),
            metadata.len() as i64,
            mtime,
            &ProbeResult {
                video_codec: Some("hevc".into()),
                hdr: Some("dolby_vision".into()),
                dolby_vision: DolbyVisionFacts {
                    profile: Some(8),
                    level: Some(6),
                    bl_compat_id: Some(1),
                    rpu_present: Some(true),
                    el_present: Some(false),
                    in_band_only: false,
                },
                raw_json: Some(
                    r#"{"streams":[{"index":0,"codec_type":"video","width":64,"height":64}],"format":{"start_time":"2.002000"}}"#
                        .into(),
                ),
                ..Default::default()
            },
        )
        .await
        .expect("DV source");
    let boot = uuid::Uuid::new_v4().to_string();

    // Another owner holds the one software slot: no read starts and the
    // source stays next in line.
    let other = state
        .transcode
        .admit_dv_title(false)
        .await
        .expect("the competing title admission");
    let mut after = 0;
    assert!(LevelsTask::start(&state, &mut after, &boot)
        .await
        .expect("start")
        .is_none());
    assert_eq!(after, 0, "an unadmitted read does not pass its source");
    drop(other);
    assert_eq!(state.transcode.admissions().software_in_use(), 0);

    let elsewhere = dir.path().join("offline.mp4");
    tokio::fs::rename(&path, &elsewhere)
        .await
        .expect("hide local source");
    assert!(LevelsTask::start(&state, &mut after, &boot)
        .await
        .expect("missing local source")
        .is_none());
    assert!(after > 0);
    let key = plurx_core::scan::dv_levels::job_key(after, metadata.len() as i64, mtime);
    assert!(store
        .active_dv_levels_job(&key)
        .await
        .expect("job lookup")
        .is_none());
    assert_eq!(state.transcode.admissions().software_in_use(), 0);
    tokio::fs::rename(&elsewhere, &path)
        .await
        .expect("restore local source");
    after = 0;

    let task = LevelsTask::start(&state, &mut after, &boot)
        .await
        .expect("start")
        .expect("an admitted levels read");
    assert_eq!(
        state.transcode.admissions().software_in_use(),
        1,
        "the read holds the title scan's one software thread"
    );
    assert!(
        state.transcode.admit_fragment(1).await.is_none(),
        "the read owns the lane while it runs"
    );
    assert!(store
        .source_io_holders(super::now_ms())
        .await
        .expect("source holders")
        .iter()
        .any(|held| held.kind == "dv_levels_scan"
            && held.active_occupancy
            && held.priority == "maintenance"));
    assert!(task.work.await, "the lane's work settles");
    let document = store
        .get_file_probe_json(after)
        .await
        .expect("stored document")
        .expect("document");
    assert!(
        matches!(DvLevelsRecord::from_probe_json(&document),Some(DvLevelsRecord::Recorded{rpus,..}) if rpus>0),
        "real budgeted stream produced its RPU record"
    );
    let area = store
        .dv_active_area(after)
        .await
        .expect("active-area lookup")
        .expect("the read records an active-area outcome");
    assert!(
        matches!(
            area.outcome,
            plurx_core::scan::dv_active_area::StoredKind::Timeline
                | plurx_core::scan::dv_active_area::StoredKind::NoActiveArea
        ),
        "a complete probe document gets a real outcome, not a refusal: {area:?}"
    );

    assert_eq!(state.transcode.admissions().software_in_use(), 0);
    assert!(
        state.transcode.admit_fragment(1).await.is_some(),
        "ordinary admission after the read is reaped and released"
    );
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use plurx_core::scan::dv_active_area::StoredKind;
    use std::io::Read as _;

    /// The pass's own command line and descriptors, run by the real FFmpeg
    /// over `source`'s stream `index`: the folded payload and the listing.
    fn stream_copy(source: &str, index: u8) -> (Folded, String) {
        use crate::producer_spawn::{ArgumentProfile, ChildStdio, ChildStdios, Descriptors};

        let (reader, writer) = std::io::pipe().expect("payload pipe");
        let writer: std::fs::File = std::os::fd::OwnedFd::from(writer).into();
        let (listing_reader, listing_writer) = std::io::pipe().expect("listing pipe");
        let listing_writer: std::fs::File = std::os::fd::OwnedFd::from(listing_writer).into();
        let mut command = std::process::Command::new(crate::ffmpeg::ffmpeg_bin());
        command.args(stream_copy_args(source, index));
        Descriptors::from_files(None, None, None, false)
            .with_metadata_listing(&listing_writer)
            .prepare_std_with_profile(
                &mut command,
                ChildStdios {
                    stdin: ChildStdio::Null,
                    stdout: ChildStdio::File(&writer),
                    stderr: ChildStdio::Null,
                },
                ArgumentProfile::Default,
            )
            .expect("descriptors");
        let mut child = command.spawn().expect("ffmpeg");
        drop(command);
        drop((writer, listing_writer));
        let listing = std::thread::spawn(move || read_listing(listing_reader));
        let folded = fold(reader).expect("fold");
        let listing = listing.join().expect("listing reader").expect("listing");
        assert!(child.wait().expect("ffmpeg exits").success());
        (folded, listing)
    }

    const DV_FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../plurx-core/tests/fixtures/dv-runtime/authored.mp4"
    );

    /// The audio equivalence read, built through `from_work`, holds the lane
    /// against background title and F+ starts.
    #[test]
    fn the_equivalence_read_feeds_decisions() {
        let read = LevelsTask::from_work(
            Box::pin(async { true }),
            CancellationToken::new(),
            String::new(),
        );
        assert!(read.feeds_decisions());
    }

    /// The pass's own command line, run by the real FFmpeg over a Profile 8
    /// fixture, folds to the levels its RPUs carry, and its packet listing
    /// covers the payload exactly and yields an active-area outcome.
    #[test]
    fn the_stream_copy_of_a_dolby_vision_file_records_its_levels() {
        plurx_core::testfixtures::require_ffmpeg();
        let (folded, listing) = stream_copy(DV_FIXTURE, 0);

        let parsed = dv_active_area::parse_listing(&listing).expect("listing parses");
        assert!(!parsed.packets.is_empty());
        assert_eq!(
            parsed.packets.iter().map(|packet| packet.size).sum::<u64>(),
            folded.total,
            "the listed sizes cover the Annex B payload"
        );
        let rpus = folded.rpus.len() as u64;
        let record = folded.accumulator.finish();
        let DvLevelsRecord::Recorded {
            levels,
            rpus: recorded_rpus,
            unparsed,
            ..
        } = &record
        else {
            panic!("a Dolby Vision fixture records levels");
        };
        assert!(
            *recorded_rpus > 0 && *unparsed == 0,
            "{recorded_rpus} RPUs, {unparsed} unparsed"
        );
        assert_eq!(rpus, *recorded_rpus, "every RPU is read for Level 5");
        assert!(levels.contains(&1), "{levels:?}");
        let outcome = active_area(
            0,
            &record,
            Ok(listing),
            &folded.rpus,
            folded.total,
            Ok((
                Frame {
                    width: 1920,
                    height: 1080,
                },
                0,
            )),
        );
        assert!(outcome.well_formed(), "{outcome:?}");
        assert!(
            matches!(
                outcome.outcome,
                StoredKind::Timeline | StoredKind::NoActiveArea
            ),
            "{outcome:?}"
        );
    }

    /// The selected video stream of `source` as the Annex B bytes the pass's
    /// stdout carries.
    fn annex_b(source: &std::path::Path) -> Vec<u8> {
        let out = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
            .args(["-nostdin", "-v", "error", "-copyts", "-i"])
            .arg(source)
            .args([
                "-map",
                "0:v:0",
                "-c:v",
                "copy",
                "-bsf:v",
                "hevc_mp4toannexb",
            ])
            .args(["-f", "hevc", "pipe:1"])
            .output()
            .expect("ffmpeg");
        assert!(out.status.success());
        out.stdout
    }

    /// The levels record is the one the levels pass recorded before it read
    /// Level 5: folding with offsets observes exactly the NALs it did.
    #[test]
    fn the_levels_record_is_unchanged_by_the_active_area_read() {
        plurx_core::testfixtures::require_ffmpeg();
        let payload = annex_b(std::path::Path::new(DV_FIXTURE));
        let mut splitter = AnnexBSplitter::default();
        let mut before = DvLevelsAccumulator::default();
        splitter.push(&payload, MAX_HELD_NAL, &mut |nal| before.observe_nal(nal));
        splitter.finish(&mut |nal| before.observe_nal(nal));
        let folded = fold(&payload[..]).expect("fold");
        assert_eq!(folded.total, payload.len() as u64);
        assert_eq!(folded.accumulator.finish(), before.finish());
    }

    /// A real encoder's B-frames, coded 1080 lines in 1088 with a conformance
    /// window: an RPU after each packet, in decode order, carries a distinct
    /// Level 5, and after the pass orders pictures by PTS each picture still
    /// has its own, as fractions of the displayed 1080 lines.
    #[test]
    fn reordered_pictures_keep_their_own_level5_on_the_displayed_raster() {
        use dolby_vision::rpu::dovi_rpu::DoviRpu;
        use dolby_vision::rpu::extension_metadata::blocks::{
            ExtMetadataBlock, ExtMetadataBlockLevel5,
        };
        use plurx_core::scan::dv_active_area::{Area, Outcome, Packet};

        plurx_core::testfixtures::require_ffmpeg();
        let dir = tempfile::tempdir().expect("scratch");
        let coded = dir.path().join("reordered.mkv");
        let made = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
            .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg("testsrc2=s=1920x1080:r=24000/1001:d=1")
            .args(["-c:v", "libx265", "-x265-params"])
            .arg("bframes=3:b-adapt=0:min-cu-size=16:keyint=24:scenecut=0:log-level=error")
            .arg(&coded)
            .status()
            .expect("ffmpeg");
        assert!(made.success(), "the test FFmpeg encodes HEVC with libx265");
        let probe = std::process::Command::new(crate::ffmpeg::ffprobe_bin())
            .args(["-v", "error", "-of", "json", "-select_streams", "v:0"])
            .args(["-show_entries", "stream=width,height,coded_height"])
            .arg(&coded)
            .output()
            .expect("ffprobe");
        let probe: serde_json::Value = serde_json::from_slice(&probe.stdout).expect("probe");
        let stream = &probe["streams"][0];
        assert_eq!(
            (&stream["width"], &stream["height"], &stream["coded_height"]),
            (&1920.into(), &1080.into(), &1088.into()),
            "coded in 1088 lines, displayed in 1080"
        );
        let frame = Frame {
            width: 1920,
            height: 1080,
        };

        let (_, listing) = stream_copy(coded.to_str().expect("path"), 0);
        let listing = dv_active_area::parse_listing(&listing).expect("listing");
        assert!(
            listing
                .packets
                .windows(2)
                .any(|pair| pair[1].pts < pair[0].pts),
            "the encoder reordered pictures"
        );
        let payload = annex_b(&coded);
        let template = DoviRpu::parse_unspec62_nalu(include_bytes!(
            "../../../plurx-core/tests/fixtures/dv-runtime/p8-piecewise.nal"
        ))
        .expect("RPU fixture");
        let rows = |index: usize| 8 * (index as u16 + 1);
        // Each packet's bytes, then its RPU, as a Dolby Vision stream carries it.
        let mut injected = Vec::new();
        let mut packets = Vec::new();
        let mut at = 0usize;
        for (index, packet) in listing.packets.iter().enumerate() {
            let size = usize::try_from(packet.size).expect("size");
            injected.extend_from_slice(&payload[at..at + size]);
            at += size;
            let mut rpu = template.clone();
            let dm = rpu.vdr_dm_data.as_mut().expect("display metadata");
            dm.remove_metadata_level(5);
            dm.add_metadata_block(ExtMetadataBlock::Level5(
                ExtMetadataBlockLevel5::from_offsets(0, 0, rows(index), rows(index)),
            ))
            .expect("level 5");
            rpu.modified = true;
            let nal = rpu.write_hevc_unspec62_nalu().expect("RPU");
            injected.extend_from_slice(&[0, 0, 0, 1]);
            injected.extend_from_slice(&nal);
            packets.push(Packet {
                size: packet.size + 4 + nal.len() as u64,
                ..*packet
            });
        }
        assert_eq!(at, payload.len(), "the listing covers the payload");
        let listing = dv_active_area::Listing {
            time_base: listing.time_base,
            packets,
        };

        let folded = fold(&injected[..]).expect("fold");
        assert_eq!(folded.rpus.len(), listing.packets.len());
        let pictures =
            dv_active_area::assign(&listing, &folded.rpus, folded.total).expect("assigned");
        let Outcome::Timeline(timeline) =
            dv_active_area::build(frame, listing.time_base, 0, &pictures).expect("built")
        else {
            panic!("a timeline");
        };
        assert_eq!(timeline.runs.len(), listing.packets.len(), "all distinct");
        for (index, packet) in listing.packets.iter().enumerate() {
            let run = timeline
                .runs
                .iter()
                .find(|run| run.start == packet.pts)
                .expect("a run starts at each picture");
            let fraction = ((u32::from(rows(index)) * 10_000 + 1080 / 2) / 1080) as u16;
            assert_eq!(
                run.area,
                Some(Area {
                    top: fraction,
                    bottom: fraction,
                    left: 0,
                    right: 0,
                }),
                "decode-order picture {index} at PTS {}",
                packet.pts
            );
        }
    }

    /// A listing that does not cover the payload, an unknown frame size or
    /// origin, and a refused listing refuse the active area but keep the
    /// levels; an unreadable record has an unreadable outcome regardless.
    #[test]
    fn a_listing_that_misses_payload_bytes_refuses_the_active_area() {
        let record = DvLevelsRecord::Recorded {
            schema: plurx_core::scan::dv_levels::SCHEMA,
            levels: vec![1],
            untyped: vec![],
            cm_v40: false,
            rpus: 1,
            unparsed: 0,
            parser: plurx_core::scan::dv_levels::PARSER,
        };
        let listing = || Ok("#tb 0: 1/24000\n0, 0, 0, 1001, 100, 0x1\n".to_owned());
        let geometry = Ok((
            Frame {
                width: 1920,
                height: 1080,
            },
            0,
        ));
        let outcome = |listing, total, geometry| {
            active_area(0, &record, listing, &[], total, geometry).outcome
        };
        assert_eq!(outcome(listing(), 101, geometry), StoredKind::Refused);
        assert_eq!(outcome(listing(), 100, geometry), StoredKind::NoActiveArea);
        assert_eq!(
            outcome(listing(), 100, Err("unknown container start time")),
            StoredKind::Refused
        );
        assert_eq!(
            outcome(
                Err("the packet listing exceeds its bound".into()),
                100,
                geometry
            ),
            StoredKind::Refused
        );
        let unreadable = DvLevelsRecord::unreadable("no RPU");
        assert_eq!(
            active_area(0, &unreadable, Err(String::new()), &[], 0, Err("none")),
            StoredOutcome::unreadable()
        );
    }

    /// An oversized listing is drained to its end, so the writer never sees
    /// a closed pipe, and then refused.
    #[test]
    fn an_oversized_listing_is_drained_and_refused() {
        let mut oversized = std::io::repeat(b'x').take(MAX_LISTING_BYTES + 4096);
        let refused = read_listing(&mut oversized);
        assert_eq!(
            refused,
            Err("the packet listing exceeds its bound".to_owned())
        );
        assert_eq!(oversized.limit(), 0, "drained to the end");
    }

    #[test]
    fn the_origin_is_the_container_start_in_microseconds() {
        let origin = |start: serde_json::Value| {
            format_origin_us(&serde_json::json!({"format": {"start_time": start}}))
        };
        assert_eq!(origin("11.376778".into()), Ok(11_376_778));
        assert_eq!(origin("-1.5".into()), Ok(-1_500_000));
        assert_eq!(origin("0".into()), Ok(0));
        for bad in ["", "1.2345678", "1e3", "N/A", "-", ".5"] {
            assert!(origin(bad.into()).is_err(), "{bad}");
        }
        assert!(origin(serde_json::Value::Null).is_err());
    }

    /// The runs are on the source timeline whatever the container: remuxed
    /// with audio leading a delayed video, as MKV (format start 0) and as
    /// MPEG-TS (nonzero format start), the first listed picture minus the
    /// origin is the video's own start on the container clock, and the last
    /// listed picture ends where the video does.
    #[test]
    fn runs_count_from_the_container_start_not_the_mapped_stream() {
        plurx_core::testfixtures::require_ffmpeg();
        let dir = tempfile::tempdir().expect("scratch");
        for (name, extra) in [
            ("delayed.mkv", &[][..]),
            ("delayed.ts", &["-output_ts_offset", "10"][..]),
        ] {
            let path = dir.path().join(name);
            let made = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
                .args(["-nostdin", "-v", "error", "-y", "-itsoffset", "0.5", "-i"])
                .arg(DV_FIXTURE)
                .args([
                    "-f", "lavfi", "-i", "sine=d=3", "-map", "0:v:0", "-map", "1:a:0",
                ])
                .args(["-c:v", "copy", "-c:a", "aac"])
                .args(extra)
                .arg(&path)
                .status()
                .expect("ffmpeg");
            assert!(made.success(), "{name}");
            let probe = std::process::Command::new(crate::ffmpeg::ffprobe_bin())
                .args([
                    "-v",
                    "error",
                    "-of",
                    "json",
                    "-show_format",
                    "-show_streams",
                ])
                .args([
                    "-show_entries",
                    "format=start_time:stream=codec_type,start_time",
                ])
                .arg(&path)
                .output()
                .expect("ffprobe");
            let probe: serde_json::Value =
                serde_json::from_slice(&probe.stdout).expect("probe JSON");
            let origin_us = format_origin_us(&probe).expect("container start");
            let video = probe["streams"]
                .as_array()
                .expect("streams")
                .iter()
                .find(|stream| stream["codec_type"] == "video")
                .expect("video");
            let video_start_us =
                format_origin_us(&serde_json::json!({"format": video})).expect("video start");
            assert!(
                video_start_us - origin_us >= 400_000,
                "{name}: audio leads the video ({video_start_us} vs {origin_us})"
            );
            let (_, listing) = stream_copy(path.to_str().expect("path"), 0);
            let listing = dv_active_area::parse_listing(&listing).expect("listing");
            let tb = listing.time_base;
            let us = |ticks: i64| {
                i64::try_from(
                    i128::from(ticks) * 1_000_000 * i128::from(tb.num) / i128::from(tb.den),
                )
                .expect("microseconds")
            };
            let first = listing
                .packets
                .iter()
                .map(|p| p.pts)
                .min()
                .expect("pictures");
            let last = listing
                .packets
                .iter()
                .max_by_key(|p| p.pts)
                .map(|p| p.pts + p.duration)
                .expect("pictures");
            // FFmpeg prints start times to the microsecond; allow one tick.
            let tick = us(1).max(1);
            assert!(
                (us(first) - origin_us - (video_start_us - origin_us)).abs() <= tick,
                "{name}: first run at {} us on the source timeline, video starts at {} us",
                us(first) - origin_us,
                video_start_us - origin_us
            );
            let direct = dv_active_area::parse_listing(&{
                let out = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
                    .args(["-nostdin", "-v", "error", "-copyts", "-i"])
                    .arg(DV_FIXTURE)
                    .args(["-map", "0:v:0", "-c", "copy", "-f", "framecrc", "-"])
                    .output()
                    .expect("ffmpeg");
                String::from_utf8(out.stdout).expect("listing")
            })
            .expect("fixture listing");
            let fixture_span = |listing: &dv_active_area::Listing| {
                let first = listing.packets.iter().map(|p| p.pts).min().expect("pts");
                let end = listing
                    .packets
                    .iter()
                    .map(|p| p.pts + p.duration)
                    .max()
                    .expect("end");
                i128::from(end - first) * 1_000_000 * i128::from(listing.time_base.num)
                    / i128::from(listing.time_base.den)
            };
            assert!(
                (i128::from(us(last) - us(first)) - fixture_span(&direct)).abs()
                    <= i128::from(2 * tick),
                "{name}: the last run ends where the video does"
            );
        }
    }

    /// One captioned Dolby Vision title, as `container` muxes it with its
    /// clock starting at 10 s: AAC audio from the container start, the video
    /// 0.5 s later and the authored PGS track's first display set 1 s after
    /// the start (audio leads a delayed video, the §4.3 hazard).
    fn captioned(dir: &std::path::Path, container: &str) -> std::path::PathBuf {
        let pgs = dir.join("authored.sup");
        std::fs::write(
            &pgs,
            include_bytes!("../../../../fuzz/corpus/inspect_sup/mkpgs-1920x1080.sup"),
        )
        .expect("PGS input");
        let path = dir.join(format!("captioned.{container}"));
        let mut command = std::process::Command::new(crate::ffmpeg::ffmpeg_bin());
        command
            .args([
                "-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", "sine=d=3",
            ])
            .args(["-itsoffset", "0.5", "-i"])
            .arg(DV_FIXTURE)
            .args(["-itsoffset", "1", "-f", "sup", "-i"])
            .arg(&pgs)
            .args(["-map", "1:v:0", "-map", "0:a:0", "-map", "2:s:0"])
            .args(["-c:v", "copy", "-c:a", "aac", "-c:s", "copy"])
            .args(["-output_ts_offset", "10"]);
        if container == "m2ts" {
            // Blu-ray MPEG-TS: the mode whose PMT names the PGS stream type.
            command.args(["-mpegts_m2ts_mode", "1", "-f", "mpegts"]);
        }
        let made = command.arg(&path).status().expect("ffmpeg");
        assert!(made.success(), "{container}: the captioned fixture muxes");
        path
    }

    /// `(ticks, time base)` of one stream's packets, as FFprobe reads the
    /// container clock: `pts`, or `dts` with `dts`.
    fn packet_clock(path: &std::path::Path, stream: &str, field: &str) -> (Vec<i64>, (u32, u32)) {
        let probe = std::process::Command::new(crate::ffmpeg::ffprobe_bin())
            .args(["-v", "error", "-of", "json", "-select_streams", stream])
            .args(["-show_entries", &format!("stream=time_base:packet={field}")])
            .arg(path)
            .output()
            .expect("ffprobe");
        let probe: serde_json::Value = serde_json::from_slice(&probe.stdout).expect("probe");
        let (num, den) = probe["streams"][0]["time_base"]
            .as_str()
            .and_then(|tb| tb.split_once('/'))
            .expect("time base");
        let ticks = probe["packets"]
            .as_array()
            .expect("packets")
            .iter()
            .filter_map(|packet| packet[field].as_i64())
            .collect();
        (
            ticks,
            (num.parse().expect("num"), den.parse().expect("den")),
        )
    }

    /// §4.3 and §7 S2, end to end on a nonzero container origin, for MKV and
    /// for Blu-ray MPEG-TS. The served first and last runs, built by this
    /// pass's own stream copy, fold and timeline and converted by `serve`,
    /// sit on the source timeline (container clock minus format start), and:
    ///
    /// - a copy session started at zero, whose `media_origin_ms` is
    ///   `copyrange::project_media_origin_ms` of its first video decode time
    ///   and the container's format start (the census inputs, read here by
    ///   FFprobe from the same file), places the first run at the first
    ///   picture's presentation offset and the last run's end at the
    ///   video's span;
    /// - a transcode started at zero takes `media_origin_ms` from
    ///   `transcode::MediaOrigin`, exactly 0, so its item
    ///   time is the source timeline itself;
    /// - the PGS track's cues are on that same timeline: on MKV, the
    ///   `pgs-v1` cues the overlay producer's own preparation
    ///   (`pgs_overlay::prepare_stage`: demux, normalize, compile) writes;
    ///   on MPEG-TS, the PGS packets' container clock only.
    ///
    /// The MPEG-TS overlay is not asserted because it disagrees today: its
    /// demux (`-c:s copy -f sup`, no `-copyts`) rebases an MPEG-TS track on
    /// the first PGS packet, not on the format start, so its cues lose the
    /// track's offset from the container start (on this fixture the first
    /// cue reads 0 ms where the container clock says about 1023 ms). That
    /// belongs to the overlay and needs its own fix, not to this timeline.
    #[tokio::test]
    async fn served_runs_share_pgs_cue_times_and_media_origin_on_a_nonzero_origin() {
        use plurx_core::scan::dv_active_area::{Outcome, Picture, StoredKind};
        use plurx_core::segplan::ranges::SourceTimestamp;

        plurx_core::testfixtures::require_ffmpeg();
        for container in ["mkv", "m2ts"] {
            let dir = tempfile::tempdir().expect("scratch");
            let path = captioned(dir.path(), container);
            let probe = std::process::Command::new(crate::ffmpeg::ffprobe_bin())
                .args([
                    "-v",
                    "error",
                    "-of",
                    "json",
                    "-show_format",
                    "-show_streams",
                ])
                .arg(&path)
                .output()
                .expect("ffprobe");
            let document: serde_json::Value =
                serde_json::from_slice(&probe.stdout).expect("probe JSON");
            let origin_us = format_origin_us(&document).expect("container start");
            assert!(origin_us >= 10_000_000, "{container}: a nonzero origin");

            // The levels pass over the video, with its own command line.
            let (folded, listing_text) = stream_copy(path.to_str().expect("path"), 0);
            let listing = dv_active_area::parse_listing(&listing_text).expect("listing");
            let frame = selected_video_frame(&document).expect("frame size");
            let record = folded.accumulator.finish();
            let stored = active_area(
                0,
                &record,
                Ok(listing_text.clone()),
                &folded.rpus,
                folded.total,
                Ok((frame, origin_us)),
            );
            let kind = stored.outcome;
            let stored = match kind {
                StoredKind::Timeline => stored,
                // The fixture's RPUs carry no letterbox: keep the pass's own
                // picture assignment and give each picture one.
                StoredKind::NoActiveArea => {
                    let pictures: Vec<Picture> =
                        dv_active_area::assign(&listing, &folded.rpus, folded.total)
                            .expect("assigned")
                            .into_iter()
                            .map(|picture| Picture {
                                level5: Level5::Area([0, 4, 0, 4]),
                                ..picture
                            })
                            .collect();
                    let outcome =
                        dv_active_area::build(frame, listing.time_base, origin_us, &pictures)
                            .expect("timeline");
                    assert!(matches!(outcome, Outcome::Timeline(_)), "{outcome:?}");
                    StoredOutcome::of(&outcome)
                }
                other => panic!("{container}: the pass refused the fixture: {other:?}"),
            };
            let served =
                dv_active_area::serve(stored.body.as_deref().expect("body")).expect("served");
            let tb = served.time_base;
            // Microseconds of `ticks` in a time base, exactly enough to compare.
            let us = |ticks: i64, (num, den): (u32, u32)| -> i64 {
                i64::try_from(i128::from(ticks) * 1_000_000 * i128::from(num) / i128::from(den))
                    .expect("microseconds")
            };
            let first_run_us = us(served.runs.first().expect("runs").start, (tb.num, tb.den));
            let last_end_us = us(served.runs.last().expect("runs").end, (tb.num, tb.den));

            // The container clock, as FFprobe reads it from the same file.
            let (video_pts, video_tb) = packet_clock(&path, "v:0", "pts");
            let (video_dts, dts_tb) = packet_clock(&path, "v:0", "dts");
            assert_eq!(
                video_tb,
                (tb.num, tb.den),
                "{container}: the stream time base"
            );
            let first_pts = *video_pts.iter().min().expect("video");
            let last_packet = listing
                .packets
                .iter()
                .max_by_key(|packet| packet.pts)
                .expect("pictures");
            let tick_us = us(1, video_tb).max(1);
            let near = |got: i64, want: i64, what: &str| {
                assert!(
                    (got - want).abs() <= tick_us,
                    "{container}: {what}: {got} us, want {want} us"
                );
            };
            near(
                first_run_us,
                us(first_pts, video_tb) - origin_us,
                "first run on the source timeline",
            );
            near(
                last_end_us,
                us(last_packet.pts + last_packet.duration, video_tb) - origin_us,
                "last run end on the source timeline",
            );

            // A copy session started at zero.
            let first_dts = *video_dts.first().expect("video dts");
            let copy_origin_ms = crate::copyrange::project_media_origin_ms(
                SourceTimestamp {
                    dts: first_dts,
                    time_base_num: dts_tb.0,
                    time_base_den: dts_tb.1,
                },
                Some(SourceTimestamp {
                    dts: origin_us,
                    time_base_num: 1,
                    time_base_den: 1_000_000,
                }),
                0,
                0,
                0,
                dts_tb.1,
                (0, 1),
            )
            .expect("copy media origin");
            // `media_origin_ms` is truncated to the millisecond.
            let ms_near = |got: i64, want: i64, what: &str| {
                assert!(
                    (got - want).abs() <= 1_000 + tick_us,
                    "{container}: {what}: {got} us, want {want} us"
                );
            };
            ms_near(
                first_run_us - copy_origin_ms * 1000,
                us(first_pts - first_dts, video_tb),
                "copy: the first run at the first picture's presentation offset",
            );
            ms_near(
                last_end_us - copy_origin_ms * 1000,
                us(last_packet.pts + last_packet.duration - first_dts, video_tb),
                "copy: the last run ends where the video does",
            );

            // The PGS track on the same timeline.
            let (pgs_pts, pgs_tb) = packet_clock(&path, "s:0", "pts");
            let first_cue_us = us(*pgs_pts.first().expect("PGS packets"), pgs_tb) - origin_us;
            // The display set the authored track opens with is muxed 0.5 s
            // after the first picture, on both containers.
            near(
                first_cue_us - first_run_us,
                500_000,
                "the first PGS display set 0.5 s after the first run",
            );
            if container == "mkv" {
                let metadata = std::fs::metadata(&path).expect("fixture metadata");
                let file = overlay_file(path.clone(), &metadata);
                let stage = dir.path().join("stage");
                tokio::fs::create_dir(&stage).await.expect("stage");
                crate::pgs_overlay::prepare_stage(
                    &stage,
                    &file,
                    0,
                    &crate::pgs_overlay::generation(
                        &file,
                        0,
                        crate::pgs_overlay::PaletteColors::Sdr,
                    ),
                )
                .await
                .expect("the overlay producer prepares the track");
                let manifest: crate::pgs_overlay::OverlayManifest = serde_json::from_slice(
                    &tokio::fs::read(stage.join("manifest.json"))
                        .await
                        .expect("manifest"),
                )
                .expect("manifest schema");
                let first = manifest.cues.first().expect("cues");
                let last = manifest.cues.last().expect("cues");
                ms_near(
                    first.start_ms * 1000,
                    first_cue_us,
                    "pgs-v1 first cue start",
                );
                // The authored track's cues (1-7 s and 9-15 s on its own
                // clock) from its first display set, muxed 1 s after the
                // container start.
                assert_eq!(
                    (first.start_ms, first.end_ms, last.start_ms, last.end_ms),
                    (1000, 7000, 9000, 15000),
                    "{container}: the pgs-v1 cues on the source timeline"
                );
                ms_near(
                    first_run_us - first.start_ms * 1000,
                    -500_000,
                    "the first run 0.5 s before the first cue",
                );
            }
        }
    }

    /// The overlay producer's view of the fixture: its path, size and mtime.
    fn overlay_file(path: std::path::PathBuf, metadata: &std::fs::Metadata) -> MediaFile {
        use std::os::unix::fs::MetadataExt as _;
        MediaFile {
            audio_equivalence: Vec::new(),
            downloaded_subtitles: Vec::new(),
            id: 7,
            item_id: 1,
            path,
            size: metadata.len() as i64,
            mtime: metadata.mtime(),
            duration_ms: Some(20_000),
            container: Some("mkv".into()),
            video_codec: Some("hevc".into()),
            video_codec_tag: None,
            field_order: None,
            video_profile: None,
            width: Some(64),
            height: Some(64),
            bit_depth: Some(10),
            hdr: None,
            hdr_format: None,
            hdr10plus_authored: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            bitrate: None,
            audio_streams: vec![],
            subtitle_streams: vec![],
            scanned_at: 0,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: Default::default(),
        }
    }

    #[test]
    fn unfinished_reads_back_off_using_the_durable_attempt_count() {
        assert_eq!(retry_delay(0), RETRY_FIRST);
        assert_eq!(retry_delay(1), RETRY_FIRST * 2);
        assert_eq!(retry_delay(100), RETRY_MAX);
    }

    #[test]
    fn a_stream_without_rpus_is_unreadable_not_empty() {
        let folded = fold(&[0u8, 0, 0, 1, 0x40, 0x01, 0xaa][..]).expect("fold");
        assert_eq!((folded.total, folded.rpus.len()), (7, 0));
        assert!(matches!(
            folded.accumulator.finish(),
            DvLevelsRecord::Unreadable { .. }
        ));
    }
}
