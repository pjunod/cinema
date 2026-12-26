//! The F+ curve fit (`JobKind::DvRefit`) of a Profile 7 FEL title, on the
//! same title lane as the complete-title scan and shaped like it
//! (`docs/streaming/FEL-RPU-REFIT-BUILD.md` §3.3): durable demand, the
//! shared request identity, a fenced claim with lease and heartbeat, the
//! held-source helper run labelled for Activity, and one fenced publication.
//!
//! It runs while at least one client platform's F+ switch is on, or a
//! pending disk conversion requires a fit before discarding a FEL,
//! (`playback.dolby_vision_refit_*`, Settings → Developer). It is background
//! work on an explicit thread reservation: it starts only while no live
//! session holds a permit, and yields as soon as a viewer's start registers,
//! or to an ordinary media probe or exact playback qualification; a yield keeps
//! the helper's whole scene lines in the node-local spool and the next
//! attempt resumes there. It is listed, cancellable and retryable from the
//! background-jobs page; a failed or cancelled identity is not demanded
//! again until its source changes or an administrator retries it.
//!
//! A title is fitted twice ([`Method`]): first quickly, from a sample of its
//! pictures (`docs/streaming/FEL-RPU-REFIT-QUICK.md`), then in full. Each is
//! an ordinary job of its own identity, and the full table replaces the quick
//! one.
#[cfg(any(test, feature = "test-support"))]
#[path = "refit_work_tests.rs"]
pub mod tests;

use super::ProbeDeps;
use super::{
    dv_refit::{HelperRun, RunError, Spool, RESERVED_THREADS},
    now_ms, snapshot,
};
use crate::{
    background_jobs::{ActiveBackgroundJob, RefitPublication},
    dv_tools::ToolSet,
};
use plurx_core::{
    error::StoreError,
    store::{
        background_jobs::{
            BackgroundJob, CancelJob, CandidateCursor, ClaimJob, EnqueueJob, EnqueueOutcome,
            JobKind, JobPayload, JobRequest, JobSettlement, JobState, PrioritizedEnhancementJob,
        },
        dv_refit_jobs::{
            RebindRefit, RecentPosition, RefitDemand, RefitSceneRow, RefitTitle, RefitWalk,
        },
    },
    transcode::{
        dv_refit::FIT_VERSION,
        dv_refit_quick::QUICK_FIT_VERSION,
        dv_refit_title::{self, RefitSource},
    },
};
use std::{
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicI64, AtomicU32, Ordering::Relaxed},
        Arc,
    },
};
use tokio_util::sync::CancellationToken;

/// A preemption that kept no new scene does not yield again more than this
/// many times in a row: the next one settles as a retry, which counts
/// against the attempt limit, so yields are never unbounded.
pub(super) const MAX_STALLED_YIELDS: i64 = 8;
const STALLED_YIELDS: &str = "refit_stalled_yields";
/// Checkpoint fields naming the node whose spool holds the fit's scenes, and
/// until when the others leave the job to it.
const KEPT_ON: &str = "refit_kept_on";
const KEPT_UNTIL: &str = "refit_kept_until_ms";
/// Long enough for the other groups to be repaid the longest lead twice; a
/// node away for longer loses its claim, not the fit.
const KEPT_FOR_MS: i64 = 4 * plurx_core::store::reader_turns::MAX_LEAD_MS;
/// How often an idle pass drops curve tables superseded more than seven days ago.
const PRUNE_EVERY_MS: i64 = 60 * 60 * 1000;
static LAST_PRUNE_MS: AtomicI64 = AtomicI64::new(0);

pub(super) struct RefitTask {
    pub(super) work: Pin<Box<dyn Future<Output = bool> + Send>>,
    cancel: CancellationToken,
    pub(super) job_id: String,
    file_id: i64,
    probe_pipeline: String,
    probe_after: Option<CandidateCursor>,
    /// The spool of a full fit, which keeps what it decoded and so can give
    /// its reader up part way. A quick fit keeps nothing and runs through.
    progress: Option<Spool>,
}

/// The two fits of a title. They differ in what the helper decodes and in
/// how the title is judged, so each has its own helper identity and version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Method {
    /// Minutes: the title's random-access pictures.
    Quick,
    /// Hours: every picture. Its verdict is the title's.
    Full,
}

impl Method {
    /// A quick fit that can start comes before any full one: it costs a small
    /// share of a full fit, and gives most of its result. A title's own full
    /// fit also waits for its quick one ([`quick_first`]).
    pub(super) const ORDER: [Self; 2] = [Self::Quick, Self::Full];

