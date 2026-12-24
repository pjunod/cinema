//! Generated HDR10+ for Dolby Vision titles (E-3EDECE2CA6 AC-4), as durable
//! background work.
//!
//! Each title at each generation version is one durable job. Its claim owns
//! a background source reader, so the scan counts against the library
//! root's and storage domain's reader limits like every other source read:
//! a USB disk mapped to a one-reader domain is read by one background job at
//! a time, whichever kind it is, and playback goes first. The scan itself is
//! `crate::hdr10plus_generation::scan_title`; every child it starts reads the
//! title through its own budgeted input.
//!
//! A read that starves (no output for the stall time) yields the job and
//! leaves that device alone for a while on this node, rather than handing the
//! busy disk the next title. Finished RPU spans and the pixel read's finished
//! shots are kept on this node, so a yielded scan resumes where it stopped.
//!
//! A scan holds the node's one heavy background permit, and a title can take
//! hours, so it never holds it for long: each kept span, and each kept
//! stretch of pixels (about ten minutes of film), ends its turn. The lane
//! then offers the permit to title scans, F+ fits, DV levels and audio
//! equivalence first, through their own starts, and the scan resumes when
//! none of them takes it.
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

use crate::background_jobs::{claim_with_resolution, ActiveBackgroundJob};
use crate::fragment_index_cluster::{open_source_playback_fence, SourceFence};
use crate::hdr10plus_generation::{OpenedTitle, ScanError, ScanTitle, TitleSource};
use plurx_core::domain::MediaFile;
use plurx_core::error::StoreError;
use plurx_core::store::background_jobs::{
    BackgroundJob, ClaimJob, EnqueueJob, EnqueueOutcome, JobKind, JobPayload, JobRequest,
    JobSettlement, JobState, REQUEST_RETENTION_MS,
};
use plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration;
use plurx_core::transcode::hdr10plus_scan::HDR10PLUS_GENERATION_VERSION as VERSION;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use super::ProbeDeps;
use crate::source_input::SourceInput;

/// A read that failed (not starved) is retried after 15 min, doubling to a
/// day.
const RETRY_FIRST: Duration = Duration::from_secs(15 * 60);
const RETRY_MAX: Duration = Duration::from_secs(24 * 60 * 60);
/// Titles inspected a maintenance tick before the lane gives up for now.
const PAGE: i64 = 16;

/// This node's resumable-scan progress, under its data directory. `None`
/// when the node runs without one (tests).
fn retry_delay(failed_attempts: i64) -> Duration {
    RETRY_FIRST
        .saturating_mul(1 << failed_attempts.clamp(0, 16))
        .min(RETRY_MAX)
}

/// The job's dedupe key: one job a title identity and generation version.
pub(crate) fn job_key(file_id: i64, size: i64, mtime: i64) -> String {
    format!("hdr10plus-generation:{file_id}:{size}:{mtime}:{VERSION}")
}

pub(super) struct Hdr10PlusTask {
    pub(super) work: Pin<Box<dyn Future<Output = bool> + Send>>,
    cancel: CancellationToken,
    probe_pipeline: String,
    probe_after: Option<plurx_core::store::background_jobs::CandidateCursor>,
}

