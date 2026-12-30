//! Admitted leaf workers never mutate catalogue identity or scan completion.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod dv_refit;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod dv_title;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod equivalence_work;
#[cfg(target_os = "linux")]
pub(crate) mod fel_qualification;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod hdr10plus_work;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod levels_work;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod m7_candidate;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod m7_comparison;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod m7_title;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod refit_work;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod rendition;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod title_work;

#[cfg(all(
    any(test, feature = "test-support"),
    any(target_os = "linux", target_os = "macos")
))]
pub use refit_work::tests::seed_preparation_refit;

/// The established qualification limit for one bounded window stage.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const FEL_WINDOW_STAGE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(240);

/// The F+ statistics spool under a node's runtime cache (decision A):
/// node-local, never replicated, listed and deleted from Developer.
pub const REFIT_SPOOL_DIR: &str = "dv-refit";

pub fn refit_spool_root(runtime_cache: &std::path::Path) -> std::path::PathBuf {
    runtime_cache.join(REFIT_SPOOL_DIR)
}

/// (complete, bytes) per spool file.
pub fn refit_spool_list(root: &std::path::Path) -> Vec<(bool, u64)> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        dv_refit::list(root)
            .into_iter()
            .map(|e| (e.complete, e.bytes))
            .collect()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = root;
        Vec::new()
    }
}

pub fn refit_spool_entries(root: &std::path::Path) -> Vec<serde_json::Value> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        dv_refit::list(root)
            .into_iter()
            .filter_map(|e| serde_json::to_value(e).ok())
            .collect()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = root;
        Vec::new()
    }
}

pub fn refit_spool_clear(root: &std::path::Path) -> std::io::Result<usize> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        dv_refit::clear(root)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = root;
        Ok(0)
    }
}

#[cfg(target_os = "linux")]
pub(crate) use dv_title::launch_scanner;

#[cfg(all(test, target_os = "linux"))]
pub(crate) use dv_title::{publish_title_for_control, publish_title_with_tools_for_control};