    pub(super) fn version(self) -> &'static str {
        match self {
            Self::Quick => QUICK_FIT_VERSION,
            Self::Full => FIT_VERSION,
        }
    }

    pub(super) fn helper(self, tools: &ToolSet) -> String {
        match self {
            Self::Quick => tools.refit_quick_identity(),
            Self::Full => tools.refit_helper_identity(),
        }
    }

    pub(super) fn of(source: &RefitSource) -> Self {
        if source.fit_version == QUICK_FIT_VERSION {
            Self::Quick
        } else {
            Self::Full
        }
    }
}

/// Where each method's two demand walks stand.
#[derive(Debug, Default)]
pub(super) struct MethodTurns {
    pub(super) quick: RefitTurns,
    pub(super) full: RefitTurns,
    /// Quick fits interrupted in a row since the last one that ended, or the
    /// last full fit that started ahead of them.
    pub(super) interrupted: Arc<AtomicU32>,
}

/// After this many interrupted quick fits in a row, one full fit goes first:
/// it keeps what it decodes, so a busy node still gets somewhere.
pub(super) const MAX_INTERRUPTED_QUICK: u32 = 3;

/// Demanded titles read at a time.
const DEMAND_PAGE: u32 = 16;
/// Pages a walk reads in one tick while nothing in them can start here, such
/// as the titles of a library this node does not mount. Past that the other
/// walk gets the lane, and this one goes on from there on its next turn.
const WALK_PAGES: usize = 4;

/// Which demand walk a start serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Turn {
    /// The most recently played, added or replaced title first.
    Recent,
    /// Every title in file order.
    Backlog,
}

/// Where the lane's two demand walks stand. Starts alternate between them
/// while both have work: a title someone just played or added waits for at
/// most the running fit and one backlog fit, and a steady flow of recent
/// titles never holds the backlog back. An interrupted fit has spent its turn;
/// what it decoded stays in the spool for the title's next one.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct RefitTurns {
    after_file_id: i64,
    after_recent: Option<RecentPosition>,
    backlog_next: bool,
}

impl RefitTurns {
    /// The walk whose turn it is, then the other: a walk that starts nothing
    /// leaves the lane to the other one and keeps its turn.
    pub(super) fn order(&self) -> [Turn; 2] {
        if self.backlog_next {
            [Turn::Backlog, Turn::Recent]
        } else {
            [Turn::Recent, Turn::Backlog]
        }
    }

    /// The next page to read. A recent turn's `first` page is always the top,
    /// so it sees whatever was played or added since; it then goes on past
    /// the titles already found not to start here.
    pub(super) fn walk(&self, turn: Turn, first: bool) -> RefitWalk {
        match turn {
            Turn::Recent => RefitWalk::Recent {
                after: self.after_recent.filter(|_| !first),
            },
            Turn::Backlog => RefitWalk::Files {
                after_file_id: self.after_file_id,
            },
        }
    }

    /// The walk is past `demand`: it started, or cannot start here now.
    pub(super) fn passed(&mut self, turn: Turn, demand: &RefitDemand) {
        match turn {
            Turn::Recent => {
                let key = |at: &RecentPosition| (at.recent_at, at.file_id);
                let here = demand.recent_position();
                // Reading the top again does not lose the place further down.
                if self.after_recent.is_none_or(|at| key(&here) < key(&at)) {
                    self.after_recent = Some(here);
                }
            }
            Turn::Backlog => self.after_file_id = demand.file_id,
        }
    }

    /// The walk reached its end and begins again.
    pub(super) fn wrapped(&mut self, turn: Turn) {
        match turn {
            Turn::Recent => self.after_recent = None,
            Turn::Backlog => self.after_file_id = 0,
        }
    }

    /// A start spends the turn.
    pub(super) fn started(&mut self, turn: Turn) {
        self.backlog_next = turn == Turn::Recent;
    }
}

/// What trying to start one demanded title came to.
pub(super) enum Attempt<Fit> {
    Started(Fit),
    /// It cannot start here now.
    Passed,
    /// The node has no room for a fit: no other title would start either.
    NoRoom,
}

/// What [`start_next`] walks: the demand, and this node's way to start it.
#[async_trait::async_trait]
pub(super) trait RefitLane: Send {
    type Fit: Send;
    /// The methods this node fits with now, in order.
    fn methods(&self) -> Vec<Method>;
    /// The method the next calls are for.
    fn select(&mut self, method: Method);
    async fn page(&mut self, walk: RefitWalk) -> Result<Vec<RefitDemand>, StoreError>;
    async fn try_start(&mut self, demand: &RefitDemand) -> Result<Attempt<Self::Fit>, StoreError>;
    /// The backlog walk reached its end.
    async fn backlog_ended(&mut self);
}