impl Hdr10PlusTask {
    /// Starts at most one scan, after every other occupant of the title lane
    /// found nothing to run. `after` walks the candidates across ticks.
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
        // Another job has the slot, so no title can start. Walking on would
        // move the cursor past a title whose scan is only between turns.
        if state.transcode.background_worker_in_use() {
            return Ok(None);
        }
        let page = state
            .store
            .hdr10plus_generation_candidates(*after, VERSION, PAGE)
            .await?;
        if page.is_empty() {
            *after = 0;
            // A full pass over the candidates: drop progress no scan has
            // touched for long (its title was replaced, removed or is now
            // scanned on another node).
            if let Some(dir) = state.hdr10plus_progress_dir.as_deref() {
                crate::hdr10plus_generation::prune_progress(dir).await;
            }
            return Ok(None);
        }
        for candidate in page {
            *after = candidate.id;
            let path = std::path::PathBuf::from(&candidate.path);
            // A device whose reads starved is not handed another title.
            match crate::hdr10plus_generation::title_identity(&path).await {
                Ok((identity, device)) if identity == (candidate.size, candidate.mtime) => {
                    if crate::hdr10plus_generation::device_backing_off(device) {
                        continue;
                    }
                }
                // Changed or unreachable: the next library scan settles it.
                _ => continue,
            }
            let Some(file) = state.store.get_file(candidate.id).await? else {
                continue;
            };
            let Some(probe_pipeline) = plurx_core::scan::probe::pipeline_digest().await else {
                return Ok(None);
            };
            if let Some(task) =
                Self::start_one(state, file, candidate.probe_json, probe_pipeline, boot).await?
            {
                // The next walk starts at this title again: a scan that
                // ends its turn resumes before another title is begun, and
                // a finished or judged one is no candidate any more.
                *after = candidate.id - 1;
                return Ok(Some(task));
            }
        }
        Ok(None)
    }

    async fn start_one(
        state: &ProbeDeps,
        file: MediaFile,
        probe_json: String,
        probe_pipeline: String,
        boot: &str,
    ) -> Result<Option<Self>, StoreError> {
        let Some(admission) = admit_scan(&state.transcode).await else {
            return Ok(None);
        };
        // A node with a missing or stale mount leaves the job to a peer.
        let Ok(source) = open_source_playback_fence(&file, None).await else {
            return Ok(None);
        };
        let Some(job) = candidate(state, &file).await? else {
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
            .claim_verdict(&job.id, JobKind::Hdr10plusGeneration, &state.node_id, now)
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
                kind: JobKind::Hdr10plusGeneration,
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
            .ok_or_else(|| StoreError::Task("claimed HDR10+ job has no token".into()))?;
        let active = ActiveBackgroundJob::start(
            Arc::clone(&state.store),
            state.jobs.execution_authority(),
            token,
            deadline,
            JobKind::Hdr10plusGeneration,
        )
        .await?;
        let cancel = CancellationToken::new();
        let work = Box::pin(run(
            state.clone(),
            Scan {
                file,
                probe_json,
                source,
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

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn owned_lane_fixture(
        work: Pin<Box<dyn Future<Output = bool> + Send>>,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            work,
            cancel,
            probe_pipeline: String::new(),
            probe_after: None,
        }
    }

    /// An ordinary probe or loss of voter authority preempts a scan; its
    /// finished spans are kept for the next attempt.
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
        // Reap the children before releasing the lane, as the other lanes do.
        self.work.as_mut().await
    }
}

/// Idle-node maintenance, for the threads the scan is bounded to.
async fn admit_scan(
    transcode: &crate::transcode::TranscodeManager,
) -> Option<crate::transcode::FragmentAdmission> {
    let budget = transcode.software_budget().await;
    transcode
        .admit_fragment(crate::hdr10plus_generation::scan_threads(budget))
        .await
}

async fn candidate(
    state: &ProbeDeps,
    file: &MediaFile,
) -> Result<Option<BackgroundJob>, StoreError> {
    let key = job_key(file.id, file.size, file.mtime);
    if let Some(existing) = state.store.active_hdr10plus_generation_job(&key).await? {
        return Ok(Some(existing));
    }
    let now = super::now_ms();
    let outcome = state
        .store
        .enqueue_job(EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::Hdr10plusGeneration {
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
                version: VERSION.to_owned(),
            },
            dedupe_key: key.clone(),
            priority: 0,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: "hdr10plus-generation".into(),
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: hex::encode(Sha256::digest(key.as_bytes())),
                consumer_kind: "hdr10plus_generation".into(),
                consumer_ref: file.id.to_string(),
                target_node_id: None,
                // Discovery renews demand while the title still lacks a scan.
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
        } => state.store.background_job(&job_id).await,
        _ => Ok(None),
    }
}

struct Scan {
    file: MediaFile,
    probe_json: String,
    source: SourceFence,
}

/// The title through the claim's held source: one budgeted input a read.
struct HeldTitle<'a> {
    file: &'a MediaFile,
    source: &'a SourceFence,
    budget: Arc<dyn crate::source_budget::SourceBudget>,
}

impl TitleSource for HeldTitle<'_> {
    fn open(&self) -> Pin<Box<dyn Future<Output = Result<OpenedTitle, ScanError>> + Send + '_>> {
        Box::pin(async move {
            let held = SourceFence::clone_held(&self.source.handle, self.source.object_version())
                .map_err(|error| ScanError::Transient(error.to_string()))?;
            let input = SourceInput::open_background_held(
                held,
                crate::source_input::file_range::file_content_type(&self.file.path),
                Arc::clone(&self.budget),
            )
            .await
            .map_err(ScanError::Transient)?;
            Ok(OpenedTitle {
                url: input.url().to_owned(),
                input: Some(input),
            })
        })
    }
}