use crate::analysis_progress::AnalysisProgressSink;
use plurx_core::store::background_jobs_probe::{ProbeOutput, MAX_PROBE_RESULT_BYTES};
use plurx_core::{
    cluster::coordination::ClusterJobAuthority,
    error::{ProbeError, StoreError},
    scan::probe,
    store::background_jobs::{
        CandidateCursor, CandidatePage, CandidateQuery, ClaimJob, JobKind, JobPayload,
        JobSettlement, JobToken,
    },
};
use std::{path::Path, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::background_work::box_background_work;

/// An attempt owns this progress report through settlement. Dropping it removes the row.
pub type ProbeProgress = Box<dyn AnalysisProgressSink + Send>;

/// Job services supplied by the daemon to the source-probe scheduler.
pub trait ProbeJobs: Send + Sync {
    fn execution_authority(&self) -> Arc<dyn ClusterJobAuthority>;

    #[cfg(target_os = "linux")]
    fn title_viewer_wake(&self) -> tokio::sync::futures::Notified<'_>;

    fn start_probe_progress(
        self: Arc<Self>,
        token: &JobToken,
        file_id: i64,
        total_bytes: u64,
    ) -> ProbeProgress;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn start_title_progress(self: Arc<Self>, token: &JobToken, file_id: i64) -> ProbeProgress;
}

/// The services kept alive by the source-probe scheduler and its owned attempts.
#[derive(Clone)]
pub struct ProbeDeps {
    pub store: Arc<dyn plurx_core::store::Store>,
    pub node_id: String,
    pub jobs: Arc<dyn ProbeJobs>,
    pub transcode: Arc<crate::transcode::TranscodeManager>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub runtime_cache_dir: std::path::PathBuf,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub m7_experiment_dir: Option<std::path::PathBuf>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub ffmpeg: String,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub renditions: &'static dyn rendition::RenditionFactory,
    /// Where an interrupted HDR10+ scan keeps its finished spans, under the
    /// node's data directory so they outlive a restart; `None` when the node
    /// has no data directory (tests), and every scan starts from its first span.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub hdr10plus_progress_dir: Option<std::path::PathBuf>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|t| t.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

/// The levels job for `file`'s current source: the active one under its
/// dedupe key ([`plurx_core::scan::dv_levels::job_key`], one per source
/// generation and parser), or a newly enqueued one. `None` when the queue
/// declines it: no demand (the source no longer needs a read), a full queue,
/// a draining group or a cancelled job.
///
/// The background walker and the active-area endpoint's miss
/// (`docs/clients/DV-LEVEL5-CAPTION-HINT.md` §3.5) both come through here,
/// so a request never adds a second job for a generation the walker is
/// already reading, and repeated requests find the active job first.
pub async fn dv_levels_job(
    store: &dyn plurx_core::store::Store,
    file: &plurx_core::domain::MediaFile,
) -> Result<Option<plurx_core::store::background_jobs::BackgroundJob>, plurx_core::error::StoreError>
{
    use plurx_core::store::background_jobs::{
        EnqueueJob, EnqueueOutcome, JobPayload, JobRequest, REQUEST_RETENTION_MS,
    };
    use sha2::{Digest, Sha256};
    let key = plurx_core::scan::dv_levels::job_key(file.id, file.size, file.mtime);
    if let Some(existing) = store.active_dv_levels_job(&key).await? {
        return Ok(Some(existing));
    }
    let request = uuid::Uuid::new_v4().to_string();
    let now = now_ms();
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
async fn snapshot(path: &Path) -> Option<(i64, i64)> {
    let meta = tokio::fs::metadata(path).await.ok()?;
    if !meta.is_file() {
        return None;
    }
    let size = i64::try_from(meta.len()).ok()?;
    let mtime = i64::try_from(
        meta.modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs(),
    )
    .ok()?;
    Some((size, mtime))
}
/// Keep the lane's lower occupants (an F+ fit, a DV levels or audio
/// equivalence read, an HDR10+ generation scan) polled while a playback
/// admission waits for the node's heavy permit one of them holds. Pressure
/// retires them all before the pending admission can take the permit: they
/// are futures only the lane polls, so a holder left unpolled would keep the
/// permit until the admission gave up.
#[cfg(target_os = "linux")]
async fn drive_playback_admission<T>(
    admission: impl std::future::Future<Output = T>,
    pressure: impl std::future::Future<Output = ()>,
    refit: &mut Option<refit_work::RefitTask>,
    levels: &mut Option<levels_work::LevelsTask>,
    hdr10plus: &mut Option<hdr10plus_work::Hdr10PlusTask>,
    shutdown: &CancellationToken,
) -> Option<T> {
    tokio::pin!(admission, pressure);
    let mut pressed = false;
    loop {
        let occupied = refit.is_some() || levels.is_some() || hdr10plus.is_some();
        let fit = async {
            match refit.as_mut() {
                Some(work) => work.work.as_mut().await,
                None => std::future::pending().await,
            }
        };
        let read = async {
            match levels.as_mut() {
                Some(work) => work.work.as_mut().await,
                None => std::future::pending().await,
            }
        };
        let generation = async {
            match hdr10plus.as_mut() {
                Some(work) => work.work.as_mut().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            result = &mut admission => return Some(result),
            _ = fit => { refit.take(); }
            _ = read => { levels.take(); }
            _ = generation => { hdr10plus.take(); }
            () = &mut pressure, if occupied && !pressed => {
                pressed = true;
                retire_lower_occupants(refit, levels, hdr10plus).await;
            }
            () = shutdown.cancelled() => {
                retire_lower_occupants(refit, levels, hdr10plus).await;
                return None;
            }
        }
    }
}

/// Stop and reap every lower occupant of the lane.
#[cfg(target_os = "linux")]
async fn retire_lower_occupants(
    refit: &mut Option<refit_work::RefitTask>,
    levels: &mut Option<levels_work::LevelsTask>,
    hdr10plus: &mut Option<hdr10plus_work::Hdr10PlusTask>,
) {
    if let Some(work) = refit.take() {
        work.stop().await;
    }
    if let Some(work) = levels.take() {
        work.stop().await;
    }
    if let Some(work) = hdr10plus.take() {
        work.stop().await;
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn prioritized_enhancement_page(
    state: &ProbeDeps,
    after: &str,
) -> Result<
    Vec<plurx_core::store::background_jobs::PrioritizedEnhancementJob>,
    plurx_core::error::StoreError,
> {
    let now = now_ms();
    let jobs = state
        .store
        .prioritized_enhancement_jobs(&state.node_id, after, now)
        .await?;
    if jobs.is_empty() && !after.is_empty() {
        return state
            .store
            .prioritized_enhancement_jobs(&state.node_id, "", now)
            .await;
    }
    Ok(jobs)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadTurn {
    Levels,
    Audio,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl ReadTurn {
    fn other(self) -> Self {
        match self {
            Self::Levels => Self::Audio,
            Self::Audio => Self::Levels,
        }
    }

    /// Both readers share one preemptible slot. A failed attempt leaves
    /// the other reader a chance this tick. Only a start spends a turn.
    fn attempts(self, busy: bool) -> impl Iterator<Item = Self> {
        [self, self.other()]
            .into_iter()
            .take(if busy { 0 } else { 2 })
    }

    fn started<T, E: std::fmt::Display>(
        &mut self,
        reader: Self,
        result: Result<Option<T>, E>,
    ) -> Option<T> {
        match result {
            Ok(Some(task)) => {
                *self = reader.other();
                Some(task)
            }
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(%error, ?reader, "maintenance read demand unavailable");
                None
            }
        }
    }
}

/// Background turns at the maintenance boundary. The audio equivalence read
/// feeds playback decisions, as title scans and F+ fits do, so it takes every
/// other turn against that background work instead of waiting for the DV
/// backlog to empty. Viewer, prepared and admin dispatches are not turns.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BackgroundTurn {
    DecisionRead,
    TitleWork,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl BackgroundTurn {
    /// Whether this tick offers the decision read first. A title-work turn
    /// is spent by reaching the boundary, whether or not a title starts, so
    /// an empty DV queue cannot hold the decision read back.
    fn offer_decision_read(&mut self) -> bool {
        match self {
            Self::DecisionRead => true,
            Self::TitleWork => {
                *self = Self::DecisionRead;
                false
            }
        }
    }

    /// Only a started read spends the decision turn; a declined one lets
    /// background title work start in the same tick.
    fn decision_read_started(&mut self) {
        *self = Self::TitleWork;
    }
}

/// Listed stale-FEL titles one `Requalify` turn tries before the maintenance
/// walk gets the lane: the refused ones wait their backoff.
#[cfg(target_os = "linux")]
const REQUALIFY_TRIES_PER_TURN: usize = 8;

pub async fn run(state: ProbeDeps, shutdown: CancellationToken) {
    #[cfg(target_os = "linux")]
    title_work::initialize_native_fel_backend(&state).await;
    let boot = uuid::Uuid::new_v4().to_string();
    let mut cursor = None;
    let mut idle = crate::background_jobs::IdlePoll::new();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut title: Option<title_work::TitleTask> = None;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut title_cursor = plurx_core::store::dv_title_jobs::TitleMaintenanceCursor::default();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut prepared = title_work::PreparedCursor::default();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut prioritized_after = String::new();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut prefer_prioritized = true;
    // A stale-FEL title turn alternates with the maintenance walk, so an
    // encoder-class change (every FEL title stale) cannot starve the backlog.
    #[cfg(target_os = "linux")]
    let mut prefer_requalify = true;
    // The F+ fit shares the title lane: it starts only when no title scan
    // does, and either one yields to ordinary probes.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut refit: Option<refit_work::RefitTask> = None;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut refit_turns = refit_work::MethodTurns::default();
    // The DV levels pass is the lowest-priority occupant of the same lane: it
    // starts only when neither a title scan nor an F+ fit does, and yields to
    // all of them and to ordinary probes. The audio equivalence read runs in
    // the same slot but feeds decisions: it takes `background_turn` against
    // background title and F+ work and holds the lane against it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut levels: Option<levels_work::LevelsTask> = None;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut levels_after = 0;
    // Generated HDR10+ is below even the levels pass: a scan reads and
    // decodes a whole title, keeps its finished spans, and resumes after any
    // occupant above it has taken the lane.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut hdr10plus: Option<hdr10plus_work::Hdr10PlusTask> = None;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut hdr10plus_after = 0;
    // Start with DV levels, then give the other reader first refusal.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut read_turn = ReadTurn::Levels;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut background_turn = BackgroundTurn::DecisionRead;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut equivalence_cursor = equivalence_work::Cursor::default();
    #[cfg(target_os = "linux")]
    let mut live_title_after = 0;
    loop {
        if shutdown.is_cancelled() {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(work) = title.take() {
                work.stop().await;
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(work) = refit.take() {
                work.stop().await;
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(work) = levels.take() {
                work.stop().await;
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(work) = hdr10plus.take() {
                work.stop().await;
            }
            return;
        }
        // Beside the loop, never inside a turn: a turn holds the background
        // admission, which would keep a viewer waiting on a hung device.
        #[cfg(target_os = "linux")]
        if state.transcode.hdr10_passthrough_vaapi_recheck_due() {
            let transcode = Arc::clone(&state.transcode);
            drop(tokio::spawn(async move {
                transcode.recheck_hdr10_passthrough_vaapi().await;
            }));
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let mut yielded = false;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(work) = title.as_mut() {
            match work.should_yield(&state).await {
                Ok(true) => {
                    if let Some(work) = title.take() {
                        #[cfg(target_os = "linux")]
                        let requalified = work.requalified_title();
                        work.stop().await;
                        // Its reopen is queued again for this node: the next
                        // Requalify turn claims it before it lapses.
                        #[cfg(target_os = "linux")]
                        if let Some(file_id) = requalified {
                            state.transcode.fel_requalification_yielded(file_id);
                        }
                    }
                    // Revisit ordinary priority order after the child is reaped.
                    cursor = None;
                    yielded = true;
                }
                Ok(false) => {}
                Err(error) => tracing::warn!(%error,"title priority observation unavailable"),
            }
        }
        // An exact active playback request is considered before ordinary
        // probe pagination, including when that pagination has more pages.
        #[cfg(target_os = "linux")]
        if title.is_none() && !shutdown.is_cancelled() {
            let requested = state.transcode.playback_qualification_requested();
            let admission = box_background_work(|| {
                title_work::TitleTask::start(
                    &state,
                    &boot,
                    &mut title_cursor,
                    &mut live_title_after,
                    title_work::TitleDispatch::Playback,
                )
            });
            match drive_playback_admission(
                admission,
                requested,
                &mut refit,
                &mut levels,
                &mut hdr10plus,
                &shutdown,
            )
            .await
            {
                Some(Ok(work)) => title = work,
                Some(Err(error)) => {
                    tracing::warn!(%error,"playback qualification demand unavailable")
                }
                None => continue,
            }
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(work) = refit.as_mut() {
            match work.should_yield(&state).await {
                Ok(true) => {
                    if let Some(work) = refit.take() {
                        work.stop().await;
                    }
                    cursor = None;
                    yielded = true;
                }
                Ok(false) => {}
                Err(error) => tracing::warn!(%error,"F+ priority observation unavailable"),
            }
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(work) = levels.as_mut() {
            // A title scan or F+ fit that started this tick takes the lane,
            // as does any locally runnable ordinary probe.
            let yield_now = title.is_some()
                || refit.is_some()
                || work.should_yield(&state).await.unwrap_or_else(|error| {
                    tracing::warn!(%error, "DV levels priority observation unavailable");
                    false
                });
            if yield_now {
                if let Some(work) = levels.take() {
                    work.stop().await;
                }
                cursor = None;
                yielded = true;
            }
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(work) = hdr10plus.as_mut() {
            // Every other occupant of the lane, and any locally runnable
            // ordinary probe, takes it from a generation scan.
            let yield_now = title.is_some()
                || refit.is_some()
                || levels.is_some()
                || work.should_yield(&state).await.unwrap_or_else(|error| {
                    tracing::warn!(%error, "HDR10+ generation priority observation unavailable");
                    false
                });
            if yield_now {
                if let Some(work) = hdr10plus.take() {
                    work.stop().await;
                }
                cursor = None;
                yielded = true;
            }
        }
        // The most recent native title uses the same ordinary admission but
        // must not wait for the general probe cursor to finish a library pass.
        #[cfg(target_os = "linux")]
        if title.is_none() && refit.is_none() && !yielded && !shutdown.is_cancelled() {
            if let Some(file_id) = state.transcode.take_due_native_fel_prewarm() {
                match box_background_work(|| {
                    title_work::TitleTask::start(
                        &state,
                        &boot,
                        &mut title_cursor,
                        &mut live_title_after,
                        title_work::TitleDispatch::NativePrewarm(file_id),
                    )
                })
                .await
                {
                    Ok(work) => title = work,
                    Err(error) => tracing::warn!(%error, "native FEL prewarm demand unavailable"),
                }
            }
        }
        // A viewer's Prepare request, read before any tool capture: one
        // targeted title under ordinary admission, ahead of the maintenance
        // walk and behind live viewers, yielding to them as maintenance does.
        // A running levels or equivalence read holds that same single
        // background admission, so the request is deferred until the bounded
        // read ends. Stopping the read instead would let a request this node
        // cannot start (another node owns the scan) end a read every backoff.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if title.is_none() && refit.is_none() && !yielded && !shutdown.is_cancelled() {
            match prepared.next(state.store.as_ref(), now_ms()).await {
                Ok(Some(file_id)) => match box_background_work(|| {
                    title_work::TitleTask::start(
                        &state,
                        &boot,
                        &mut title_cursor,
                        #[cfg(target_os = "linux")]
                        &mut live_title_after,
                        title_work::TitleDispatch::Prepared(file_id),
                    )
                })
                .await
                {
                    Ok(Some(work)) => title = Some(work),
                    Ok(None) => prepared.defer(file_id),
                    Err(error) => {
                        prepared.defer(file_id);
                        tracing::warn!(%error, file_id, "prepared title demand unavailable");
                    }
                },
                Ok(None) => {}
                Err(error) => tracing::warn!(%error, "prepared titles unavailable"),
            }
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let ordinary_idle =
            title.is_none() && refit.is_none() && levels.is_none() && hdr10plus.is_none();
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let ordinary_idle = true;
        let published = if ordinary_idle {
            let published = match pass(&state, &boot, &mut cursor, &shutdown).await {
                Ok(published) => published,
                Err(error) => {
                    tracing::warn!(%error, "leaf probe pass failed");
                    false
                }
            };
            published
        } else {
            false
        };
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        // A running DV levels read does not hold this block back: title scans
        // and F+ fits feed decisions, the levels read only reports. (Every
        // start below takes the same single background admission, so while
        // any read runs they find none and wait for the next boundary.) A
        // running audio equivalence read feeds decisions too: background
        // starts are not even attempted against it, and admin priority waits
        // for it to finish, as it already waits for a running title scan.
        if title.is_none()
            && refit.is_none()
            && cursor.is_none()
            && !yielded
            && !published
            && !shutdown.is_cancelled()
        {
            // Admin priority applies at the ordinary maintenance boundary.
            // Leave a maintenance turn after a successful prioritized dispatch.
            if prefer_prioritized {
                match prioritized_enhancement_page(&state, &prioritized_after).await {
                    Ok(jobs) => {
                        let kinds = if jobs.first().is_some_and(|job| job.kind == JobKind::DvRefit)
                        {
                            [JobKind::DvRefit, JobKind::DvTitleScan]
                        } else {
                            [JobKind::DvTitleScan, JobKind::DvRefit]
                        };
                        for kind in kinds {
                            if !jobs.iter().any(|job| job.kind == kind) {
                                continue;
                            }
                            match kind {
                                JobKind::DvTitleScan => match box_background_work(|| {
                                    title_work::TitleTask::start(
                                        &state,
                                        &boot,
                                        &mut title_cursor,
                                        #[cfg(target_os = "linux")]
                                        &mut live_title_after,
                                        title_work::TitleDispatch::Prioritized(&jobs),
                                    )
                                })
                                .await
                                {
                                    Ok(work) => title = work,
                                    Err(error) => {
                                        tracing::warn!(%error, "prioritized title demand unavailable")
                                    }
                                },
                                JobKind::DvRefit => match box_background_work(|| {
                                    refit_work::RefitTask::start_prioritized(&state, &boot, &jobs)
                                })
                                .await
                                {
                                    Ok(work) => refit = work,
                                    Err(error) => {
                                        tracing::warn!(%error, "prioritized F+ demand unavailable")
                                    }
                                },
                                _ => {}
                            }
                            if title.is_some() || refit.is_some() {
                                break;
                            }
                        }
                        prioritized_after = title
                            .as_ref()
                            .map(|task| &task.job_id)
                            .or_else(|| refit.as_ref().map(|task| &task.job_id))
                            .or_else(|| jobs.last().map(|job| &job.id))
                            .cloned()
                            .unwrap_or_default();
                    }
                    Err(error) => {
                        tracing::warn!(%error, "prioritized enhancement work unavailable")
                    }
                }
            }
            prefer_prioritized = title.is_none() && refit.is_none();
            let mut decision_read = levels.as_ref().is_some_and(|work| work.feeds_decisions());
            let mut decision_offered = false;
            // Offered only on an empty slot: a running levels read keeps the
            // single background admission until it finishes or playback
            // qualification or an ordinary probe takes the lane.
            if title.is_none()
                && refit.is_none()
                && levels.is_none()
                && background_turn.offer_decision_read()
            {
                decision_offered = true;
                match equivalence_work::start(&state, &mut equivalence_cursor, &boot).await {
                    Ok(Some(task)) => {
                        background_turn.decision_read_started();
                        levels = Some(task);
                        decision_read = true;
                    }
                    Ok(None) => {}
                    Err(error) => tracing::warn!(%error, "audio equivalence demand unavailable"),
                }
            }
            // A stale-FEL title the stale pass listed: requested and claimed
            // in one turn, alternating with the maintenance walk so neither
            // starves the other. A turn that cannot start falls through. The
            // pass runs first, so a restarted node's first turn has a listing.
            #[cfg(target_os = "linux")]
            if title.is_none() && refit.is_none() && !decision_read {
                box_background_work(|| title_work::refresh_stale_fel_titles(&state)).await;
                if !prefer_requalify {
                    prefer_requalify = true;
                } else {
                    // A listed title whose disk has no free reader is refused
                    // and backs off; the next may be on a free disk, which
                    // the maintenance walk would otherwise take. Bounded, so
                    // a long listing on one busy disk cannot hold the loop.
                    for _ in 0..REQUALIFY_TRIES_PER_TURN {
                        let Some(file_id) = state.transcode.next_fel_requalification() else {
                            break;
                        };
                        match box_background_work(|| {
                            title_work::TitleTask::start(
                                &state,
                                &boot,
                                &mut title_cursor,
                                &mut live_title_after,
                                title_work::TitleDispatch::Requalify(file_id),
                            )
                        })
                        .await
                        {
                            Ok(work) => {
                                state
                                    .transcode
                                    .fel_requalification_turn(file_id, work.is_some());
                                prefer_requalify = work.is_none();
                                title = work;
                            }
                            Err(error) => {
                                state.transcode.fel_requalification_turn(file_id, false);
                                tracing::warn!(%error, file_id, "stale FEL title demand unavailable");
                                break;
                            }
                        }
                        // Started, or refused for the whole lane (a viewer
                        // took the node): another title would fare the same.
                        if title.is_some() || state.transcode.admit_dv_title(false).await.is_none()
                        {
                            break;
                        }
                    }
                }
            }
            if title.is_none() && refit.is_none() && !decision_read {
                match box_background_work(|| {
                    title_work::TitleTask::start(
                        &state,
                        &boot,
                        &mut title_cursor,
                        #[cfg(target_os = "linux")]
                        &mut live_title_after,
                        title_work::TitleDispatch::Maintenance,
                    )
                })
                .await
                {
                    Ok(work) => title = work,
                    Err(error) => tracing::warn!(%error,"title demand unavailable"),
                }
            }
            if title.is_none() && refit.is_none() && !decision_read {
                match refit_work::RefitTask::start(&state, &boot, &mut refit_turns).await {
                    Ok(work) => refit = work,
                    Err(error) => tracing::warn!(%error, "F+ demand unavailable"),
                }
            }
            let busy = title.is_some() || refit.is_some() || levels.is_some();
            // An equivalence start already offered this tick is not retried,
            // and one started here spends the background turn too.
            for reader in read_turn
                .attempts(busy)
                .filter(|reader| !(decision_offered && *reader == ReadTurn::Audio))
            {
                let result = match reader {
                    ReadTurn::Levels => {
                        levels_work::LevelsTask::start(&state, &mut levels_after, &boot).await
                    }
                    ReadTurn::Audio => {
                        equivalence_work::start(&state, &mut equivalence_cursor, &boot).await
                    }
                };
                if let Some(task) = read_turn.started(reader, result) {
                    if reader == ReadTurn::Audio {
                        background_turn.decision_read_started();
                    }
                    levels = Some(task);
                    break;
                }
            }
            if title.is_none() && refit.is_none() && levels.is_none() && hdr10plus.is_none() {
                match hdr10plus_work::Hdr10PlusTask::start(&state, &mut hdr10plus_after, &boot)
                    .await
                {
                    Ok(work) => hdr10plus = work,
                    Err(error) => tracing::warn!(%error, "HDR10+ generation demand unavailable"),
                }
            }
        }
        // Any title scan or F+ fit that started this tick takes the lane from
        // a levels read at once, so the lane never runs two children. With a
        // read running, only playback qualification can start here: every
        // other start needs the background admission the read holds.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if (title.is_some() || refit.is_some()) && levels.is_some() {
            if let Some(work) = levels.take() {
                work.stop().await;
            }
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if (title.is_some() || refit.is_some() || levels.is_some()) && hdr10plus.is_some() {
            if let Some(work) = hdr10plus.take() {
                work.stop().await;
            }
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let title_poll = async {
                match title.as_mut() {
                    Some(work) => work.work.as_mut().await,
                    None => std::future::pending().await,
                }
            };
            let refit_poll = async {
                match refit.as_mut() {
                    Some(work) => work.work.as_mut().await,
                    None => std::future::pending().await,
                }
            };
            let levels_poll = async {
                match levels.as_mut() {
                    Some(work) => work.work.as_mut().await,
                    None => std::future::pending().await,
                }
            };
            let hdr10plus_poll = async {
                match hdr10plus.as_mut() {
                    Some(work) => work.work.as_mut().await,
                    None => std::future::pending().await,
                }
            };
            // Viewer admission (and its wake hint) exists only on Linux.
            #[cfg(target_os = "linux")]
            let viewer_wake = state.jobs.title_viewer_wake();
            #[cfg(not(target_os = "linux"))]
            let viewer_wake = std::future::pending::<()>();
            tokio::select! {
                () = shutdown.cancelled() => {},
                () = viewer_wake => {},
                _ = title_poll => { title = None; },
                _ = refit_poll => { refit = None; },
                _ = levels_poll => { levels = None; },
                _ = hdr10plus_poll => { hdr10plus = None; },
                () = tokio::time::sleep(idle.after_completion(published)) => {},
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = tokio::time::sleep(idle.after_completion(published)) => {}
        }
    }
}

async fn pass(
    state: &ProbeDeps,
    boot: &str,
    cursor: &mut Option<CandidateCursor>,
    shutdown: &CancellationToken,
) -> Result<bool, StoreError> {
    let authority = state.jobs.execution_authority();
    if shutdown.is_cancelled() || !authority.may_execute_job(JobKind::MediaProbe).await {
        return Ok(false);
    }
    let mut page = state
        .store
        .job_candidates(CandidateQuery {
            node_id: state.node_id.clone(),
            kinds: vec![JobKind::MediaProbe],
            after: cursor.clone(),
            now_ms: now_ms(),
            limit: 128,
            admissible_only: false,
        })
        .await?;
    page.jobs
        .retain(|job| matches!(job.supported_payload(), Ok(JobPayload::MediaProbe { .. })));
    if page.jobs.is_empty() {
        *cursor = page.next;
        return Ok(false);
    }
    #[cfg(target_os = "linux")]
    let admission = state.transcode.admit_leaf_media_probe().await;
    // Two single-threaded probes at a time (`probe_parallelism`).
    #[cfg(not(target_os = "linux"))]
    let admission = state.transcode.admit_fragment(2).await;
    let Some(admission) = admission.map(Arc::new) else {
        return Ok(false); // Keep the incoming cursor on physical contention.
    };

    let deps = ProbePassDeps {
        store: &state.store,
        node_id: &state.node_id,
        worker: state.transcode.as_ref(),
        jobs: &state.jobs,
    };

    #[cfg(target_os = "linux")]
    {
        let Some(original) = crate::fragment_admission::OriginalDisposableSourceRead::register(
            Arc::clone(&admission),
        ) else {
            return Ok(false);
        };
        let cancel = original.cancellation();
        let pass = original.run(plurx_core::process::bounded::cancellable(
            cancel.clone(),
            run_admitted_probe_pass(&deps, boot, cursor, &cancel, authority, page, admission),
        ));
        tokio::pin!(pass);
        tokio::select! {
            biased;
            _ = shutdown.run_until_cancelled(state.transcode.playback_qualification_requested()) => {
                cancel.cancel();
                pass.await
            }
            result = &mut pass => result,
        }
    }
    #[cfg(not(target_os = "linux"))]
    run_admitted_probe_pass(&deps, boot, cursor, shutdown, authority, page, admission).await
}

/// Borrow only what the admitted pass needs. Each execution owns its progress
/// guard through settlement, including cancellation and early returns.
struct ProbePassDeps<'a> {
    store: &'a Arc<dyn plurx_core::store::Store>,
    node_id: &'a str,
    worker: &'a dyn crate::fragment_admission::FragmentWorker,
    jobs: &'a Arc<dyn ProbeJobs>,
}

async fn run_admitted_probe_pass(
    deps: &ProbePassDeps<'_>,
    boot: &str,
    cursor: &mut Option<CandidateCursor>,
    shutdown: &CancellationToken,
    authority: Arc<dyn ClusterJobAuthority>,
    page: CandidatePage,
    admission: Arc<crate::fragment_admission::FragmentAdmission>,
) -> Result<bool, StoreError> {
    if shutdown.is_cancelled() || !deps.worker.fragment_worker_idle(&admission) {
        return Ok(false);
    }
    // Reporter discovery may spawn a child, so it stays in the original read scope.
    let Some(pipeline) = probe::pipeline_digest().await else {
        return Ok(false);
    };
    let limit = admission.probe_parallelism();
    let mut work = Vec::with_capacity(limit);
    let mut interrupted = false;
    for candidate in page.jobs {
        if shutdown.is_cancelled() {
            interrupted = true;
            break;
        }
        let Ok(payload @ JobPayload::MediaProbe { .. }) = candidate.supported_payload() else {
            continue;
        };
        let JobPayload::MediaProbe {
            file_id,
            source_size,
            source_mtime,
            ref probe_digest,
            ..
        } = payload
        else {
            unreachable!()
        };
        if probe_digest != &pipeline {
            continue;
        }
        let file = match deps.store.get_file(file_id).await {
            Ok(Some(file)) => file,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(%error, "probe candidate read failed");
                interrupted = true;
                break;
            }
        };
        if shutdown.is_cancelled() {
            interrupted = true;
            break;
        }
        if file.size != source_size
            || file.mtime != source_mtime
            || snapshot(&file.path).await != Some((source_size, source_mtime))
        {
            continue;
        }
        if shutdown.is_cancelled()
            || !deps.worker.fragment_worker_idle(&admission)
            || !authority.may_execute_job(JobKind::MediaProbe).await
            || shutdown.is_cancelled()
        {
            interrupted = true;
            break;
        }
        let now = now_ms();
        let claimed = crate::background_jobs::claim_with_resolution(
            deps.store.as_ref(),
            &candidate,
            ClaimJob {
                job_id: candidate.id.clone(),
                expected_revision: candidate.revision,
                node_id: deps.node_id.to_owned(),
                boot_id: boot.into(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::MediaProbe,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            },
        )
        .await;
        let (job, deadline) = match claimed {
            Ok(Some(claimed)) => claimed,
            Ok(None) => continue, // Shared-domain contention creates no attempt.
            Err(error) => {
                tracing::warn!(%error, "probe claim failed");
                interrupted = true;
                break;
            }
        };
        let Some(token) = job.token.clone() else {
            interrupted = true;
            break;
        };
        let active = match crate::background_jobs::ActiveBackgroundJob::start(
            Arc::clone(deps.store),
            Arc::clone(&authority),
            token,
            deadline,
            JobKind::MediaProbe,
        )
        .await
        {
            Ok(active) => active,
            Err(error) => {
                tracing::warn!(%error, "probe heartbeat failed");
                interrupted = true;
                break;
            }
        };
        // Heartbeat starts immediately, even while a second claim is resolved.
        work.push(execute(
            deps,
            job,
            payload,
            file,
            active,
            Arc::clone(&admission),
            shutdown,
        ));
        if work.len() == limit {
            break;
        }
    }
    let had_work = !work.is_empty();
    // join_all deliberately does not short-circuit on a failed child. Every
    // child and heartbeat retires before the shared physical permit is freed.
    let results = futures_util::future::join_all(work).await;
    if had_work {
        *cursor = None;
    } else if !interrupted {
        *cursor = page.next;
    }
    Ok(had_work && !interrupted && results.into_iter().all(|published| published))
}

async fn execute(
    deps: &ProbePassDeps<'_>,
    job: plurx_core::store::background_jobs::BackgroundJob,
    payload: JobPayload,
    file: plurx_core::domain::MediaFile,
    active: crate::background_jobs::ActiveBackgroundJob,
    admission: Arc<crate::fragment_admission::FragmentAdmission>,
    shutdown: &CancellationToken,
) -> bool {
    let JobPayload::MediaProbe {
        source_size,
        source_mtime,
        ..
    } = payload
    else {
        return false;
    };
    let fence = active.fence();
    let cancel = fence.loss_token().child_token();
    let progress_guard = job.token.as_ref().map(|token| {
        Arc::clone(deps.jobs).start_probe_progress(token, file.id, file.size.max(0) as u64)
    });
    let progress = progress_guard
        .as_ref()
        .map(|guard| guard.as_ref() as &dyn AnalysisProgressSink);
    let source_version = if shutdown.is_cancelled() {
        None
    } else {
        crate::fragment_index_cluster::inspect_source(&file)
            .await
            .ok()
    };
    let probe_digest = match &payload {
        JobPayload::MediaProbe { probe_digest, .. } => probe_digest,
        _ => unreachable!(),
    };
    let work = run_source_admitted_probe(
        deps.worker,
        &admission,
        &cancel,
        shutdown,
        progress,
        &fence,
        || async {
            source_version.is_some()
                && crate::fragment_index_cluster::inspect_source(&file)
                    .await
                    .ok()
                    == source_version
                && probe::pipeline_digest().await.as_ref() == Some(probe_digest)
        },
        async {
            plurx_core::process::bounded::check_cancellation().map_err(|error| {
                ProbeError::Transient {
                    path: file.path.display().to_string(),
                    reason: error.to_string(),
                }
            })?;
            let input =
                crate::source_input::SourceInput::open_background(&file, fence.source_budget())
                    .await
                    .map_err(|reason| ProbeError::Transient {
                        path: file.path.display().to_string(),
                        reason,
                    })?;
            let result = plurx_core::process::source_lifetime::mediated(
                probe::probe_single_threaded(std::path::Path::new(input.url())),
            )
            .await;
            // FFprobe reads through the bridge: a failed source read reaches
            // it as truncated input, so its refusal is not a file verdict.
            let result = match result {
                Err(error) if error.is_file_verdict() && input.source_read_failed() => {
                    Err(ProbeError::Transient {
                        path: file.path.display().to_string(),
                        reason: format!("source read failed during probe: {error}"),
                    })
                }
                other => other,
            };
            input
                .close_and_wait()
                .await
                .map_err(|error| ProbeError::Transient {
                    path: file.path.display().to_string(),
                    reason: format!("joining probe source input: {error}"),
                })?;
            let mut result = result?;
            if source_version.is_none()
                || crate::fragment_index_cluster::inspect_source(&file)
                    .await
                    .ok()
                    != source_version
            {
                return Err(ProbeError::Transient {
                    path: file.path.display().to_string(),
                    reason: "source changed during admitted probe".into(),
                });
            }
            // The private capability URL deliberately has no media extension.
            // Preserve the catalog container classification from the real path.
            if let Some(raw) = result.raw_json.as_deref() {
                if let Ok(mut document) = serde_json::from_str::<serde_json::Value>(raw) {
                    if let Some(format) = document
                        .get_mut("format")
                        .and_then(serde_json::Value::as_object_mut)
                    {
                        format.insert(
                            "filename".into(),
                            serde_json::Value::String(file.path.to_string_lossy().into_owned()),
                        );
                    }
                    result.raw_json = serde_json::to_string(&document).ok();
                }
            }
            result.container = file
                .path
                .extension()
                .and_then(|value| value.to_str())
                .map(str::to_lowercase);
            Ok(result)
        },
    );
    #[cfg(target_os = "linux")]
    let result = {
        tokio::pin!(work);
        tokio::select! {
            biased;
            () = shutdown.cancelled() => {
                cancel.cancel();
                work.await
            }
            result = &mut work => result,
        }
    };
    #[cfg(not(target_os = "linux"))]
    let result = work.await;
    // The original child and source bridge have settled before publication or yield.
    let source_current = !cancel.is_cancelled()
        && !shutdown.is_cancelled()
        && snapshot(&file.path).await == Some((source_size, source_mtime));
    let mut published = false;
    let settlement = if cancel.is_cancelled() || shutdown.is_cancelled() {
        None
    } else if !source_current {
        Some(JobSettlement::Stop {
            error_code: "probe_source_changed".into(),
        })
    } else {
        match result {
            Ok(probe) => {
                let output = ProbeOutput {
                    source: payload,
                    probe,
                };
                if serde_json::to_vec(&output)
                    .map_or(true, |bytes| bytes.len() > MAX_PROBE_RESULT_BYTES)
                {
                    Some(JobSettlement::Stop {
                        error_code: "probe_result_too_large".into(),
                    })
                } else {
                    if let Some(progress) = progress {
                        progress.stage("publishing");
                    }
                    match fence.publish_probe(output).await {
                        Ok(true) => {
                            published = true;
                            None
                        }
                        Ok(false) => Some(JobSettlement::Stop {
                            error_code: "probe_coordinator_changed".into(),
                        }),
                        Err(error) => {
                            tracing::warn!(%error,"probe publication unavailable");
                            Some(JobSettlement::Retry {
                                error_code: "probe_publish_failed".into(),
                                not_before_ms: now_ms().saturating_add(30_000),
                            })
                        }
                    }
                }
            }
            // FFprobe ran to completion on reads that all succeeded and
            // refused this exact file. The verdict settles this generation
            // (the next coordinator pass or a changed file enqueues anew);
            // retrying it only keeps every waiter (an admin reanalyze, a scan
            // page) queued to its deadline.
            Err(error) if error.is_file_verdict() => {
                tracing::warn!(job=job.id,%error,"leaf probe refused the file");
                Some(JobSettlement::Fail {
                    error_code: "probe_refused".into(),
                })
            }
            Err(error) => {
                tracing::warn!(job=job.id,%error,"leaf probe failed");
                Some(JobSettlement::Retry {
                    error_code: "probe_failed".into(),
                    not_before_ms: now_ms().saturating_add(crate::background_jobs::retry_delay_ms(
                        &job.id,
                        job.failed_attempts,
                    )),
                })
            }
        }
    };
    let settlement = if !published && (cancel.is_cancelled() || shutdown.is_cancelled()) {
        Some(JobSettlement::Yield {
            error_code: Some("worker_interrupted".into()),
            not_before_ms: now_ms().saturating_add(5000),
            checkpoint: None,
        })
    } else {
        settlement
    };
    if let Some(settlement) = settlement {
        if let Err(error) = fence.settle(settlement).await {
            tracing::warn!(%error,"probe settlement unavailable");
        }
    }
    active.finish().await;
    published
}

/// Cancellation is observed while awaiting the child, never by dropping its
/// collector. Cooperative completion joins the original child and pipes.
/// Abrupt Drop retains the original admission in their actual cleanup tasks
/// and persistently fences readiness as Unknown; it proves no native absence.
/// Non-Linux source scans and cancellation tests use this runner. Linux
/// source scans use the pause controller in `run_source_admitted_probe`.
#[cfg(any(test, feature = "test-support", not(target_os = "linux")))]
async fn run_admitted_probe<F, T, E>(
    worker: &dyn crate::fragment_admission::FragmentWorker,
    admission: &Arc<crate::fragment_admission::FragmentAdmission>,
    cancel: &CancellationToken,
    shutdown: &CancellationToken,
    progress: Option<&dyn AnalysisProgressSink>,
    work: F,
) -> Result<T, E>
where
    F: std::future::Future<Output = Result<T, E>>,
{
    if shutdown.is_cancelled() || !worker.fragment_worker_idle(admission) {
        cancel.cancel();
    }
    // Coercion shares the SAME admitted Arc; it creates no replacement owner.
    let keeper: Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper> = admission.clone();
    let work = plurx_core::process::bounded::with_original_work_keeper(
        keeper,
        plurx_core::process::bounded::cancellable(cancel.clone(), work),
    );
    tokio::pin!(work);
    loop {
        tokio::select! {
            result = &mut work => return result,
            () = tokio::time::sleep(Duration::from_millis(250)) => {
                if shutdown.is_cancelled() || !worker.fragment_worker_idle(admission) { cancel.cancel(); }
                if let Some(progress) = progress { progress.keep_fresh(); }
            }
        }
    }
}

/// What an owned source scan does when foreground work needs the CPU or the
/// heavy lane it holds.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CapacityPolicy {
    /// Cancel and reap: the work restarts from its own checkpoint, if any.
    Cancel,
    /// Stop the children and give the CPU permit back until the node is idle
    /// again, then continue the same process: for whole-file scans that
    /// cannot checkpoint, so a viewer never costs them a re-read. The heavy
    /// lane stays held, so a viewer's qualification that needs it cancels
    /// instead ([`crate::transcode::TranscodeManager::background_park_refused`]).
    Park,
}

/// How long a capacity park may wait for its children to stop (a thread in
/// an uninterruptible NFS read) before it falls back to cancel-and-reap, so
/// a viewer never waits longer than before.
#[cfg(target_os = "linux")]
const PARK_STOP_GRACE: Duration = Duration::from_secs(5);

/// Source pressure suspends the exact owned scan; CPU/GPU preemption keeps
/// the ordinary cancel-and-reap policy here, and parks the scan in
/// [`run_source_admitted_parkable`]. The ledger, never the notification,
/// authorizes slot release/reacquisition under the existing job fence.
#[expect(
    clippy::too_many_arguments,
    reason = "owned scan retains both physical and durable controls plus source/tool identity validation"
)]
pub fn run_source_admitted_probe<'a, F, T, E, V, VF>(
    transcode: &'a dyn crate::fragment_admission::FragmentWorker,
    admission: &'a Arc<crate::fragment_admission::FragmentAdmission>,
    cancel: &'a CancellationToken,
    shutdown: &'a CancellationToken,
    progress: Option<&'a dyn AnalysisProgressSink>,
    fence: &'a crate::background_jobs::JobFence,
    validate_resume: V,
    work: F,
) -> impl std::future::Future<Output = Result<T, E>> + 'a
where
    F: std::future::Future<Output = Result<T, E>> + 'a,
    V: Fn() -> VF + 'a,
    VF: std::future::Future<Output = bool> + 'a,
    T: 'a,
    E: 'a,
{
    // A plain fn, not an async one: an async wrapper would hold the work a
    // second time beside the future it forwards to (rust-lang/rust#62958).
    run_source_admitted(
        transcode,
        admission,
        cancel,
        shutdown,
        progress,
        fence,
        validate_resume,
        work,
        CapacityPolicy::Cancel,
    )
}

/// [`run_source_admitted_probe`], except that foreground CPU demand parks the
/// scan ([`CapacityPolicy::Park`]) instead of cancelling it. An upgrade, a
/// qualification waiting for the heavy lane, shutdown, an exhausted pause
/// budget or a stop that is not verified within [`PARK_STOP_GRACE`] still
/// cancel.
#[expect(
    clippy::too_many_arguments,
    reason = "owned scan retains both physical and durable controls plus source/tool identity validation"
)]
pub(crate) fn run_source_admitted_parkable<'a, F, T, E, V, VF>(
    transcode: &'a dyn crate::fragment_admission::FragmentWorker,
    admission: &'a Arc<crate::fragment_admission::FragmentAdmission>,
    cancel: &'a CancellationToken,
    shutdown: &'a CancellationToken,
    progress: Option<&'a dyn AnalysisProgressSink>,
    fence: &'a crate::background_jobs::JobFence,
    validate_resume: V,
    work: F,
) -> impl std::future::Future<Output = Result<T, E>> + 'a
where
    F: std::future::Future<Output = Result<T, E>> + 'a,
    V: Fn() -> VF + 'a,
    VF: std::future::Future<Output = bool> + 'a,
    T: 'a,
    E: 'a,
{
    // A plain fn, not an async one: an async wrapper would hold the work a
    // second time beside the future it forwards to (rust-lang/rust#62958).
    run_source_admitted(
        transcode,
        admission,
        cancel,
        shutdown,
        progress,
        fence,
        validate_resume,
        work,
        CapacityPolicy::Park,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "owned scan retains both physical and durable controls plus source/tool identity validation"
)]
async fn run_source_admitted<F, T, E, V, VF>(
    transcode: &dyn crate::fragment_admission::FragmentWorker,
    admission: &Arc<crate::fragment_admission::FragmentAdmission>,
    cancel: &CancellationToken,
    shutdown: &CancellationToken,
    progress: Option<&dyn AnalysisProgressSink>,
    fence: &crate::background_jobs::JobFence,
    validate_resume: V,
    work: F,
    capacity: CapacityPolicy,
) -> Result<T, E>
where
    F: std::future::Future<Output = Result<T, E>>,
    V: Fn() -> VF,
    VF: std::future::Future<Output = bool>,
{
    let source_budget = fence.source_budget();
    // Box the budgeted work before the adapters below. Each of them
    // (cancellable, pausable, the work keeper, the select loop) takes its
    // future by value, and an async fn keeps the moved argument beside the
    // wrapped copy (rust-lang/rust#62958). Held inline, the work multiplied
    // through this stack into a 939 KiB title future and a 1.3 MiB poll
    // frame, which overflowed 2 MiB daemon workers.
    let work = Box::pin(crate::background_jobs::budgeted(
        Arc::clone(&source_budget),
        work,
    ));
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (fence, validate_resume, capacity);
        run_admitted_probe(transcode, admission, cancel, shutdown, progress, work).await
    }
    #[cfg(target_os = "linux")]
    {
        use plurx_core::process::bounded::{SourcePauseController, SourcePausePhase};
        let control = SourcePauseController::new_slot_gated(Duration::from_secs(18 * 60 * 60));
        let _pause_binding = source_budget.bind_pause_controller(control.clone());
        // Close the claim-to-first-read race before polling the producer. An
        // empty scope can acknowledge source quiescence without spawning.
        if !fence.source_may_continue().await.unwrap_or(false) {
            fence.source_budget().invalidate_grant();
            control.request_pause();
        }
        let keeper =
            plurx_core::process::bounded::original_keeper().unwrap_or_else(|| admission.clone());
        let work = plurx_core::process::bounded::with_original_work_keeper(
            keeper,
            plurx_core::process::bounded::pausable(
                control.clone(),
                plurx_core::process::bounded::cancellable(cancel.clone(), work),
            ),
        );
        tokio::pin!(work);
        let mut source_paused = false;
        let mut pacing_hold = false;
        let mut finite_hold_only = false;
        let mut finite_hold_pressure_revision = None;
        // A capacity park asked for (`Some`, since when) and not yet undone.
        let mut capacity_hold: Option<std::time::Instant> = None;
        loop {
            let busy = !transcode.fragment_worker_idle(admission);
            if shutdown.is_cancelled()
                || control.pause_budget_exhausted()
                || (busy
                    && (capacity == CapacityPolicy::Cancel || transcode.background_park_refused()))
            {
                cancel.cancel();
            } else if busy && capacity_hold.is_none() && !cancel.is_cancelled() {
                capacity_hold = Some(std::time::Instant::now());
                control.request_pause();
            }
            let observation = control.observation();
            if let Some(since) = capacity_hold.filter(|_| !cancel.is_cancelled()) {
                if observation.phase == SourcePausePhase::Paused {
                    // Verified stopped. While parked the hold is not active
                    // execution (credit stops only while this owner
                    // reacquires, below).
                    if admission.is_parked() {
                        control.confirm_capacity_hold(observation.revision);
                    } else if busy {
                        // Give the viewer the CPU now, before any Store
                        // round trip.
                        if transcode.park_fragment(admission) {
                            control.confirm_capacity_hold(observation.revision);
                            tracing::info!(
                                pause_revision = observation.revision,
                                "owned source scan parked for foreground capacity"
                            );
                        } else {
                            cancel.cancel();
                        }
                    }
                } else if busy && since.elapsed() >= PARK_STOP_GRACE {
                    tracing::info!(
                        "owned source scan did not stop in time for foreground capacity; cancelling"
                    );
                    cancel.cancel();
                }
            }
            if observation.phase == SourcePausePhase::Paused
                && !source_paused
                && !cancel.is_cancelled()
            {
                match fence.pause_source().await {
                    Ok(true) => {
                        source_paused = true;
                        #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
                        source_budget.record_test_pause_ack(&control, observation.revision);
                        if finite_hold_pressure_revision
                            != Some(crate::source_custody::source_pressure_changed().revision())
                        {
                            // A foreground change may have occurred while
                            // this owner awaited the pause Store RPC.
                            finite_hold_only = false;
                        }
                        if finite_hold_only && control.quota_waiters() != 0 {
                            // Physical stop was proved before the RPC. Only
                            // its acknowledgement plus a live finite wait
                            // may begin active-time credit.
                            if !control.confirm_pause_slot(observation.revision) {
                                cancel.cancel();
                            }
                        }
                        tracing::debug!(
                            pause_revision = observation.revision,
                            source_pacing_hold = pacing_hold,
                            "owned source scan paused with its claim retained"
                        );
                    }
                    _ => cancel.cancel(),
                }
            }
            if source_paused
                && source_budget.pacing_waiters() != 0
                && control.quota_waiters() != 0
                && !cancel.is_cancelled()
            {
                // This pass asks for no reader, so an earlier refusal earns
                // nothing more. A parked job is still held by the viewer.
                if !admission.is_parked() {
                    control.end_capacity_hold();
                }
                let pressure = crate::source_custody::source_pressure_changed();
                if finite_hold_only && finite_hold_pressure_revision == Some(pressure.revision()) {
                    control.confirm_pause_slot(observation.revision);
                } else {
                    // A global projection notification may belong to another
                    // domain. Stop credit before the Store query; the same
                    // fence and a stable notification revision can restore
                    // this finite hold while the process remains stopped.
                    match revalidate_finite_source_hold(
                        &control,
                        observation.revision,
                        || source_budget.pacing_waiters() != 0,
                        || pressure.revision(),
                        || async { fence.source_may_continue().await.unwrap_or(false) },
                    )
                    .await
                    {
                        Ok(revision) => {
                            finite_hold_pressure_revision = revision;
                            finite_hold_only = revision.is_some();
                        }
                        Err(()) => cancel.cancel(),
                    }
                }
            }
            if source_paused
                && source_budget.pacing_waiters() == 0
                && !cancel.is_cancelled()
                && !(capacity_hold.is_some() && busy)
            {
                // Validation and slot reacquisition are store/authority work,
                // never a finite service hold. The child remains stopped.
                control.suspend_pause_credit(observation.revision);
                control.end_capacity_hold();
                if !transcode.try_unpark_fragment(admission).await {
                    // Capacity was taken again before this owner got its CPU
                    // back: stay parked and stopped. Nothing was touched on
                    // the Store or the source, so a retry costs nothing.
                    control.confirm_capacity_hold(observation.revision);
                } else if !validate_resume().await {
                    cancel.cancel();
                } else if ask_for_reader(fence, &control, observation.revision).await {
                    fence.source_budget().invalidate_grant();
                    if !control.resume(observation.revision) {
                        cancel.cancel();
                    } else {
                        source_paused = false;
                        finite_hold_only = false;
                        finite_hold_pressure_revision = None;
                        tracing::debug!(
                            pause_ms = observation.paused_for.as_millis(),
                            source_pacing_hold = pacing_hold,
                            timing_class = if pacing_hold {
                                "source_paced"
                            } else {
                                "source_pressure"
                            },
                            "owned source scan resumed after source-slot reacquisition"
                        );
                        pacing_hold = false;
                        if capacity_hold.take().is_some() {
                            tracing::info!(
                                pause_ms = observation.paused_for.as_millis(),
                                "owned source scan resumed after foreground capacity returned"
                            );
                        }
                    }
                }
            }
            tokio::select! {
                result = &mut work => {
                    // A completed/no-child stage cannot let the next stage
                    // access source while this same claim's slot is paused.
                    while (source_paused || admission.is_parked()) && !cancel.is_cancelled() {
                        control.suspend_pause_credit(control.observation().revision);
                        control.end_capacity_hold();
                        let busy = !transcode.fragment_worker_idle(admission);
                        if shutdown.is_cancelled()
                            || control.pause_budget_exhausted()
                            || (busy
                                && (capacity == CapacityPolicy::Cancel
                                    || transcode.background_park_refused()))
                            || (!busy && !validate_resume().await)
                        {
                            cancel.cancel();
                            break;
                        }
                        if busy && !admission.is_parked() && !transcode.park_fragment(admission) {
                            // No child runs between stages, so this stage is
                            // stopped by construction: lend the viewer its CPU
                            // rather than hold it while waiting for a slot.
                            cancel.cancel();
                            break;
                        }
                        // A parked stage that finished keeps its result and
                        // waits, stopped, for the capacity the next stage
                        // uses: the CPU first, then the source slot.
                        if !busy
                            && transcode.try_unpark_fragment(admission).await
                            && (!source_paused
                                || ask_for_reader(fence, &control, control.observation().revision)
                                    .await)
                        {
                            control.resume(control.observation().revision);
                            break;
                        }
                        if let Some(progress) = progress {
                            progress.keep_fresh();
                        }
                        tokio::select! {
                            ()=cancel.cancelled()=>{},
                            ()=crate::source_custody::source_pressure_changed().notified()=>{},
                            ()=tokio::time::sleep(Duration::from_millis(250))=>{},
                        }
                    }
                    return result;
                },
                ()=crate::source_custody::source_pressure_changed().notified()=>{
                    if source_paused {
                        // This notification is not finite-byte evidence.
                        // Recheck the same fence on the next owner iteration.
                        finite_hold_only = false;
                        finite_hold_pressure_revision = None;
                        control.suspend_pause_credit(control.observation().revision);
                    }
                },
                ()=tokio::time::sleep(Duration::from_millis(250))=>{},
            }
            if !cancel.is_cancelled() {
                let paced = source_budget.pacing_waiters() != 0;
                if !source_paused {
                    let pressure_revision =
                        crate::source_custody::source_pressure_changed().revision();
                    let pressure = !fence.source_may_continue().await.unwrap_or(false)
                        || crate::source_custody::source_pressure_changed().revision()
                            != pressure_revision;
                    if pressure || paced {
                        pacing_hold |= paced;
                        if control.observation().phase == SourcePausePhase::Running {
                            finite_hold_only = paced && !pressure;
                            finite_hold_pressure_revision =
                                finite_hold_only.then_some(pressure_revision);
                        } else if pressure {
                            finite_hold_only = false;
                            finite_hold_pressure_revision = None;
                        }
                        if pressure && control.observation().phase == SourcePausePhase::Running {
                            source_budget.invalidate_grant();
                        }
                        control.request_pause();
                    }
                }
            }
            if let Some(progress) = progress {
                progress.keep_fresh();
            }
        }
    }
}

/// Ask for the reader a stopped job gave up. Refused means that a viewer,
/// another reader or another kind's turn is in the way, possibly for longer
/// than the job's whole time limit. The child is stopped, so from the refusal
/// to the next ask is not its active time; the pause budget still bounds the
/// wait. An ask that got no answer earns nothing.
#[cfg(target_os = "linux")]
async fn ask_for_reader(
    fence: &crate::background_jobs::JobFence,
    control: &plurx_core::process::bounded::SourcePauseController,
    revision: u64,
) -> bool {
    match fence.resume_source().await {
        Ok(resumed) => {
            if !resumed {
                control.confirm_capacity_hold(revision);
            }
            resumed
        }
        Err(_) => false,
    }
}

/// The owner has already received its pause RPC acknowledgement. Recheck the
/// same fence before restoring finite-hold credit after a pressure signal.
/// The authority RPC and any uncertain interval remain active execution time.
#[cfg(target_os = "linux")]
async fn revalidate_finite_source_hold<Live, Revision, Check, CheckFuture>(
    control: &plurx_core::process::bounded::SourcePauseController,
    pause_revision: u64,
    finite_wait_live: Live,
    pressure_revision: Revision,
    may_continue: Check,
) -> Result<Option<u64>, ()>
where
    Live: Fn() -> bool,
    Revision: Fn() -> u64,
    Check: FnOnce() -> CheckFuture,
    CheckFuture: std::future::Future<Output = bool>,
{
    use plurx_core::process::bounded::SourcePausePhase;
    control.suspend_pause_credit(pause_revision);
    let before = pressure_revision();
    let permitted = may_continue().await;
    let observation = control.observation();
    if !permitted
        || pressure_revision() != before
        || !finite_wait_live()
        || control.quota_waiters() == 0
        || observation.revision != pause_revision
        || observation.phase != SourcePausePhase::Paused
    {
        return Ok(None);
    }
    if !control.confirm_pause_slot(pause_revision) {
        return Err(());
    }
    if pressure_revision() != before || !finite_wait_live() || control.quota_waiters() == 0 {
        control.suspend_pause_credit(pause_revision);
        return Ok(None);
    }
    Ok(Some(before))
}

#[cfg(feature = "test-support")]
#[path = "source_probe/daemon_tests.rs"]
#[doc(hidden)]
pub mod daemon_tests;

#[cfg(all(
    feature = "test-support",
    any(target_os = "linux", target_os = "macos")
))]
#[doc(hidden)]
pub use levels_work::the_levels_read_is_admitted_and_releases_its_admission;
#[cfg(all(
    feature = "test-support",
    any(target_os = "linux", target_os = "macos")
))]
#[doc(hidden)]
pub use refit_work::tests as refit_daemon_tests;