/// Starts the first startable fit: a full one only when no quick one can
/// start here, or when [`MAX_INTERRUPTED_QUICK`] have been interrupted.
pub(super) async fn start_methods<Lane: RefitLane>(
    lane: &mut Lane,
    turns: &mut MethodTurns,
) -> Result<Option<Lane::Fit>, StoreError> {
    let full_first = turns.interrupted.load(Relaxed) >= MAX_INTERRUPTED_QUICK;
    let mut methods = lane.methods();
    if full_first {
        methods.reverse();
    }
    for method in methods {
        lane.select(method);
        let walks = match method {
            Method::Quick => &mut turns.quick,
            Method::Full => &mut turns.full,
        };
        match start_next(lane, walks).await? {
            Attempt::Started(fit) => {
                if full_first && method == Method::Full {
                    turns.interrupted.store(0, Relaxed);
                }
                return Ok(Some(fit));
            }
            Attempt::Passed => {}
            Attempt::NoRoom => return Ok(None),
        }
    }
    Ok(None)
}

/// Starts the first startable title of the walk whose turn it is, else of
/// the other. A title refused only for room keeps its place; any other,
/// failing ones included, is passed.
pub(super) async fn start_next<Lane: RefitLane>(
    lane: &mut Lane,
    turns: &mut RefitTurns,
) -> Result<Attempt<Lane::Fit>, StoreError> {
    for turn in turns.order() {
        for page in 0..WALK_PAGES {
            let demands = lane.page(turns.walk(turn, page == 0)).await?;
            if demands.is_empty() {
                turns.wrapped(turn);
                if turn == Turn::Backlog {
                    lane.backlog_ended().await;
                }
                break;
            }
            for demand in demands {
                let attempt = lane.try_start(&demand).await;
                if matches!(attempt, Ok(Attempt::NoRoom)) {
                    return Ok(Attempt::NoRoom);
                }
                turns.passed(turn, &demand);
                if let Attempt::Started(fit) = attempt? {
                    turns.started(turn);
                    return Ok(Attempt::Started(fit));
                }
            }
        }
    }
    Ok(Attempt::Passed)
}

/// This node's lane: its helper, and the room for one fit once admitted.
struct NodeLane<'a> {
    state: &'a ProbeDeps,
    boot: &'a str,
    tools: Arc<ToolSet>,
    method: Method,
    probe_pipeline: String,
    include_all: bool,
    /// Only the queued jobs an administrator moved to the front may start.
    prioritized: bool,
    admission: Option<crate::transcode::FragmentAdmission>,
    /// [`MethodTurns::interrupted`].
    interrupted: Arc<AtomicU32>,
}

/// The fit identity (decision G): the source, the selected video stream,
/// the helper's refit identity and the fit method. The title-scan generation
/// is not part of it.
pub(super) fn identity(source: &RefitSource) -> String {
    use sha2::{Digest, Sha256};
    let digest = hex::encode(Sha256::digest(
        serde_json::to_vec(&(
            "dv-refit-v2",
            source.file_id,
            source.source_size,
            source.source_mtime,
            source.video_index,
            &source.helper_identity,
            &source.fit_version,
        ))
        .expect("refit request identity"),
    ));
    format!("dv-refit:{digest}")
}

pub(super) fn enqueue_request(source: &RefitSource, now: i64) -> EnqueueJob {
    let key = identity(source);
    let digest = key.trim_start_matches("dv-refit:").to_owned();
    EnqueueJob {
        id: uuid::Uuid::new_v4().to_string(),
        payload: JobPayload::DvRefit {
            file_id: source.file_id,
            source_size: source.source_size,
            source_mtime: source.source_mtime,
            video_index: source.video_index,
            probe_revision: source.probe_revision,
            helper_identity: source.helper_identity.clone(),
            fit_version: source.fit_version.clone(),
        },
        dedupe_key: key,
        priority: 0,
        not_before_ms: now,
        now_ms: now,
        request: JobRequest {
            scope: "dv-refit".into(),
            request_id: digest.clone(),
            request_digest: digest,
            consumer_kind: "dv_refit".into(),
            consumer_ref: source.file_id.to_string(),
            target_node_id: None,
            deadline_ms: None,
            retain_identity: false,
        },
    }
}

/// Whether any client platform's F+ switch is on: the demand runs only then.
pub(crate) async fn enabled(store: &dyn plurx_core::store::Store) -> Result<bool, StoreError> {
    let keys = plurx_core::store::keys::DV_REFIT_PLATFORMS;
    let settings = store.get_settings(&keys).await?;
    Ok(keys
        .iter()
        .any(|key| plurx_core::store::stored_switch(settings.get(*key).map(String::as_str), false)))
}

