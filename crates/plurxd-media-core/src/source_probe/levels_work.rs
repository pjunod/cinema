//! The Dolby Vision levels pass: reads each DV title's selected video stream
//! once and records which display-metadata levels it carries
//! (`plurx_dv_levels_v1`), for the Playback info `In the file` row.
//!
//! Each source generation has one durable job. Its claim owns the background
//! source budget until the stream copy and input bridge have both joined.
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

use crate::background_jobs::{claim_with_resolution, ActiveBackgroundJob};
use crate::fragment_index_cluster::{open_source_playback_fence, SourceFence};
use plurx_core::domain::MediaFile;
use plurx_core::error::StoreError;
use plurx_core::scan::dv_levels::{AnnexBSplitter, DvLevelsAccumulator, DvLevelsRecord};
use plurx_core::store::background_jobs::{
    BackgroundJob, ClaimJob, EnqueueJob, EnqueueOutcome, JobKind, JobPayload, JobRequest,
    JobSettlement, JobState, REQUEST_RETENTION_MS,
};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use super::ProbeDeps;
use crate::source_input::SourceInput;

use super::dv_title::{selected_video_index, source_read, SourceRead, TitleScanError};

/// The pass streams the whole selected video stream, so it gets the title
/// scanner's wall time.
const WALL_TIME: Duration = Duration::from_secs(6 * 60 * 60);
/// No RPU is larger; anything longer is a slice and is dropped as it streams.
const MAX_HELD_NAL: usize = 64 * 1024;
const READ_CHUNK: usize = 1 << 20;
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
        Ok(record) => Ok(record),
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
            Ok(DvLevelsRecord::unreadable(format!(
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
        Ok(record) => match fence.publish_dv_levels(&record).await {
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
) -> Result<DvLevelsRecord, TitleScanError> {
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
    let (reader, writer) =
        std::io::pipe().map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?;
    let writer: std::fs::File = std::os::fd::OwnedFd::from(writer).into();
    let mut command = tokio::process::Command::new(ffmpeg);
    let manifest = Descriptors::from_files(None, None, None, false)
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
    // The reader drains the pipe while the child runs; it sees EOF once the
    // child has exited and the parent's write end below is dropped.
    let folding = tokio::task::spawn_blocking(move || fold(reader));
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
    let read = source_read(Some(&input));
    let closed = input.close_and_wait().await;
    let accumulator = folding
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
    Ok(accumulator.finish())
}

/// The selected video stream as an Annex B elementary stream on stdout: a
/// stream copy, so no picture is decoded.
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
        "hevc",
        "pipe:1",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// Every RPU in the stream, folded as it arrives.
fn fold(mut reader: impl std::io::Read) -> Result<DvLevelsAccumulator, String> {
    let mut splitter = AnnexBSplitter::default();
    let mut accumulator = DvLevelsAccumulator::default();
    let mut buffer = vec![0; READ_CHUNK];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => splitter.push(&buffer[..read], MAX_HELD_NAL, &mut |nal| {
                accumulator.observe_nal(nal)
            }),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    splitter.finish(&mut |nal| accumulator.observe_nal(nal));
    Ok(accumulator)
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
) -> Result<DvLevelsRecord, TitleScanError> {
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
    /// fixture, folds to the levels its RPUs carry.
    #[test]
    fn the_stream_copy_of_a_dolby_vision_file_records_its_levels() {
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
        let mut child = std::process::Command::new(&ffmpeg)
            .args(stream_copy_args(fixture, 0))
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("ffmpeg");
        let accumulator = fold(child.stdout.take().expect("stdout")).expect("fold");
        assert!(child.wait().expect("ffmpeg exits").success());
        let DvLevelsRecord::Recorded {
            levels,
            rpus,
            unparsed,
            ..
        } = accumulator.finish()
        else {
            panic!("a Dolby Vision fixture records levels");
        };
        assert!(
            rpus > 0 && unparsed == 0,
            "{rpus} RPUs, {unparsed} unparsed"
        );
        assert!(levels.contains(&1), "{levels:?}");
    }

    #[test]
    fn unfinished_reads_back_off_using_the_durable_attempt_count() {
        assert_eq!(retry_delay(0), RETRY_FIRST);
        assert_eq!(retry_delay(1), RETRY_FIRST * 2);
        assert_eq!(retry_delay(100), RETRY_MAX);
    }

    #[test]
    fn a_stream_without_rpus_is_unreadable_not_empty() {
        let accumulator = fold(&[0u8, 0, 0, 1, 0x40, 0x01, 0xaa][..]).expect("fold");
        assert!(matches!(
            accumulator.finish(),
            DvLevelsRecord::Unreadable { .. }
        ));
    }
}