#[cfg(all(feature = "test-support", target_os = "linux"))]
#[doc(hidden)]
pub use title_work::tests as title_daemon_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn audio_and_levels_alternate_only_on_started_reads() {
        use ReadTurn::{Audio, Levels};
        let mut turn = Levels;
        for expected in [Levels, Audio, Levels, Audio] {
            let mut attempts = turn.attempts(false);
            let first = attempts.next().expect("first reader");
            assert_eq!(first, expected);
            assert_eq!(
                turn.started(first, Ok::<_, &str>(Some(first))),
                Some(expected)
            );
        }
        for blocked in [Levels, Audio] {
            turn = blocked;
            let order = turn.attempts(false).collect::<Vec<_>>();
            assert_eq!(order, [blocked, blocked.other()]);
            assert_eq!(turn.started::<u8, &str>(blocked, Ok(None)), None);
            assert_eq!(turn.started::<u8, _>(blocked, Err("unavailable")), None);
            assert_eq!(turn, blocked);
            assert_eq!(turn.started(order[1], Ok::<_, &str>(Some(1))), Some(1));
            assert_eq!(turn, blocked);
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_busy_probe_lane_never_dispatches_or_spends_a_read_turn() {
        for turn in [ReadTurn::Audio, ReadTurn::Levels] {
            assert_eq!(turn.attempts(true).next(), None);
            assert_eq!(turn.attempts(false).next(), Some(turn));
        }
    }

    /// One maintenance-boundary tick as `run` takes it: the decision read is
    /// offered first on its turn and holds the lane once started; otherwise
    /// background title work starts if any is queued.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[derive(Debug, PartialEq, Eq)]
    enum Started {
        DecisionRead,
        Title,
        Nothing,
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn boundary_tick(
        turn: &mut BackgroundTurn,
        decision_demand: bool,
        title_demand: bool,
    ) -> Started {
        if turn.offer_decision_read() && decision_demand {
            turn.decision_read_started();
            return Started::DecisionRead;
        }
        if title_demand {
            Started::Title
        } else {
            Started::Nothing
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_dv_title_backlog_cannot_starve_the_decision_read() {
        // Every tick here is a free lane: the previous occupant finished.
        let mut turn = BackgroundTurn::DecisionRead;
        let ticks = (0..8)
            .map(|_| boundary_tick(&mut turn, true, true))
            .collect::<Vec<_>>();
        use Started::{DecisionRead, Title};
        assert_eq!(
            ticks,
            [
                DecisionRead,
                Title,
                DecisionRead,
                Title,
                DecisionRead,
                Title,
                DecisionRead,
                Title
            ]
        );
        // Started behind a title: the very next free lane is the read's.
        let mut turn = BackgroundTurn::TitleWork;
        assert_eq!(boundary_tick(&mut turn, true, true), Title);
        assert_eq!(boundary_tick(&mut turn, true, true), DecisionRead);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_declined_decision_read_spends_no_turn_and_lets_a_title_start() {
        let mut turn = BackgroundTurn::DecisionRead;
        for _ in 0..4 {
            assert_eq!(boundary_tick(&mut turn, false, true), Started::Title);
            assert_eq!(turn, BackgroundTurn::DecisionRead);
        }
        // Demand arriving later is served on the next free lane.
        assert_eq!(boundary_tick(&mut turn, true, true), Started::DecisionRead);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_empty_title_queue_does_not_hold_the_decision_read_back() {
        let mut turn = BackgroundTurn::DecisionRead;
        assert_eq!(boundary_tick(&mut turn, true, false), Started::DecisionRead);
        // The title turn passes even though no title starts.
        assert_eq!(boundary_tick(&mut turn, true, false), Started::Nothing);
        assert_eq!(boundary_tick(&mut turn, true, false), Started::DecisionRead);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_idle_lane_equivalence_read_spends_the_background_turn() {
        // The idle filler (`ReadTurn::Audio`) started a read with no title
        // demand; title demand arriving next gets the following boundary.
        let mut turn = BackgroundTurn::DecisionRead;
        turn.decision_read_started();
        assert_eq!(boundary_tick(&mut turn, true, true), Started::Title);
        assert_eq!(boundary_tick(&mut turn, true, true), Started::DecisionRead);
    }

    #[test]
    fn probe_loop_can_be_spawned_by_the_http_server() {
        fn spawnable<F: std::future::Future<Output = ()> + Send + 'static>(
            _: impl FnOnce(ProbeDeps, CancellationToken) -> F,
        ) {
        }
        spawnable(run);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn playback_admission_reaps_the_fit_that_owns_its_lane() {
        let lane = Arc::new(tokio::sync::Semaphore::new(1));
        let held = Arc::clone(&lane).acquire_owned().await.expect("fit lane");
        let cancel = CancellationToken::new();
        let stopped = cancel.clone();
        let (reaped, observed) = tokio::sync::oneshot::channel();
        let fit = async move {
            stopped.cancelled().await;
            drop(held);
            reaped.send(()).expect("reap observed");
            true
        };
        let mut refit = Some(refit_work::RefitTask::owned_lane_fixture(
            Box::pin(fit),
            cancel,
        ));
        let (waiters, mut pressure) = tokio::sync::watch::channel(0usize);
        let admission = async {
            waiters.send_replace(1);
            lane.acquire_owned()
                .await
                .expect("qualified successor lane")
        };
        let requested = async {
            pressure.wait_for(|n| *n > 0).await.expect("pressure");
        };
        let shutdown = CancellationToken::new();
        let admitted = tokio::time::timeout(
            Duration::from_secs(1),
            drive_playback_admission(
                admission, requested, &mut refit, &mut None, &mut None, &shutdown,
            ),
        )
        .await
        .expect("admission cannot wait behind an unpolled fit")
        .expect("not shut down");
        observed
            .await
            .expect("fit physically completed before successor");
        assert!(refit.is_none());
        drop(admitted);
    }

    /// An HDR10+ generation scan holds the node's heavy permit for its turn.
    /// A playback admission waiting for that permit retires the scan (its
    /// progress is kept) instead of waiting out the turn behind a future
    /// nobody polls.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn playback_admission_reaps_the_hdr10plus_scan_that_holds_the_permit() {
        let heavy = Arc::new(tokio::sync::Semaphore::new(1));
        let held = Arc::clone(&heavy)
            .acquire_owned()
            .await
            .expect("scan permit");
        let cancel = CancellationToken::new();
        let stopped = cancel.clone();
        let (reaped, observed) = tokio::sync::oneshot::channel();
        let scan = async move {
            stopped.cancelled().await;
            drop(held);
            reaped.send(()).expect("reap observed");
            true
        };
        let mut hdr10plus = Some(hdr10plus_work::Hdr10PlusTask::owned_lane_fixture(
            Box::pin(scan),
            cancel,
        ));
        let (waiters, mut pressure) = tokio::sync::watch::channel(0usize);
        let admission = async {
            waiters.send_replace(1);
            heavy
                .acquire_owned()
                .await
                .expect("qualified successor permit")
        };
        let requested = async {
            pressure.wait_for(|n| *n > 0).await.expect("pressure");
        };
        let shutdown = CancellationToken::new();
        let admitted = tokio::time::timeout(
            Duration::from_secs(1),
            drive_playback_admission(
                admission,
                requested,
                &mut None,
                &mut None,
                &mut hdr10plus,
                &shutdown,
            ),
        )
        .await
        .expect("admission cannot wait behind an unpolled scan")
        .expect("not shut down");
        observed
            .await
            .expect("scan physically completed before successor");
        assert!(hdr10plus.is_none());
        drop(admitted);
    }

    use plurx_core::store::{SqliteStore, Store};
    use plurx_core::transcode::{EncoderCaps, Pipeline};

    #[cfg(unix)]
    #[tokio::test]
    async fn abruptly_dropped_probe_keeps_original_admission_then_stays_unknown() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        store
            .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "2")
            .await
            .expect("budget");
        let dir = crate::test_tempdir().expect("scratch");
        let monitor = plurx_core::cluster::migration::status::ReplicationMonitor::sqlite();
        let serving = crate::serving_fence::ServingFence::new(monitor.metrics_handle());
        let manager = Arc::new(
            crate::transcode::TranscodeManager::new(
                store,
                dir.path().into(),
                EncoderCaps::default(),
                Pipeline::Cpu,
            )
            .with_serving_authority(serving.authority()),
        );
        let admission = Arc::new(manager.admit_fragment(1).await.expect("original admission"));
        let weak = Arc::downgrade(&admission);
        let marker = dir.path().join("original-probe.pid");
        let original = {
            let manager = Arc::clone(&manager);
            let admission = Arc::clone(&admission);
            let marker = marker.clone();
            tokio::spawn(async move {
                run_admitted_probe(
                    manager.as_ref(),
                    &admission,
                    &CancellationToken::new(),
                    &CancellationToken::new(),
                    None,
                    async {
                        plurx_core::process::bounded::output(
                            "/bin/sh",
                            &[
                                "-c".into(),
                                "echo $$ > \"$1\"; exec sleep 60".into(),
                                "probe".into(),
                                marker.into_os_string(),
                            ],
                            Duration::from_secs(65),
                            1024,
                            plurx_core::process::ChildWork::background(
                                "original probe keeper regression",
                            ),
                        )
                        .await
                        .map_err(|error| plurx_core::error::ProbeError::Spawn(error.to_string()))?;
                        Ok::<plurx_core::domain::ProbeResult, plurx_core::error::ProbeError>(
                            Default::default(),
                        )
                    },
                )
                .await
            })
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            while !marker.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("actual original child entered");
        // Original caller + task caller + task-local scope + collector + child
        // and both pipes share this exact allocation. No replacement admission.
        assert!(Arc::strong_count(&admission) >= 7);
        drop(admission);
        original.abort();
        assert!(original
            .await
            .expect_err("original collector cancelled")
            .is_cancelled());
        // The last native/pipe keeper may disappear only after its original
        // task closes its descriptor or completes its original reaper wait.
        tokio::time::timeout(Duration::from_secs(5), async {
            while weak.upgrade().is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("all original keeper tasks completed");
        assert!(
            !manager.original_legacy_drain_counts().1,
            "actual heavy permit released"
        );
        let (_, inventory, status) = serving
            .restart_drain_status_with_owned_work(0, || async {
                panic!("abrupt cleanup uncertainty cannot be cleared by an empty inventory")
            })
            .await;
        assert!(matches!(
            inventory,
            crate::serving_fence::OwnedWorkInventory::Unknown {
                reason: crate::serving_fence::OwnedWorkUnknown::NativeCleanupUncertain {
                    collector_dropped: true,
                    ..
                }
            }
        ));
        assert!(!status.drained);
        // Uncertain native cleanup holds restart drain and shutdown, not open
        // intake (49ca20583): new work enters through its own resource checks,
        // and admitting and releasing it never clears the uncertainty.
        assert!(!status.new_admissions_blocked);
        let replacement = manager
            .admit_fragment(1)
            .await
            .expect("open intake admits through its own resource checks");
        drop(replacement);
        let (_, inventory, status) = serving
            .restart_drain_status_with_owned_work(0, || async {
                panic!("abrupt cleanup uncertainty cannot be cleared by an empty inventory")
            })
            .await;
        assert!(matches!(
            inventory,
            crate::serving_fence::OwnedWorkInventory::Unknown {
                reason: crate::serving_fence::OwnedWorkUnknown::NativeCleanupUncertain {
                    collector_dropped: true,
                    ..
                }
            }
        ));
        assert!(
            !status.drained,
            "unrelated work cannot drain the uncertainty"
        );
        // No assertion here treats leader reap, Arc count, or the public DTO
        // as a complete native-group absence or finite-accounting proof.
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn unrelated_pressure_signal_rechecks_finite_hold_and_charges_rpc_time() {
        use plurx_core::process::bounded::SourcePauseController;
        use std::sync::atomic::{AtomicU64, Ordering};

        let control = SourcePauseController::new_slot_gated(Duration::from_secs(5));
        let quota_wait = control.finite_quota_wait();
        let revision = control.request_pause();
        assert!(control.confirm_pause_slot(revision));

        let signal = Arc::new(AtomicU64::new(0));
        signal.fetch_add(1, Ordering::AcqRel); // unrelated domain projection
        let signal_for_query = Arc::clone(&signal);
        let control_for_query = control.clone();
        let (query_started, query_started_rx) = tokio::sync::oneshot::channel();
        let query_release = Arc::new(tokio::sync::Notify::new());
        let release_for_query = Arc::clone(&query_release);
        let recheck = tokio::spawn(async move {
            revalidate_finite_source_hold(
                &control_for_query,
                revision,
                || true,
                || signal_for_query.load(Ordering::Acquire),
                move || async move {
                    query_started.send(()).expect("query start observed");
                    release_for_query.notified().await;
                    true
                },
            )
            .await
        });
        query_started_rx.await.expect("authority query started");
        // The group remains physically stopped, yet the Store wait spends
        // active time until the same fence has been checked again.
        tokio::time::timeout(
            Duration::from_millis(250),
            control.wait_active_budget(Duration::from_millis(20)),
        )
        .await
        .expect("uncredited RPC wait spends active budget");

        query_release.notify_one();
        assert_eq!(recheck.await.expect("recheck task"), Ok(Some(1)));
        assert!(
            tokio::time::timeout(
                Duration::from_millis(100),
                control.wait_active_budget(Duration::from_millis(20)),
            )
            .await
            .is_err(),
            "same-fence finite hold restores active-time credit"
        );
        drop(quota_wait);
        tokio::time::timeout(
            Duration::from_millis(250),
            control.wait_active_budget(Duration::from_millis(20)),
        )
        .await
        .expect("closed quota guard spends active budget");
    }

    #[tokio::test]
    async fn probe_batch_keeps_capacity_until_sibling_reaped_and_yields_to_playback() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        store
            .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "2")
            .await
            .expect("budget");
        let dir = crate::test_tempdir().expect("scratch");
        let manager = Arc::new(crate::transcode::TranscodeManager::new(
            store,
            dir.path().into(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        ));
        // The non-Linux probe batch claims two single-threaded probes.
        let admission = Arc::new(manager.admit_fragment(2).await.expect("batch"));
        assert_eq!(admission.probe_parallelism(), 2);
        let mut tasks = Vec::new();
        let mut cancellations = Vec::new();
        let mut markers = Vec::new();
        for index in 0..2 {
            let marker = dir.path().join(format!("probe-{index}.pid"));
            markers.push(marker.clone());
            let cancel = CancellationToken::new();
            cancellations.push(cancel.clone());
            let manager = Arc::clone(&manager);
            let admission = Arc::clone(&admission);
            tasks.push(tokio::spawn(async move {
                let work = async {
                    plurx_core::process::bounded::output(
                        "/bin/sh",
                        &[
                            "-c".into(),
                            "echo $$ > \"$1\"; exec sleep 60".into(),
                            "probe".into(),
                            marker.into_os_string(),
                        ],
                        Duration::from_secs(65),
                        1024,
                        plurx_core::process::ChildWork::background("probe batch regression"),
                    )
                    .await
                    .map_err(|error| plurx_core::error::ProbeError::Spawn(error.to_string()))?;
                    Ok::<plurx_core::domain::ProbeResult, plurx_core::error::ProbeError>(
                        Default::default(),
                    )
                };
                run_admitted_probe(
                    manager.as_ref(),
                    &admission,
                    &cancel,
                    &CancellationToken::new(),
                    None,
                    work,
                )
                .await
            }));
        }
        drop(admission);
        tokio::time::timeout(Duration::from_secs(5), async {
            while markers.iter().any(|marker| !marker.exists()) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both children overlap");
        assert!(
            manager.admit_fragment(1).await.is_none(),
            "no third heavy worker"
        );
        cancellations[0].cancel(); // Same signal propagated by a lost durable lease.
        let first = tasks.remove(0);
        assert!(tokio::time::timeout(Duration::from_secs(5), first)
            .await
            .expect("first reaped")
            .expect("task")
            .is_err());
        assert!(
            manager.background_worker_in_use(),
            "sibling still owns physical capacity"
        );
        assert!(manager.admit_fragment(1).await.is_none());
        let playback = manager.test_mark_live_waiting();
        assert!(
            tokio::time::timeout(Duration::from_secs(5), tasks.remove(0))
                .await
                .expect("playback reaps sibling")
                .expect("task")
                .is_err()
        );
        assert_eq!(manager.test_software_threads_in_use(), 0);
        for marker in markers {
            let pid = std::fs::read_to_string(marker).expect("pid");
            #[allow(clippy::disallowed_methods)]
            let status = std::process::Command::new("/bin/kill")
                .args(["-0", pid.trim()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .expect("liveness check");
            assert!(!status.success(), "child was physically reaped");
        }
        assert!(
            manager.admit_fragment(1).await.is_none(),
            "playback still has priority"
        );
        drop(playback);
        assert!(manager.admit_fragment(1).await.is_some());
    }
}