/// The demand's source for the stream its probe selects, fitted with
/// `method`, or `None` when the probe names no usable video stream.
pub(super) fn source_of(demand: &RefitDemand, helper: &str, method: Method) -> Option<RefitSource> {
    let document: serde_json::Value = serde_json::from_str(&demand.probe_json).ok()?;
    let index = super::dv_title::selected_video_index(&document)?;
    Some(RefitSource {
        file_id: demand.file_id,
        source_size: demand.source_size,
        source_mtime: demand.source_mtime,
        video_index: i64::from(index),
        probe_revision: demand.probe_revision,
        helper_identity: helper.to_owned(),
        fit_version: method.version().to_owned(),
    })
}

/// A demand whose stream and source already have a table or a terminal
/// outcome under an older title-scan generation only moves that generation.
pub(super) fn rebind_of(demand: &RefitDemand, source: &RefitSource) -> Option<RebindRefit> {
    let key = identity(source);
    let known = demand.stored_video_index == Some(source.video_index)
        || demand
            .terminal
            .iter()
            .any(|t| t.identity == key && t.video_index == source.video_index);
    known.then(|| RebindRefit {
        file_id: source.file_id,
        source_size: source.source_size,
        source_mtime: source.source_mtime,
        video_index: source.video_index,
        helper_identity: source.helper_identity.clone(),
        fit_version: source.fit_version.clone(),
        identity: key,
        probe_revision: source.probe_revision,
    })
}

/// Whether `identity_key` is one of the fits this helper gives the demand's
/// source.
pub(super) fn is_current(identity_key: &str, demand: &RefitDemand, tools: &ToolSet) -> bool {
    Method::ORDER.into_iter().any(|method| {
        source_of(demand, &method.helper(tools), method)
            .is_some_and(|source| identity(&source) == identity_key)
    })
}

fn stalled_yields(job: &BackgroundJob) -> i64 {
    job.checkpoint
        .as_ref()
        .and_then(|c| c.get(STALLED_YIELDS))
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0)
}

/// Whether the title's quick fit is queued and only waits out a delay, so a
/// full one would keep it from its curves for hours. One preempted more than
/// [`MAX_STALLED_YIELDS`] times in a row no longer holds the full fit back:
/// that resumes where it stopped, and gets somewhere on a busy node.
pub(super) async fn quick_first(
    store: &dyn plurx_core::store::Store,
    demand: &RefitDemand,
    quick_helper: &str,
    node: &str,
) -> Result<bool, StoreError> {
    // One sent to another node may wait for as long as that node is away.
    let Some(queued) = demand.queued_quick.as_ref().filter(|queued| {
        queued
            .target_node_id
            .as_deref()
            .is_none_or(|target| target == node)
    }) else {
        return Ok(false);
    };
    if source_of(demand, quick_helper, Method::Quick)
        .is_none_or(|source| identity(&source) != queued.identity)
    {
        return Ok(false);
    }
    Ok(store
        .background_job(&queued.job_id)
        .await?
        .is_some_and(|job| {
            job.state == JobState::Queued && stalled_yields(&job) <= MAX_STALLED_YIELDS
        }))
}

/// Another node holds what an interrupted full fit of this job decoded, and
/// has the job to itself for [`KEPT_FOR_MS`]: elsewhere it would start over.
pub(super) fn kept_elsewhere(job: &BackgroundJob, node: &str, now: i64) -> bool {
    job.checkpoint.as_ref().is_some_and(|kept| {
        kept.get(KEPT_ON)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|owner| owner != node)
            && kept
                .get(KEPT_UNTIL)
                .and_then(serde_json::Value::as_i64)
                .is_some_and(|until| until > now)
    })
}

fn claimed_source(mut source: RefitSource, job: &BackgroundJob) -> Result<RefitSource, StoreError> {
    let JobPayload::DvRefit { probe_revision, .. } = job.supported_payload()? else {
        return Err(StoreError::Task(
            "claimed F+ job has another payload kind".into(),
        ));
    };
    source.probe_revision = probe_revision;
    Ok(source)
}

async fn prune(state: &ProbeDeps) {
    let now = now_ms();
    let last = LAST_PRUNE_MS.load(std::sync::atomic::Ordering::Relaxed);
    if now.saturating_sub(last) < PRUNE_EVERY_MS {
        return;
    }
    LAST_PRUNE_MS.store(now, std::sync::atomic::Ordering::Relaxed);
    if let Err(error) = state.store.prune_dv_refit(now).await {
        tracing::debug!(%error, "F+ retention unavailable");
    }
}