async fn run(
    state: ProbeDeps,
    scan: Scan,
    admission: Arc<crate::transcode::FragmentAdmission>,
    shutdown: CancellationToken,
    job: BackgroundJob,
    active: ActiveBackgroundJob,
) -> bool {
    let fence = active.fence();
    let cancel = fence.loss_token().child_token();
    let file = &scan.file;
    let path = file.path.clone();
    let disk = crate::hdr10plus_generation::mount_of(&path);
    let device = crate::hdr10plus_generation::title_identity(&path)
        .await
        .map_or(0, |(_, device)| device);
    let resume = state.hdr10plus_progress_dir.as_deref().map(|dir| {
        crate::hdr10plus_generation::Resume::new(dir, file.id, file.size, file.mtime, VERSION)
    });
    crate::hdr10plus_generation::set_scan_status(Some(crate::hdr10plus_generation::ScanStatus {
        job_id: job.id.clone(),
        file_id: file.id,
        title: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        device,
        disk: disk.clone(),
        spans_done: 0,
        spans: 0,
        resumed_from: 0,
        step: "rpu",
        started_ms: super::now_ms(),
    }));
    let held = HeldTitle {
        file,
        source: &scan.source,
        budget: fence.source_budget(),
    };
    let started = std::time::Instant::now();
    let read = super::run_source_admitted_probe(
        state.transcode.as_ref(),
        &admission,
        &cancel,
        &shutdown,
        None,
        &fence,
        || async {
            crate::fragment_index_cluster::inspect_source(file)
                .await
                .as_deref()
                == Ok(scan.source.object_version())
        },
        async {
            let scanned = crate::hdr10plus_generation::scan_title(
                std::path::Path::new(&crate::ffmpeg::ffmpeg_bin()),
                ScanTitle::of(file, &scan.probe_json),
                &held,
                // The runtime cache only places GPU driver caches, which the
                // scan's software decode never uses (and which are disabled).
                &std::env::temp_dir(),
                resume.as_ref(),
                &cancel,
                crate::hdr10plus_generation::decoder_threads(admission.cpu_threads()),
            )
            .await;
            // A scan can take hours: it stands only for the bytes it read.
            if scanned.is_ok()
                && (!scan.source.unchanged().await || scan.source.reopen(file).await.is_err())
            {
                return Err(ScanError::Transient(
                    "the title changed during its scan".into(),
                ));
            }
            scanned
        },
    )
    .await;
    crate::hdr10plus_generation::set_scan_status(None);
    let now = super::now_ms();
    let generation =
        |why: &str| Hdr10PlusGeneration::failed(file.id, file.size, file.mtime, VERSION, why);
    let outcome = match read {
        _ if cancel.is_cancelled() || shutdown.is_cancelled() => Err(JobSettlement::Yield {
            error_code: Some("hdr10plus_preempted".into()),
            checkpoint: None,
            not_before_ms: now,
        }),
        Ok((time_base, shots)) => {
            tracing::info!(
                file_id = file.id,
                shots = shots.len(),
                seconds = started.elapsed().as_secs(),
                "HDR10+ generation: scanned"
            );
            Ok(Hdr10PlusGeneration::succeeded(
                file.id, file.size, file.mtime, VERSION, time_base, shots,
            ))
        }
        Err(ScanError::Title(why)) => {
            tracing::warn!(file_id = file.id, %why, "HDR10+ generation: no shots for this title");
            Ok(generation(&why))
        }
        // Progress kept: the job is free to be claimed at once, after the
        // lane has offered this node's background read to every other kind
        // of work.
        Err(ScanError::Yielded) => Err(JobSettlement::Yield {
            error_code: None,
            checkpoint: None,
            not_before_ms: now,
        }),
        Err(ScanError::Starved(why)) => {
            // The disk, not the title: leave the device alone on this node,
            // and try the title again when the device is. The device's
            // back-off alone decides when: this node skips the title before
            // claiming it while the back-off holds, and an operator's "Retry
            // now" (`release_disk`) ends it. A job-level delay as well would
            // outlast that release.
            tracing::warn!(file_id = file.id, %disk, %why, "HDR10+ generation: the title's storage starved the scan");
            crate::hdr10plus_generation::back_off_device(device, &disk, &why);
            Err(JobSettlement::Yield {
                error_code: Some("hdr10plus_storage_starved".into()),
                checkpoint: None,
                not_before_ms: now,
            })
        }
        Err(ScanError::Transient(why)) if job.failed_attempts + 1 >= job.attempt_limit => {
            Ok(generation(&format!(
                "{} scans did not finish; last: {why}",
                job.failed_attempts + 1
            )))
        }
        Err(ScanError::Transient(why)) => {
            tracing::debug!(file_id = file.id, %why, "HDR10+ generation deferred");
            Err(JobSettlement::Retry {
                error_code: "hdr10plus_scan_failed".into(),
                not_before_ms: now
                    .saturating_add(retry_delay(job.failed_attempts).as_millis() as i64),
            })
        }
    };
    let settlement = match outcome {
        Ok(generation) => match fence.publish_hdr10plus_generation(&generation).await {
            Ok(true) => {
                // Judged either way: the progress is needed no more.
                if let Some(resume) = &resume {
                    resume.clear().await;
                }
                None
            }
            Ok(false) => Some(JobSettlement::Stop {
                error_code: "hdr10plus_source_changed".into(),
            }),
            Err(error) => {
                tracing::warn!(file_id = file.id, %error, "HDR10+ generation publication unavailable");
                None
            }
        },
        Err(settlement) => Some(settlement),
    };
    if let Some(settlement) = settlement {
        if let Err(error) = fence.settle(settlement).await {
            tracing::warn!(file_id = file.id, %error, "HDR10+ generation settlement unavailable");
        }
    }
    active.finish().await;
    drop(admission);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_job_a_title_identity_and_version() {
        assert_eq!(
            job_key(7, 1000, 55),
            format!("hdr10plus-generation:7:1000:55:{VERSION}")
        );
        assert_ne!(job_key(7, 1000, 55), job_key(7, 1001, 55));
    }

    /// The scan's child is bounded, and the job claims that bound and one
    /// thread for its own fold. Companion work still fits beside it with a
    /// budget of three, the default with four CPUs, but not with two.
    #[tokio::test]
    async fn a_scan_claims_the_threads_its_pixel_read_is_bounded_to() {
        use plurx_core::store::{keys, SqliteStore, Store};
        for (budget, claimed, decoders, companion) in [
            (8, 3, "2", true),
            (4, 3, "2", true),
            (3, 2, "1", true),
            (2, 2, "1", false),
        ] {
            let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
            store
                .put_setting(keys::SW_POOL_THREADS, &budget.to_string())
                .await
                .expect("budget");
            let work = crate::test_tempdir().expect("work");
            let manager = crate::transcode::TranscodeManager::new(
                store,
                work.path().to_path_buf(),
                plurx_core::transcode::EncoderCaps::default(),
                plurx_core::transcode::Pipeline::Cpu,
            );
            let admission = admit_scan(&manager).await.expect("an idle node");
            let admissions = manager.admissions();
            assert_eq!(admissions.software_in_use(), claimed, "budget {budget}");
            let beside =
                admissions.try_admit_software(budget, 1, crate::admission::Priority::Companion);
            assert_eq!(beside.is_some(), companion, "budget {budget}");

            let args = plurx_core::transcode::hdr10plus_scan::proxy_decode_args(
                "in",
                0,
                (2, 2),
                None,
                crate::hdr10plus_generation::decoder_threads(admission.cpu_threads()),
            );
            let input = args.iter().position(|arg| arg == "-i").expect("an input");
            for bound in [["-threads", decoders], ["-filter_threads", "1"]] {
                assert!(
                    args[..input].windows(2).any(|pair| pair == bound),
                    "budget {budget}: {bound:?} is missing before the input"
                );
            }
            drop((beside, admission));
            assert_eq!(admissions.software_in_use(), 0);
        }
    }

    #[test]
    fn failed_reads_back_off_doubling_to_a_day() {
        assert_eq!(retry_delay(0), Duration::from_secs(15 * 60));
        assert_eq!(retry_delay(1), Duration::from_secs(30 * 60));
        assert_eq!(retry_delay(10), RETRY_MAX);
    }
}
