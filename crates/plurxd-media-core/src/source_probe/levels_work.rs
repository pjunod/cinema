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
    BackgroundJob, ClaimJob, EnqueueJob, EnqueueOutcome, JobKind, JobPayload, JobRequest,
    JobSettlement, JobState, REQUEST_RETENTION_MS,
};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use super::ProbeDeps;
use crate::source_input::SourceInput;

use super::dv_title::{
    selected_video_frame, selected_video_index, source_read, SourceRead, TitleScanError,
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
}

impl LevelsTask {
    /// Another lowest-priority read sharing this lane and its preemption
    /// (the audio equivalence pass).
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
        let Some(job) = candidate(state.store.as_ref(), &file).await? else {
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
        }))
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

async fn candidate(
    store: &dyn plurx_core::store::Store,
    file: &MediaFile,
) -> Result<Option<BackgroundJob>, StoreError> {
    let key = plurx_core::scan::dv_levels::job_key(file.id, file.size, file.mtime);
    if let Some(existing) = store.active_dv_levels_job(&key).await? {
        return Ok(Some(existing));
    }
    let request = uuid::Uuid::new_v4().to_string();
    let now = super::now_ms();
    let outcome = store
        .enqueue_job(EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::DvLevelsScan {
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
            },
            dedupe_key: key.clone(),
            priority: 0,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: "dv-levels".into(),
                request_id: request,
                request_digest: hex::encode(Sha256::digest(key.as_bytes())),
                consumer_kind: "dv_levels_scan".into(),
                consumer_ref: file.id.to_string(),
                target_node_id: None,
                // Discovery renews demand only for still-missing catalogue records.
                // A removed or replaced source eventually releases a queued waiter.
                deadline_ms: Some(now.saturating_add(REQUEST_RETENTION_MS)),
                retain_identity: false,
            },
        })
        .await?;
    match outcome {
        EnqueueOutcome::Accepted { job_id, .. }
        | EnqueueOutcome::Existing {
            job_id,
            cancelled: false,
            ..
        } => store.background_job(&job_id).await,
        _ => Ok(None),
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
    let index = selected_video_index(&document).ok_or("unknown selected video stream")?;
    let frame = selected_video_frame(&document).ok_or("unknown selected video size")?;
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
    let listing = listing
        .await
        .map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?
        .map_err(TitleScanError::SourceInterrupted)?;
    closed.map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?;
    verdict(output, read)?;
    if !source.unchanged().await || source.reopen(file).await.is_err() {
        return Err(TitleScanError::SourceInterrupted(
            "source changed during the DV levels read".into(),
        ));
    }
    // A clean read to the end with no display metadata is itself a verdict.
    let record = folded.accumulator.finish();
    let active_area = active_area(&record, &listing, &folded.rpus, folded.total, frame)?;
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

/// The whole `framecrc` listing, refused past [`MAX_LISTING_BYTES`].
fn read_listing(reader: impl std::io::Read) -> Result<String, String> {
    use std::io::Read as _;
    let mut listing = Vec::new();
    reader
        .take(MAX_LISTING_BYTES + 1)
        .read_to_end(&mut listing)
        .map_err(|error| error.to_string())?;
    if listing.len() as u64 > MAX_LISTING_BYTES {
        return Err("the packet listing exceeds its bound".into());
    }
    String::from_utf8(listing).map_err(|_| "the packet listing is not text".into())
}

/// The active-area outcome of a read whose levels are `record`. An
/// unreadable record has none to report. Otherwise a listing that does not
/// cover the payload exactly, or timing the timeline cannot order, refuses
/// the whole read: a partial timeline is never stored.
fn active_area(
    record: &DvLevelsRecord,
    listing: &str,
    rpus: &[(u64, Level5)],
    total: u64,
    frame: Frame,
) -> Result<StoredOutcome, TitleScanError> {
    if matches!(record, DvLevelsRecord::Unreadable { .. }) {
        return Ok(StoredOutcome::unreadable());
    }
    let listing = dv_active_area::parse_listing(listing)
        .map_err(|error| format!("the packet listing was refused: {error}"))?;
    let pictures = dv_active_area::assign(&listing, rpus, total)
        .map_err(|error| format!("the packet listing was refused: {error}"))?;
    let outcome = dv_active_area::build(frame, listing.time_base, &pictures)
        .map_err(|error| format!("the active-area timeline was refused: {error:?}"))?;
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
                raw_json: Some(r#"{"streams":[{"index":0,"codec_type":"video"}]}"#.into()),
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

    assert_eq!(state.transcode.admissions().software_in_use(), 0);
    assert!(
        state.transcode.admit_fragment(1).await.is_some(),
        "ordinary admission after the read is reaped and released"
    );
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// The pass's own command line, run by the real FFmpeg over a Profile 8
    /// fixture, folds to the levels its RPUs carry, and its packet listing
    /// covers the payload exactly and yields an active-area outcome.
    #[test]
    fn the_stream_copy_of_a_dolby_vision_file_records_its_levels() {
        use crate::producer_spawn::{ArgumentProfile, ChildStdio, ChildStdios, Descriptors};

        let ffmpeg = crate::ffmpeg::ffmpeg_bin();
        if std::process::Command::new(&ffmpeg)
            .arg("-version")
            .output()
            .is_err()
        {
            eprintln!("skipping: ffmpeg not installed");
            return;
        }
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../plurx-core/tests/fixtures/dv-runtime/authored.mp4"
        );
        let (reader, writer) = std::io::pipe().expect("payload pipe");
        let writer: std::fs::File = std::os::fd::OwnedFd::from(writer).into();
        let (listing_reader, listing_writer) = std::io::pipe().expect("listing pipe");
        let listing_writer: std::fs::File = std::os::fd::OwnedFd::from(listing_writer).into();
        let mut command = std::process::Command::new(&ffmpeg);
        command.args(stream_copy_args(fixture, 0));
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
            &record,
            &listing,
            &folded.rpus,
            folded.total,
            Frame {
                width: 1920,
                height: 1080,
            },
        )
        .expect("an active-area outcome");
        assert!(outcome.well_formed(), "{outcome:?}");
        assert_ne!(
            outcome.outcome,
            plurx_core::scan::dv_active_area::StoredKind::Unreadable
        );
    }

    /// A listing that does not cover the payload refuses the read, and an
    /// unreadable record has an unreadable outcome without a listing.
    #[test]
    fn a_listing_that_misses_payload_bytes_refuses_the_read() {
        let record = DvLevelsRecord::Recorded {
            schema: plurx_core::scan::dv_levels::SCHEMA,
            levels: vec![1],
            untyped: vec![],
            cm_v40: false,
            rpus: 1,
            unparsed: 0,
            parser: plurx_core::scan::dv_levels::PARSER,
        };
        let listing = "#tb 0: 1/24000\n0, 0, 0, 1001, 100, 0x1\n";
        let frame = Frame {
            width: 1920,
            height: 1080,
        };
        assert!(active_area(&record, listing, &[], 101, frame).is_err());
        assert_eq!(
            active_area(&record, listing, &[], 100, frame)
                .expect("outcome")
                .outcome,
            plurx_core::scan::dv_active_area::StoredKind::NoActiveArea
        );
        let unreadable = DvLevelsRecord::unreadable("no RPU");
        assert_eq!(
            active_area(&unreadable, "", &[], 0, frame).expect("outcome"),
            StoredOutcome::unreadable()
        );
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