impl RefitTask {
    /// Starts at most one fit, after the title lane found no title scan to
    /// run: a quick one while any title needs it, else a full one, each from
    /// the walk whose turn it is, else from the other.
    pub(super) async fn start(
        state: &ProbeDeps,
        boot: &str,
        turns: &mut MethodTurns,
    ) -> Result<Option<Self>, StoreError> {
        let Some(mut lane) = NodeLane::ready(state, boot, false).await? else {
            return Ok(None);
        };
        lane.interrupted = Arc::clone(&turns.interrupted);
        start_methods(&mut lane, turns).await
    }

    /// Starts the first startable fit an administrator moved to the front.
    pub(super) async fn start_prioritized(
        state: &ProbeDeps,
        boot: &str,
        jobs: &[PrioritizedEnhancementJob],
    ) -> Result<Option<Self>, StoreError> {
        let Some(mut lane) = NodeLane::ready(state, boot, true).await? else {
            return Ok(None);
        };
        for method in lane.methods() {
            lane.method = method;
            for job in jobs.iter().filter(|job| job.kind == JobKind::DvRefit) {
                let walk = RefitWalk::Files {
                    after_file_id: job.file_id.saturating_sub(1),
                };
                let demand = lane.demands(walk, 1).await?.into_iter().next();
                if let Some(demand) = demand.filter(|demand| {
                    demand.file_id == job.file_id
                        && demand
                            .queued
                            .as_ref()
                            .is_some_and(|queued| queued.job_id == job.id)
                }) {
                    match lane.try_start(&demand).await? {
                        Attempt::Started(task) => return Ok(Some(task)),
                        Attempt::Passed => {}
                        Attempt::NoRoom => return Ok(None),
                    }
                }
            }
        }
        Ok(None)
    }
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn owned_lane_fixture(
        work: Pin<Box<dyn Future<Output = bool> + Send>>,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            work,
            cancel,
            job_id: String::new(),
            file_id: 0,
            probe_pipeline: String::new(),
            probe_after: None,
            progress: None,
        }
    }

    pub(super) async fn should_yield(&mut self, state: &ProbeDeps) -> Result<bool, StoreError> {
        if !enabled(state.store.as_ref()).await? {
            let disk_needs_fit =
                state
                    .store
                    .dv_conversion(self.file_id)
                    .await?
                    .is_some_and(|row| {
                        matches!(
                            row.state,
                            plurx_core::store::DvConversionState::Queued
                                | plurx_core::store::DvConversionState::Running
                        )
                    });
            if !disk_needs_fit {
                // Existing stop/execute ownership reaps and yields with the
                // spool intact. Re-enabling can resume the same identity.
                return Ok(true);
            }
        }
        if let Some(spool) = &self.progress {
            // Other background work is due this disk's reader. The next
            // attempt resumes at the last whole scene.
            if state
                .store
                .reader_turn_is_over(&self.job_id, now_ms())
                .await?
                && spool.run_has_new_scene().await
            {
                return Ok(true);
            }
        }
        super::title_work::probe_preempts(
            state,
            Some(&self.job_id),
            &self.probe_pipeline,
            &mut self.probe_after,
        )
        .await
    }

    pub(super) async fn stop(mut self) -> bool {
        self.cancel.cancel();
        // Never drop the child future to release the lane: reap, settle, finish.
        self.work.as_mut().await
    }
}

impl<'a> NodeLane<'a> {
    /// `None` when this node may not run a fit now, or has no helper.
    async fn ready(
        state: &'a ProbeDeps,
        boot: &'a str,
        prioritized: bool,
    ) -> Result<Option<Self>, StoreError> {
        let authority = state.jobs.execution_authority();
        if !authority.may_execute_job(JobKind::DvRefit).await {
            return Ok(None);
        }
        let tools = match ToolSet::capture().await {
            Ok(Some(tools)) => tools,
            Ok(None) => return Ok(None),
            Err(error) => {
                tracing::debug!(%error, "F+ helper unavailable");
                return Ok(None);
            }
        };
        let Some(probe_pipeline) = plurx_core::scan::probe::pipeline_digest().await else {
            return Ok(None);
        };
        Ok(Some(Self {
            state,
            boot,
            method: Method::Full,
            tools,
            probe_pipeline,
            include_all: enabled(state.store.as_ref()).await?,
            prioritized,
            admission: None,
            interrupted: Arc::default(),
        }))
    }

    async fn demands(&self, walk: RefitWalk, limit: u32) -> Result<Vec<RefitDemand>, StoreError> {
        self.state
            .store
            .dv_refit_demands(
                &self.method.helper(&self.tools),
                self.method.version(),
                self.include_all,
                walk,
                limit,
            )
            .await
    }
}

#[async_trait::async_trait]
impl RefitLane for NodeLane<'_> {
    type Fit = RefitTask;

    /// Only a fit for a client platform has a quick one: a disk conversion
    /// needs the full verdict before it discards an enhancement layer.
    fn methods(&self) -> Vec<Method> {
        Method::ORDER
            .into_iter()
            .filter(|method| self.include_all || *method == Method::Full)
            .collect()
    }

    fn select(&mut self, method: Method) {
        self.method = method;
    }

    async fn page(&mut self, walk: RefitWalk) -> Result<Vec<RefitDemand>, StoreError> {
        self.demands(walk, DEMAND_PAGE).await
    }

    async fn backlog_ended(&mut self) {
        if self.method == Method::Full {
            prune(self.state).await;
        }
    }

    async fn try_start(&mut self, demand: &RefitDemand) -> Result<Attempt<RefitTask>, StoreError> {
        let state = self.state;
        if demand.outranked {
            // Left over from before the full table landed.
            if let Some(queued) = &demand.queued_quick {
                state
                    .store
                    .cancel_job(CancelJob {
                        job_id: queued.job_id.clone(),
                        now_ms: now_ms(),
                    })
                    .await?;
            }
            return Ok(Attempt::Passed);
        }
        let Some(source) = source_of(demand, &self.method.helper(&self.tools), self.method) else {
            return Ok(Attempt::Passed);
        };
        if let Some(rebind) = rebind_of(demand, &source) {
            if !self.prioritized {
                state.store.rebind_dv_refit(rebind).await?;
            }
            return Ok(Attempt::Passed);
        }
        if self.method == Method::Full
            && self.include_all
            && !self.prioritized
            && quick_first(
                state.store.as_ref(),
                demand,
                &Method::Quick.helper(&self.tools),
                &state.node_id,
            )
            .await?
        {
            return Ok(Attempt::Passed);
        }
        let Some(file) = state.store.get_file(demand.file_id).await? else {
            return Ok(Attempt::Passed);
        };
        if file.size != demand.source_size
            || file.mtime != demand.source_mtime
            || snapshot(&file.path).await != Some((file.size, file.mtime))
            || tokio::fs::File::open(&file.path).await.is_err()
        {
            return Ok(Attempt::Passed);
        }
        if self.admission.is_none() {
            self.admission = state.transcode.admit_dv_refit(RESERVED_THREADS).await;
        }
        if self.admission.is_none() {
            return Ok(Attempt::NoRoom);
        }
        let now = now_ms();
        let key = identity(&source);
        let id = match &demand.queued {
            Some(queued) if queued.identity == key => queued.job_id.clone(),
            _ if self.prioritized => return Ok(Attempt::Passed),
            stale => {
                // A queued job for an identity that is no longer current
                // (an older helper or source) can never publish. The title's
                // other fit is current, and keeps its place.
                if let Some(stale) = stale
                    .as_ref()
                    .filter(|queued| !is_current(&queued.identity, demand, &self.tools))
                {
                    state
                        .store
                        .cancel_job(CancelJob {
                            job_id: stale.job_id.clone(),
                            now_ms: now,
                        })
                        .await?;
                }
                match state
                    .store
                    .enqueue_job(enqueue_request(&source, now))
                    .await?
                {
                    EnqueueOutcome::Accepted { job_id, .. }
                    | EnqueueOutcome::Existing {
                        job_id,
                        cancelled: false,
                        ..
                    } => job_id,
                    _ => return Ok(Attempt::Passed),
                }
            }
        };
        let Some(candidate) = state.store.background_job(&id).await? else {
            return Ok(Attempt::Passed);
        };
        if self.prioritized && candidate.state != JobState::Queued {
            return Ok(Attempt::Passed);
        }
        if kept_elsewhere(&candidate, &state.node_id, now) {
            return Ok(Attempt::Passed);
        }
        let Some((job, deadline)) = crate::background_jobs::claim_with_resolution(
            state.store.as_ref(),
            &candidate,
            ClaimJob {
                job_id: id.clone(),
                expected_revision: candidate.revision,
                node_id: state.node_id.clone(),
                boot_id: self.boot.into(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::DvRefit,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            },
        )
        .await?
        else {
            return Ok(Attempt::Passed);
        };
        let token = job
            .token
            .clone()
            .ok_or_else(|| StoreError::Task("claimed F+ fit has no token".into()))?;
        let active = ActiveBackgroundJob::start(
            Arc::clone(&state.store),
            state.jobs.execution_authority(),
            token,
            deadline,
            JobKind::DvRefit,
        )
        .await?;
        // Same-source probe generations share a job identity. Publish
        // against the claimed payload; the normal rebind pass then moves
        // the completed table to the latest title-scan generation.
        let source = claimed_source(source, &job)?;
        let cancel = CancellationToken::new();
        let file_id = file.id;
        let progress = (Method::of(&source) == Method::Full).then(|| spool_of(state, &source));
        let work = execute(
            state.clone(),
            file,
            source,
            Arc::clone(&self.tools),
            self.admission.take().expect("admitted"),
            job,
            active,
            demand
                .queued_quick
                .as_ref()
                .filter(|_| self.method == Method::Full)
                .map(|queued| queued.job_id.clone()),
            Arc::clone(&self.interrupted),
            cancel.clone(),
        );
        Ok(Attempt::Started(RefitTask {
            work: Box::pin(work),
            cancel,
            job_id: id,
            file_id,
            probe_pipeline: self.probe_pipeline.clone(),
            probe_after: None,
            progress,
        }))
    }
}

/// The rows a helper answer publishes: a solved title, or a recorded
/// refusal. Solving is CPU work over every scene, so it runs off the runtime.
pub(super) async fn rows(
    run: HelperRun,
    source: &RefitSource,
) -> Result<(RefitTitle, Vec<RefitSceneRow>), String> {
    match run {
        HelperRun::Stats(output) => {
            let source = source.clone();
            tokio::task::spawn_blocking(move || dv_refit_title::fit(output).rows(&source))
                .await
                .map_err(|error| format!("F+ solve: {error}"))?
        }
        HelperRun::Quick(rows) => Ok(*rows),
        HelperRun::Refused(reason) => Ok((dv_refit_title::refusal(source, &reason), Vec::new())),
    }
}

/// How an attempt that has the helper's answer settles: publication, or the
/// settlement that says why not. `None` once published, and when the
/// attempt lost the title (its token no longer settles anything).
pub(super) async fn settle_run(
    fence: &crate::background_jobs::JobFence,
    job: &BackgroundJob,
    source: &RefitSource,
    run: Result<HelperRun, RunError>,
) -> Option<JobSettlement> {
    let retry = |code: &str| JobSettlement::Retry {
        error_code: code.into(),
        not_before_ms: now_ms().saturating_add(crate::background_jobs::retry_delay_ms(
            &job.id,
            job.failed_attempts,
        )),
    };
    let fail = |code: &str| JobSettlement::Fail {
        error_code: code.into(),
    };
    let run = match run {
        Ok(run) => run,
        Err(RunError::Transient(error)) => {
            tracing::warn!(target: "plurxd::dv", file_id = source.file_id, %error, "F+ fit did not finish");
            return Some(retry("refit_failed"));
        }
        Err(RunError::Malformed(error)) => {
            // The same bits through the same helper print the same thing.
            tracing::warn!(target: "plurxd::dv", file_id = source.file_id, %error,
                "F+ helper output refused; nothing was stored");
            return Some(fail("refit_output_malformed"));
        }
    };
    let (title, scenes) = match rows(run, source).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(target: "plurxd::dv", file_id = source.file_id, %error, "F+ solve failed");
            return Some(fail("refit_solve_failed"));
        }
    };
    let verdict = title.verdict;
    let gain = title.gain;
    match fence.publish_dv_refit(title, scenes).await {
        Ok(RefitPublication::Published) => {
            tracing::info!(target: "plurxd::dv", file_id = source.file_id, ?verdict, ?gain,
                "F+ curves stored");
            None
        }
        Ok(RefitPublication::Fenced) => None,
        Ok(RefitPublication::Outranked) => Some(JobSettlement::Stop {
            error_code: "refit_already_full".into(),
        }),
        Ok(RefitPublication::Invalid(error)) => {
            tracing::warn!(target: "plurxd::dv", file_id = source.file_id, %error,
                "F+ table refused before publication");
            Some(fail("refit_rows_invalid"))
        }
        Err(error) => {
            tracing::warn!(%error, "F+ publication unavailable");
            Some(retry("refit_publication_failed"))
        }
    }
}

fn spool_of(state: &ProbeDeps, source: &RefitSource) -> Spool {
    Spool::new(
        Spool::root(state.transcode.runtime_cache_dir()),
        source.file_id,
        source.source_size,
        source.source_mtime,
        source.video_index,
        &source.helper_identity,
    )
}

/// How an interrupted attempt settles. A preemption that kept new scenes
/// yields (the next attempt resumes there); one that kept nothing new adds
/// to a stall count, and past [`MAX_STALLED_YIELDS`] it retries instead. A
/// quick fit never keeps anything, so being preempted says nothing against
/// it: it yields for longer each time, up to ten minutes, and never fails.
pub(super) fn interrupted(
    job: &BackgroundJob,
    node: &str,
    kept_before: usize,
    kept_after: usize,
) -> JobSettlement {
    let stalled = if kept_after > kept_before {
        0
    } else {
        stalled_yields(job).saturating_add(1)
    };
    let quick = matches!(job.supported_payload(),
        Ok(JobPayload::DvRefit { fit_version, .. }) if fit_version == QUICK_FIT_VERSION);
    let delay_ms = if quick {
        crate::background_jobs::retry_delay_ms(&job.id, stalled - 1)
    } else {
        5000
    };
    if stalled > MAX_STALLED_YIELDS && !quick {
        return JobSettlement::Retry {
            error_code: "refit_preempted".into(),
            not_before_ms: now_ms().saturating_add(crate::background_jobs::retry_delay_ms(
                &job.id,
                job.failed_attempts,
            )),
        };
    }
    JobSettlement::Yield {
        error_code: Some("refit_interrupted".into()),
        not_before_ms: now_ms().saturating_add(delay_ms),
        checkpoint: Some(if kept_after > 0 {
            serde_json::json!({
                STALLED_YIELDS: stalled,
                KEPT_ON: node,
                KEPT_UNTIL: now_ms().saturating_add(KEPT_FOR_MS),
            })
        } else {
            serde_json::json!({ STALLED_YIELDS: stalled })
        }),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "one owned fit attempt retains source, tools, physical and durable admission"
)]
pub(super) async fn execute(
    state: ProbeDeps,
    file: plurx_core::domain::MediaFile,
    source: RefitSource,
    tools: Arc<ToolSet>,
    admission: crate::fragment_admission::FragmentAdmission,
    job: BackgroundJob,
    active: ActiveBackgroundJob,
    // The title's queued quick fit, which a full table leaves nothing to do.
    leftover_quick: Option<String>,
    interrupted_quick: Arc<AtomicU32>,
    shutdown: CancellationToken,
) -> bool {
    let admission = Arc::new(admission);
    let fence = active.fence();
    let cancel = fence.loss_token().child_token();
    let spool = spool_of(&state, &source);
    let kept_before = spool.partial().await.len();
    let source_version = crate::fragment_index_cluster::inspect_source(&file)
        .await
        .ok();
    let index = u8::try_from(source.video_index).unwrap_or(u8::MAX);
    let run = super::run_source_admitted_probe(
        state.transcode.as_ref(),
        &admission,
        &cancel,
        &shutdown,
        None,
        &fence,
        || async {
            source_version.is_some()
                && tools.is_current().await
                && crate::fragment_index_cluster::inspect_source(&file)
                    .await
                    .ok()
                    == source_version
        },
        async {
            match Method::of(&source) {
                Method::Full => super::dv_refit::run(&file, index, &tools, &spool).await,
                Method::Quick => {
                    super::dv_refit::run_quick(&file, index, &tools, &spool, &source).await
                }
            }
        },
    )
    .await;
    if Method::of(&source) == Method::Quick {
        // Solved, declined or interrupted, nothing of a sparse run is reused.
        spool.discard().await;
        if shutdown.is_cancelled() || cancel.is_cancelled() {
            interrupted_quick.fetch_add(1, Relaxed);
        } else {
            interrupted_quick.store(0, Relaxed);
        }
    }
    let mut published = false;
    let settlement = if shutdown.is_cancelled() || cancel.is_cancelled() {
        // A scheduler preemption (a waiting viewer, a probe, shutdown) keeps
        // the token, and its Yield requeues the same identity; the run's
        // whole scene lines are in the spool to resume from. A cancel from
        // the jobs page or a source change (the dv_refit supersession
        // trigger) already moved the job out of `running`, so this settles
        // nothing and the identity's terminal outcome stands.
        Some(interrupted(
            &job,
            &state.node_id,
            kept_before,
            spool.partial().await.len(),
        ))
    } else if snapshot(&file.path).await != Some((source.source_size, source.source_mtime)) {
        Some(JobSettlement::Stop {
            error_code: "refit_source_changed".into(),
        })
    } else {
        let settlement = settle_run(&fence, &job, &source, run).await;
        published = settlement.is_none()
            && state
                .store
                .background_job(&job.id)
                .await
                .ok()
                .flatten()
                .is_some_and(|job| {
                    job.state == plurx_core::store::background_jobs::JobState::Succeeded
                });
        settlement
    };
    if let Some(settlement) = settlement {
        if let Err(error) = fence.settle(settlement).await {
            tracing::warn!(%error, "F+ settlement unavailable");
        }
    }
    active.finish().await;
    if let Some(job_id) = leftover_quick.filter(|_| published) {
        let cancelled = state
            .store
            .cancel_job(CancelJob {
                job_id,
                now_ms: now_ms(),
            })
            .await;
        if let Err(error) = cancelled {
            tracing::warn!(target: "plurxd::dv", %error, "leftover quick F+ fit not cancelled");
        }
    }
    drop(admission);
    published
}
