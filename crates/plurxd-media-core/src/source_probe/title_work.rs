//! One owned future inside the existing source-probe scheduler. No new daemon.
#[cfg(test)]
mod future_size_tests;
#[cfg(test)]
mod hand_back_tests;
#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "expected title fixtures and serialized settlement checkpoints"
)]
mod m7_settlement_tests;
#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
#[path = "title_work_tests.rs"]
#[doc(hidden)]
pub mod tests;

use super::ProbeDeps;
use super::{dv_title::TitleScanError, now_ms, snapshot};
use crate::{
    analysis_progress::{dv_title_stage, report_stage, AnalysisProgressSink},
    background_jobs::ActiveBackgroundJob,
    background_work::box_background_work,
    dv_tools::ToolSet,
};
use plurx_core::{
    error::StoreError,
    store::{
        background_jobs::{
            CandidateCursor, CandidateQuery, ClaimJob, ClaimVerdict, EnqueueJob, EnqueueOutcome,
            JobKind, JobPayload, JobPublishOutcome, JobRequest, JobSettlement,
            PrioritizedEnhancementJob,
        },
        dv_m7_outcomes::M7TitleOutcome,
        dv_title_jobs::{TitleDemand, TitleMaintenanceCursor, TitleOutput},
    },
};
use std::{future::Future, pin::Pin, sync::Arc};
use tokio_util::sync::CancellationToken;

#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum TitleDispatch<'a> {
    Playback,
    /// Dispatched only by the Linux native FEL prewarm.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    NativePrewarm(i64),
    /// One title the stale-FEL pass listed: its measurement for this node's
    /// FEL identity is requested and claimed in the same turn, under
    /// maintenance's ordinary admission. Linux only, like the prewarm.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Requalify(i64),
    /// A viewer's Prepare request (`dv_title_prepared_files`): one targeted
    /// title like the prewarm, under maintenance's ordinary admission.
    Prepared(i64),
    Prioritized(&'a [PrioritizedEnhancementJob]),
    Maintenance,
}

impl TitleDispatch<'_> {
    /// Only live viewer demand takes the companion admission class and
    /// foreground priority. Prepared and prewarm work never does.
    pub(super) fn viewer(self) -> bool {
        self == Self::Playback
    }
}

/// Whether an ordinary (non-viewer) turn may take `demand`. Live work is
/// considered independently; an ordinary turn must not acquire its more
/// permissive companion class or claim a retained FEL head another node owns.
fn ordinary_turn_may_take(demand: &TitleDemand, node_id: &str) -> bool {
    !demand.playback_requested
        && demand
            .fel_head_target
            .as_deref()
            .is_none_or(|node| node == node_id)
}

/// Whether this node's `Requalify` turn may claim the title as it stands: its
/// own reopen, or a queued job for no node in particular (an M7 reopen) over a
/// current aggregate. That job holds the title's only job slot, so nothing
/// else can be requested beside it: the turn measures this node's verdict
/// under it and hands it back for its own work ([`hand_back`]).
#[cfg(target_os = "linux")]
fn requalify_turn_may_take(demand: &TitleDemand, node_id: &str) -> bool {
    match demand.fel_head_target.as_deref() {
        Some(node) => node == node_id,
        None => {
            !demand.playback_requested && demand.aggregate_current && demand.queued_job_id.is_some()
        }
    }
}

/// How a title turn's FEL qualification step ended.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
enum QualifyEnd {
    /// This turn measured the title and stored its verdict.
    Stored,
    /// Nothing was due: the verdict is current, the request was answered or
    /// its viewer left, or this is no FEL title this node measures.
    NotDue,
    /// A measurement is asked for that this node will not make as things
    /// are: FEL re-encoding is off, or the title's scan found no full layer.
    NotMeasurable,
    /// The reconstruction slot or the GPU was taken; the request stays.
    Busy,
    /// This node's allowance is too small for the measurement even when idle.
    OverBudget,
    /// Foreground work, a preempting play or shutdown stopped the step.
    Interrupted,
    /// The step ended in an error and stored nothing.
    Failed,
}

/// How the admitted qualification step ended, from its result and whether
/// its own token was cancelled (the admitted run cancels it for foreground
/// work, a preempting play, shutdown or a lost claim).
#[cfg(target_os = "linux")]
fn qualify_end(
    result: &Result<super::fel_qualification::Qualification, String>,
    cancelled: bool,
) -> QualifyEnd {
    use super::fel_qualification::Qualification;
    match result {
        Ok(Qualification::Stored(_)) => QualifyEnd::Stored,
        Ok(Qualification::NotDue) => QualifyEnd::NotDue,
        Ok(Qualification::NotMeasurable) => QualifyEnd::NotMeasurable,
        Ok(Qualification::Busy) => QualifyEnd::Busy,
        Ok(Qualification::OverBudget) => QualifyEnd::OverBudget,
        Err(_) if cancelled => QualifyEnd::Interrupted,
        Err(_) => QualifyEnd::Failed,
    }
}

/// The hand-back of a turn that stored its verdict or found nothing due, and
/// of no other: Activity reads this code as a job that is simply waiting for
/// its own work, however often one node repeats it.
const CONTINUATION: &str = "title_qualification_continuation";

/// The code a turn that ran only the qualification step hands its job back
/// under. How the step ended comes first: a slot that was taken, a stop and an
/// error are different things to Activity, and each may leave its request
/// pending. `measurement_owed`: a request this turn could have answered is
/// still pending on the title for this node's identity, which is the reason
/// only when the step itself had nothing else to report. `interruption`: the
/// scheduler's reason, when the step was stopped.
fn hand_back_code(
    end: QualifyEnd,
    measurement_owed: bool,
    interruption: &'static str,
) -> &'static str {
    match end {
        QualifyEnd::NotMeasurable => "fel_qualification_unavailable",
        QualifyEnd::Stored | QualifyEnd::NotDue if measurement_owed => "fel_recipe_pending",
        QualifyEnd::Stored | QualifyEnd::NotDue => CONTINUATION,
        QualifyEnd::Busy => "fel_measurement_busy",
        QualifyEnd::OverBudget => "fel_measurement_over_budget",
        QualifyEnd::Interrupted => interruption,
        QualifyEnd::Failed => "fel_qualification_failed",
    }
}

/// How a turn that ran only the qualification step ends: a `Requalify` turn
/// that borrowed an untargeted job, or a viewer's playback turn. The job goes
/// back to the queue uncharged, with the aggregate it holds, under the code
/// that says how the measurement ended ([`hand_back_code`]), for another
/// node's verdict or the maintenance walk. Its own work (M7 hashes the whole
/// source and may encode) must not run ahead of titles still waiting for a
/// verdict. A settled or interrupted turn is offered again after a second; a
/// measurement that is owed, failed or cannot be made here waits five, so a
/// turn that cannot finish does not render in a loop.
fn hand_back(
    end: QualifyEnd,
    measurement_owed: bool,
    interruption: &'static str,
    aggregate: Option<&TitleOutput>,
    now: i64,
) -> JobSettlement {
    let code = hand_back_code(end, measurement_owed, interruption);
    let settled = matches!(
        end,
        QualifyEnd::Stored | QualifyEnd::NotDue | QualifyEnd::Interrupted
    );
    let delay = if settled && !measurement_owed {
        1000
    } else {
        5000
    };
    JobSettlement::Yield {
        error_code: Some(code.into()),
        not_before_ms: now.saturating_add(delay),
        checkpoint: aggregate.map(|output| serde_json::json!({"fel_title_aggregate": output})),
    }
}

/// Whether a request for this node's FEL identity is still pending on the
/// title: any of them, or one of a viewer's `recipes`. Unknown counts as
/// owed, so a store that cannot be read never reads as a settled title.
#[cfg(target_os = "linux")]
async fn measurement_owed(
    state: &ProbeDeps,
    file: &plurx_core::domain::MediaFile,
    tools: &ToolSet,
    recipes: Option<&[String]>,
) -> bool {
    match (
        state.store.get_file_probe_json(file.id).await,
        state
            .transcode
            .fel_identity(&tools.fel_reconstruction_identity())
            .await,
    ) {
        (Ok(Some(document)), Ok(backend)) => {
            plurx_core::transcode::dv_fel_qualification::pending_recipes(
                &document, file.size, file.mtime,
            )
            .iter()
            .any(|request| {
                request.backend_identity == backend
                    && recipes.is_none_or(|recipes| recipes.contains(&request.identity))
            })
        }
        _ => true,
    }
}

/// Whether this node would measure a viewer's pending request now. The two
/// conditions are the ones the measurement itself declines on with the
/// request left pending (`Qualification::NotMeasurable`): a viewer's turn
/// claimed regardless would end at once and be claimed again until the
/// viewer's demand lapsed. The request is not this turn's to withdraw: with
/// FEL re-encoding off it stays for the day the setting returns, and the
/// stale-FEL pass retires the requests of a title scanned without a full
/// layer (`retire_obsolete_dv_fel`).
#[cfg(target_os = "linux")]
async fn viewer_request_measurable(
    state: &ProbeDeps,
    demand: &TitleDemand,
) -> Result<bool, StoreError> {
    use plurx_core::store::{keys, stored_switch};
    if plurx_core::scan::dv_title::title_scan_rules_out_fel(&demand.probe_json) {
        return Ok(false);
    }
    let reencode = state.store.get_setting(keys::DV_FEL_REENCODE).await?;
    Ok(stored_switch(reencode.as_deref(), false))
}

/// The recipe a maintenance title job measures. A head's or the sweep's
/// target measures its native recipe: the exact one a viewer's head names, or
/// for the sweep's reopen whatever this node runs now. The reopen can wait
/// days, over a deploy that changes the recipe; held to the recipe of the day
/// it was queued, it ended with no verdict (file 5420, 2026-12-20).
#[cfg(target_os = "linux")]
fn maintenance_recipe(
    demand: &TitleDemand,
    prewarm_target: bool,
) -> super::fel_qualification::MaintenanceRecipe<'_> {
    use super::fel_qualification::MaintenanceRecipe;
    if prewarm_target || demand.fel_head_target.is_some() {
        MaintenanceRecipe::Native(demand.fel_head_recipe.as_deref())
    } else {
        MaintenanceRecipe::PendingOrNative
    }
}

/// How long this node leaves a requested title it could not start alone.
const PREPARED_BACKOFF: std::time::Duration = std::time::Duration::from_secs(30);

/// Node-local walk over the cluster's Prepare requests, oldest expiry first,
/// with a short backoff for a title this node could not start (its lane was
/// busy, another node owns the scan, the index pass reads it next).
#[derive(Default)]
pub(super) struct PreparedCursor {
    after: (i64, i64),
    deferred: std::collections::HashMap<i64, std::time::Instant>,
}

impl PreparedCursor {
    /// The next requested file this node has not deferred.
    pub(super) async fn next(
        &mut self,
        store: &dyn plurx_core::store::Store,
        now_ms: i64,
    ) -> Result<Option<i64>, StoreError> {
        let now = std::time::Instant::now();
        self.deferred.retain(|_, until| *until > now);
        let page = store
            .dv_title_prepared_files(self.after, now_ms, 16)
            .await?;
        if page.is_empty() {
            self.after = (0, 0);
            return Ok(None);
        }
        for title in page {
            self.after = (title.prepare_until_ms, title.revision);
            if !self.deferred.contains_key(&title.file_id) {
                return Ok(Some(title.file_id));
            }
        }
        Ok(None)
    }

    pub(super) fn defer(&mut self, file_id: i64) {
        self.deferred
            .insert(file_id, std::time::Instant::now() + PREPARED_BACKOFF);
    }
}

pub(super) struct TitleTask {
    pub(super) work: Pin<Box<dyn Future<Output = bool> + Send>>,
    cancel: CancellationToken,
    /// Why the scheduler stopped this attempt, recorded on the yielded job so
    /// each kind of interruption can be told apart (and its cost measured).
    yield_reason: YieldReason,
    pub(super) job_id: String,
    probe_pipeline: String,
    probe_after: Option<CandidateCursor>,
    #[cfg(target_os = "linux")]
    scanner: String,
    /// The claimed tools. Live eligibility re-resolves their FEL identity, so
    /// an encoder change still makes owned live work yield.
    #[cfg(target_os = "linux")]
    tools: Arc<ToolSet>,
    #[cfg(target_os = "linux")]
    file_id: i64,
    #[cfg(target_os = "linux")]
    probe_revision: i64,
    #[cfg(target_os = "linux")]
    playback_requested: bool,
    #[cfg(target_os = "linux")]
    playback_recipe: Option<String>,
    #[cfg(target_os = "linux")]
    live_after: i64,
    /// A `Requalify` turn: a yield keeps its reopen for the next turn.
    #[cfg(target_os = "linux")]
    requalify: bool,
}
/// The reason `should_yield` stopped a title attempt; unset for shutdown and
/// for a lost claim, which keep the general `title_interrupted` code.
pub(super) type YieldReason = Arc<std::sync::OnceLock<&'static str>>;

fn interruption_code(reason: &YieldReason) -> &'static str {
    reason.get().copied().unwrap_or("title_interrupted")
}

impl TitleTask {
    /// Discovery is bounded by the existing runner tick. Durable demand survives
    /// crashes/queue pressure; the shared request identity suppresses duplicates.
    pub(super) async fn start(
        state: &ProbeDeps,
        boot: &str,
        maintenance: &mut TitleMaintenanceCursor,
        #[cfg(target_os = "linux")] live_after: &mut i64,
        dispatch: TitleDispatch<'_>,
    ) -> Result<Option<Self>, StoreError> {
        let playback_only = dispatch.viewer();
        let prioritized = matches!(dispatch, TitleDispatch::Prioritized(_));
        #[cfg(target_os = "linux")]
        let requalify = matches!(dispatch, TitleDispatch::Requalify(_));
        let authority = state.jobs.execution_authority();
        if !authority.may_execute_job(JobKind::DvTitleScan).await {
            return Ok(None);
        }
        // Maintenance retains its early physical idle check; only a real
        // viewer request may use the companion admission below.
        let mut ordinary_admission = if playback_only {
            None
        } else {
            let Some(admission) = state.transcode.admit_dv_title(false).await else {
                return Ok(None);
            };
            Some(admission)
        };
        // Empty viewer queues must not hash installed bundles or submit the
        // maintenance outbox's replicated reopen operation on every probe pass.
        #[cfg(target_os = "linux")]
        let live_demands = if playback_only {
            let demands = state
                .store
                .dv_title_playback_demands(*live_after, now_ms(), None)
                .await?;
            if demands.is_empty() {
                *live_after = 0;
                return Ok(None);
            }
            let mut dispatchable = Vec::new();
            for demand in demands {
                *live_after = demand.probe_revision;
                let Some(id) = demand.active_job_id.as_deref() else {
                    continue;
                };
                let Some(job) = state.store.background_job(id).await? else {
                    continue;
                };
                let now = now_ms();
                let healthy_owner = job
                    .token
                    .as_ref()
                    .is_some_and(|token| token.lease_expires_ms > now);
                if job.state == plurx_core::store::background_jobs::JobState::Running
                    && healthy_owner
                {
                    continue;
                }
                if job.not_before_ms > now
                    || job.failed_attempts >= job.attempt_limit
                    || (job.retry_deadline_ms != 0 && job.retry_deadline_ms <= now)
                {
                    continue;
                }
                dispatchable.push(demand);
            }
            if dispatchable.is_empty() {
                return Ok(None);
            }
            Some(dispatchable)
        } else {
            None
        };
        let tools = match ToolSet::capture().await {
            Ok(Some(tools)) => tools,
            Ok(None) => return Ok(None),
            Err(error) => {
                tracing::debug!(%error,"title scanner unavailable");
                return Ok(None);
            }
        };
        let probe_pipeline = if playback_only {
            String::new()
        } else {
            let Some(pipeline) = plurx_core::scan::probe::pipeline_digest().await else {
                return Ok(None);
            };
            pipeline
        };
        let scanner = tools.title_scanner_digest();
        let generation = crate::dv_tools::TITLE_SCANNER_GENERATION;
        #[cfg(target_os = "linux")]
        let fel = fel_backend(state, &tools).await;
        #[cfg(not(target_os = "linux"))]
        let fel: Option<String> = None;
        #[cfg(target_os = "linux")]
        state.transcode.observe_native_fel_backend(fel.clone());
        // A playback pass binds nothing new: it skips titles bound to another
        // scanner.
        if !playback_only
            && !prioritized
            && !carry_title_aggregates(state, &scanner, generation).await
        {
            return Ok(None);
        }
        let (demands, mut after): (Vec<TitleDemand>, Option<&mut i64>) = match dispatch {
            #[cfg(target_os = "linux")]
            TitleDispatch::Playback => (live_demands.unwrap_or_default(), Some(live_after)),
            // Viewer-requested and prewarm work is dispatched only on Linux;
            // other hosts walk maintenance pages.
            #[cfg(not(target_os = "linux"))]
            TitleDispatch::Playback
            | TitleDispatch::NativePrewarm(_)
            | TitleDispatch::Requalify(_) => (Vec::new(), None),
            #[cfg(target_os = "linux")]
            TitleDispatch::NativePrewarm(file_id) => {
                if let Err(error) = state
                    .transcode
                    .queue_missing_native_fel_head(&state.node_id, &tools, &scanner, now_ms())
                    .await
                {
                    tracing::debug!(target:"plurxd::dv", %error, "native FEL head request deferred");
                }
                // A targeted lookup moves neither discovery position.
                let demands = state
                    .store
                    .dv_title_demand_for_file(&scanner, generation, file_id, now_ms())
                    .await?
                    .into_iter()
                    .collect();
                (demands, None)
            }
            // The request and its claim in one turn. The reopen is this
            // node's maintenance work (a `fel_requalification` waiter, no
            // deadline) and only this node claims it, so a claim refused for
            // a source reader stays queued and the stale pass keeps listing
            // it for this node's later turns. A turn that finds the title
            // already open never requests again: a refused
            // claim retries every backoff, and the request is a replicated
            // write. The measurement only, on the existing aggregate (a
            // non-prewarm target renders no head and runs no M7). A title
            // whose one job is already queued for any node (an M7 reopen) is
            // measured under that job: no reopen can be queued beside it.
            #[cfg(target_os = "linux")]
            TitleDispatch::Requalify(file_id) => {
                let mut open = state
                    .store
                    .dv_title_demand_for_file(&scanner, generation, file_id, now_ms())
                    .await?;
                if open.is_none() {
                    match state
                        .transcode
                        .request_native_fel_measurement(
                            file_id,
                            &state.node_id,
                            &tools,
                            &scanner,
                            now_ms(),
                            false,
                        )
                        .await
                    {
                        Ok(true) => {
                            tracing::info!(target: "plurxd::dv", file_id, "FEL measurement requested for a stale verdict")
                        }
                        Ok(false) => {}
                        Err(error) => {
                            tracing::debug!(target: "plurxd::dv", file_id, %error, "FEL measurement request failed")
                        }
                    }
                    open = state
                        .store
                        .dv_title_demand_for_file(&scanner, generation, file_id, now_ms())
                        .await?;
                    if open.is_none() {
                        // Still settled: the request's own preconditions rule
                        // the title out for now, so it waits the long retry.
                        state.transcode.fel_requalification_unrequestable(file_id);
                    }
                }
                // Open for other work (another node measures it, a viewer
                // waits on it): only the turn backoff, since that node's
                // verdict may leave this one's still to be measured.
                let ours = open.filter(|demand| requalify_turn_may_take(demand, &state.node_id));
                (ours.into_iter().collect(), None)
            }
            // Targeted like the prewarm, without its FEL head request.
            TitleDispatch::Prepared(file_id) => {
                let demands = state
                    .store
                    .dv_title_demand_for_file(&scanner, generation, file_id, now_ms())
                    .await?
                    .into_iter()
                    .collect();
                (demands, None)
            }
            TitleDispatch::Prioritized(jobs) => {
                let mut demands = Vec::new();
                for job in jobs.iter().filter(|job| job.kind == JobKind::DvTitleScan) {
                    let demand = state
                        .store
                        .dv_title_demand_for_file(&scanner, generation, job.file_id, now_ms())
                        .await?;
                    if let Some(demand) = demand.filter(|demand| {
                        demand.scanner_digest.as_deref() == Some(scanner.as_str())
                            && demand.scanner_generation == generation
                            && demand
                                .active_job_id
                                .as_ref()
                                .or(demand.queued_job_id.as_ref())
                                == Some(&job.id)
                    }) {
                        demands.push(demand);
                    }
                }
                (demands, None)
            }
            TitleDispatch::Maintenance => {
                let page = maintenance
                    .next_page(state.store.as_ref(), &scanner, generation, now_ms())
                    .await?;
                if page.evaluations_ended {
                    reopen_stale_m7_titles(state, &tools).await;
                }
                (page.demands, None)
            }
        };
        let deferred = if dispatch == TitleDispatch::Maintenance {
            let files: Vec<_> = demands.iter().map(|d| d.file_id).collect();
            state
                .store
                .scans_behind_subtitles(&files, &state.node_id, now_ms())
                .await?
        } else {
            Vec::new()
        };
        for mut demand in demands {
            if let Some(after) = after.as_deref_mut() {
                *after = demand.probe_revision;
            }
            if dispatch == TitleDispatch::Maintenance {
                maintenance.examined(&demand, &scanner);
            }
            if deferred.contains(&demand.file_id) {
                continue;
            }
            let scanner_matches = demand.scanner_digest.as_deref() == Some(scanner.as_str());
            if demand.scanner_generation > generation
                || (demand.scanner_generation == generation && !scanner_matches)
            {
                continue;
            }
            if playback_only {
                if !scanner_matches {
                    continue;
                }
            } else if !ordinary_turn_may_take(&demand, &state.node_id) {
                continue;
            }
            let Some(file) = eligible_file(state, &demand, fel.as_deref()).await? else {
                continue;
            };
            let playback_recipe = if demand.playback_requested {
                let selected = plurx_core::transcode::dv_fel_qualification::pending_recipes(
                    &demand.probe_json,
                    file.size,
                    file.mtime,
                )
                .into_iter()
                .find(|request| {
                    Some(&request.backend_identity) == fel.as_ref()
                        && demand.playback_recipes.contains(&request.identity)
                })
                .map(|request| request.identity);
                let Some(identity) = selected else {
                    continue;
                };
                demand.playback_recipes = vec![identity.clone()];
                Some(identity)
            } else {
                None
            };
            let admission = if let Some(admission) = ordinary_admission.take() {
                admission
            } else {
                let Some(admission) = state
                    .transcode
                    .admit_dv_title(demand.playback_requested)
                    .await
                else {
                    return Ok(None);
                };
                admission
            };
            // Heavy-lane handoff may await a maintenance child's teardown.
            // Never claim a live turn using interest that expired meanwhile.
            if let Some(recipe) = playback_recipe.as_ref() {
                let current = state
                    .store
                    .dv_title_playback_demands(0, now_ms(), Some(file.id))
                    .await?;
                let mut still_requested = false;
                for latest in current {
                    if latest.probe_revision == demand.probe_revision
                        && latest.scanner_digest.as_deref() == Some(scanner.as_str())
                        && latest.playback_recipes.contains(recipe)
                        && eligible_file(state, &latest, fel.as_deref())
                            .await?
                            .is_some()
                    {
                        still_requested = true;
                        break;
                    }
                }
                if !still_requested {
                    continue;
                }
            }
            // A queued job whose claim this node's replica shows the claim
            // statement refusing is not bound or claimed this pass: neither
            // write would let it through (CLAIM-LOCAL-VERDICT-BUILD.md §3.5).
            // Its kind demand is what the bind repairs (and the bind rotates
            // the scanner), so while that group fails it binds as before. The
            // verdict reads the replica only: no quorum read on this path.
            if let Some(id) = &demand.queued_job_id {
                let verdict = state
                    .store
                    .claim_verdict(id, JobKind::DvTitleScan, &state.node_id, now_ms())
                    .await?;
                if let Some(ClaimVerdict {
                    block: Some(block),
                    kind_demand: true,
                }) = verdict
                {
                    crate::background_jobs::claim_skipped(JobKind::DvTitleScan, block);
                    crate::background_jobs::want_reader(
                        state.store.as_ref(),
                        &state.node_id,
                        std::slice::from_ref(id),
                    )
                    .await;
                    continue;
                }
            }
            // Existing current work already has its claimable binding. New
            // work needs the binding first so enqueue can validate its revision.
            let revision = if scanner_matches && demand.scanner_generation == generation {
                demand.probe_revision
            } else {
                let Some(revision) = state
                    .store
                    .bind_dv_title_demand(demand.probe_revision, &scanner, generation, now_ms())
                    .await?
                else {
                    continue;
                };
                revision
            };
            let reused = reusable_aggregate(&demand, revision);
            let existing_job = if scanner_matches && revision == demand.probe_revision {
                demand
                    .active_job_id
                    .as_ref()
                    .or(demand.queued_job_id.as_ref())
            } else {
                None
            };
            demand.probe_revision = revision;
            use sha2::{Digest, Sha256};
            let mut fel_requests: Vec<_> =
                plurx_core::transcode::dv_fel_qualification::pending_recipes(
                    &demand.probe_json,
                    file.size,
                    file.mtime,
                )
                .into_iter()
                .map(|r| r.identity)
                .collect();
            fel_requests.sort();
            let identity = hex::encode(Sha256::digest(
                serde_json::to_vec(&(
                    "dv-title-v2-exact-fel-recipes",
                    demand.file_id,
                    demand.probe_revision,
                    &scanner,
                    &fel_requests,
                ))
                .expect("title request identity"),
            ));
            let now = now_ms();
            let id = if let Some(id) = existing_job {
                id.clone()
            } else {
                let outcome = state
                    .store
                    .enqueue_job(EnqueueJob {
                        id: uuid::Uuid::new_v4().to_string(),
                        payload: JobPayload::DvTitleScan {
                            file_id: file.id,
                            source_size: file.size,
                            source_mtime: file.mtime,
                            probe_revision: demand.probe_revision,
                            scanner_digest: scanner.clone(),
                        },
                        dedupe_key: format!(
                            "dv-title-generation:{}:{}:{}",
                            file.id, demand.probe_revision, scanner
                        ),
                        priority: 0,
                        not_before_ms: now,
                        now_ms: now,
                        request: JobRequest {
                            scope: "dv-title".into(),
                            request_id: identity.clone(),
                            request_digest: identity,
                            consumer_kind: "dv_title_scan".into(),
                            consumer_ref: file.id.to_string(),
                            target_node_id: None,
                            deadline_ms: None,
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
                    } => job_id,
                    _ => continue,
                }
            };
            let Some(candidate) = state.store.background_job(&id).await? else {
                continue;
            };
            if prioritized
                && candidate.state != plurx_core::store::background_jobs::JobState::Queued
            {
                continue;
            }
            let Some((job, deadline)) = crate::background_jobs::claim_with_resolution(
                state.store.as_ref(),
                &candidate,
                ClaimJob {
                    job_id: id.clone(),
                    expected_revision: candidate.revision,
                    node_id: state.node_id.clone(),
                    boot_id: boot.into(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::DvTitleScan,
                    payload_version: 1,
                    now_ms: now,
                    dispatched_at_ms: now,
                },
            )
            .await?
            else {
                continue;
            };
            if dispatch == TitleDispatch::Maintenance {
                maintenance.claimed(&demand, &scanner);
            }
            let token = job
                .token
                .clone()
                .ok_or_else(|| StoreError::Task("claimed title has no token".into()))?;
            let active = ActiveBackgroundJob::start(
                Arc::clone(&state.store),
                Arc::clone(&authority),
                token,
                deadline,
                JobKind::DvTitleScan,
            )
            .await?;
            let cancel = CancellationToken::new();
            let yield_reason = YieldReason::default();
            #[cfg(target_os = "linux")]
            let file_id = file.id;
            #[cfg(target_os = "linux")]
            let probe_revision = demand.probe_revision;
            #[cfg(target_os = "linux")]
            let playback_requested = demand.playback_requested;
            // A borrowed job: this turn wants only its verdict.
            #[cfg(target_os = "linux")]
            let verdict_only = requalify && demand.fel_head_target.is_none();
            #[cfg(not(target_os = "linux"))]
            let verdict_only = false;
            #[cfg(target_os = "linux")]
            let task_tools = Arc::clone(&tools);
            // Idle admission also pays for stack slots in this branch. Keep
            // construction of the owned job outside the admission poll frame.
            let work = box_background_work(|| {
                execute(
                    state.clone(),
                    file,
                    demand,
                    reused,
                    tools,
                    admission,
                    job,
                    active,
                    cancel.clone(),
                    Arc::clone(&yield_reason),
                    verdict_only,
                )
            });
            return Ok(Some(Self {
                work,
                cancel,
                yield_reason,
                job_id: id,
                probe_pipeline,
                probe_after: None,
                #[cfg(target_os = "linux")]
                scanner,
                #[cfg(target_os = "linux")]
                tools: task_tools,
                #[cfg(target_os = "linux")]
                file_id,
                #[cfg(target_os = "linux")]
                probe_revision,
                #[cfg(target_os = "linux")]
                playback_requested,
                #[cfg(target_os = "linux")]
                playback_recipe,
                #[cfg(target_os = "linux")]
                live_after: 0,
                #[cfg(target_os = "linux")]
                requalify,
            }));
        }
        Ok(None)
    }

    /// Scheduler checks only locally readable, compatible, live ordinary work.
    /// Durable SQL excludes stale coordinators and other resource blockers.
    pub(super) async fn should_yield(&mut self, state: &ProbeDeps) -> Result<bool, StoreError> {
        #[cfg(target_os = "linux")]
        {
            let now = now_ms();
            if self.playback_requested {
                // Owned interest is checked directly, never through a page that
                // unrelated renewed viewers can push us out of.
                let own = state
                    .store
                    .dv_title_playback_demands(0, now, Some(self.file_id))
                    .await?;
                let fel = fel_backend(state, &self.tools).await;
                for demand in own {
                    if demand.probe_revision == self.probe_revision
                        && self
                            .playback_recipe
                            .as_ref()
                            .is_some_and(|recipe| demand.playback_recipes.contains(recipe))
                        && demand.scanner_digest.as_deref() == Some(self.scanner.as_str())
                        && eligible_file(state, &demand, fel.as_deref())
                            .await?
                            .is_some()
                    {
                        return Ok(false);
                    }
                }
                return Ok(self.yielding("title_playback_released"));
            }
            let demands = state
                .store
                .dv_title_playback_demands(self.live_after, now, None)
                .await?;
            if demands.is_empty() {
                self.live_after = 0;
            }
            let fel = fel_backend(state, &self.tools).await;
            for demand in demands {
                self.live_after = demand.probe_revision;
                if demand.scanner_digest.as_deref() != Some(self.scanner.as_str())
                    || eligible_file(state, &demand, fel.as_deref())
                        .await?
                        .is_none()
                {
                    continue;
                }
                if demand.file_id == self.file_id && demand.probe_revision == self.probe_revision {
                    // Promote this already-owned maintenance job.
                    return Ok(self.yielding("title_yielded_to_own_playback"));
                }
                if let Some(candidate) = demand.queued_job_id.as_deref() {
                    if state
                        .store
                        .dv_title_can_preempt(candidate, &self.job_id, &state.node_id, now)
                        .await?
                    {
                        return Ok(self.yielding("title_yielded_to_playback_title"));
                    }
                }
            }
        }
        Ok(probe_preempts(
            state,
            Some(&self.job_id),
            &self.probe_pipeline,
            &mut self.probe_after,
        )
        .await?
            && self.yielding("title_yielded_to_probe"))
    }

    /// Record why this attempt is about to be stopped; always true.
    fn yielding(&self, reason: &'static str) -> bool {
        let _ = self.yield_reason.set(reason);
        true
    }
    /// The stale-FEL title this `Requalify` turn measures, if it is one.
    #[cfg(target_os = "linux")]
    pub(super) fn requalified_title(&self) -> Option<i64> {
        self.requalify.then_some(self.file_id)
    }
    pub(super) async fn stop(mut self) -> bool {
        self.cancel.cancel();
        // Never drop the child future to release the lane: reap, settle, finish.
        self.work.as_mut().await
    }
}

/// Whether a runnable ordinary probe outranks the running title-lane job
/// `job_id` (a title scan or an F+ fit). Scheduler checks only locally
/// readable, compatible, live ordinary work; durable SQL excludes stale
/// coordinators and other resource blockers.
/// Whether a locally runnable ordinary probe should take the lane. `job_id`
/// is the running title or F+ job, whose priority the store compares; work
/// without a job row (the DV levels pass) yields to any runnable probe.
pub(super) async fn probe_preempts(
    state: &ProbeDeps,
    job_id: Option<&str>,
    probe_pipeline: &str,
    probe_after: &mut Option<CandidateCursor>,
) -> Result<bool, StoreError> {
    if !state
        .jobs
        .execution_authority()
        .may_execute_job(JobKind::MediaProbe)
        .await
    {
        return Ok(false);
    }
    let now = now_ms();
    let page = state
        .store
        .job_candidates(CandidateQuery {
            node_id: state.node_id.clone(),
            kinds: vec![JobKind::MediaProbe],
            after: probe_after.clone(),
            now_ms: now,
            limit: 128,
            admissible_only: false,
        })
        .await?;
    // Keep the keyset walk across scheduler ticks. A fixed first page can
    // hide runnable probes behind locally unreadable or stale candidates.
    *probe_after = page.next;
    for job in page.jobs {
        let Ok(JobPayload::MediaProbe {
            file_id,
            source_size,
            source_mtime,
            probe_digest,
            ..
        }) = job.supported_payload()
        else {
            continue;
        };
        if probe_digest != probe_pipeline {
            continue;
        }
        let Some(file) = state.store.get_file(file_id).await? else {
            continue;
        };
        if (file.size, file.mtime) != (source_size, source_mtime)
            || snapshot(&file.path).await != Some((source_size, source_mtime))
            || tokio::fs::File::open(&file.path).await.is_err()
        {
            continue;
        }
        let Some(job_id) = job_id else {
            return Ok(true);
        };
        if state
            .store
            .probe_can_preempt_title(&job.id, job_id, &state.node_id, now)
            .await?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

// The catalogue may already have an exact title verdict when the daemon
// starts. Make the installed backend available to routing before waiting for
// a new title job or for the ordinary source-probe lane to become idle.
#[cfg(target_os = "linux")]
pub(super) async fn initialize_native_fel_backend(state: &ProbeDeps) {
    if state.transcode.fel_qualification_capable() {
        let identity = match ToolSet::capture().await {
            Ok(Some(tools)) => fel_backend(state, &tools).await,
            _ => None,
        };
        state.transcode.observe_native_fel_backend(identity);
    }
}

/// Scheduling interest never substitutes for a locally readable current source
/// or for the backend able to satisfy its exact pending FEL recipe.
/// FEL verdicts measure the renderer, so its key is read only to form the FEL
/// identity; title demand itself is keyed by the scanner alone.
#[cfg(target_os = "linux")]
async fn fel_backend(state: &ProbeDeps, tools: &ToolSet) -> Option<String> {
    state
        .transcode
        .fel_identity(&tools.fel_reconstruction_identity())
        .await
        .ok()
}

async fn eligible_file(
    state: &ProbeDeps,
    demand: &TitleDemand,
    fel_backend: Option<&str>,
) -> Result<Option<plurx_core::domain::MediaFile>, StoreError> {
    let Some(file) = state.store.get_file(demand.file_id).await? else {
        return Ok(None);
    };
    if file.size != demand.source_size
        || file.mtime != demand.source_mtime
        || snapshot(&file.path).await != Some((file.size, file.mtime))
        || tokio::fs::File::open(&file.path).await.is_err()
    {
        return Ok(None);
    }
    #[cfg(target_os = "linux")]
    {
        let pending = plurx_core::transcode::dv_fel_qualification::pending_recipes(
            &demand.probe_json,
            file.size,
            file.mtime,
        );
        // Playback can only satisfy its exact attached recipe. Maintenance
        // may measure this node's native recipe while foreign requests wait.
        if demand.playback_requested {
            let exact = pending.iter().any(|request| {
                Some(request.backend_identity.as_str()) == fel_backend
                    && demand.playback_recipes.contains(&request.identity)
            });
            if !exact || !viewer_request_measurable(state, demand).await? {
                return Ok(None);
            }
        } else if fel_backend.is_none() && !pending.is_empty() {
            return Ok(None);
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = fel_backend;
        // Title publication leaves exact FEL requests open in the outbox.
        // Once an aggregate exists, leave that remaining work to its backend.
        if plurx_core::scan::dv_title::DvTitleStats::from_probe_json(&demand.probe_json)
            .is_some_and(|stats| stats.complete)
            && !plurx_core::transcode::dv_fel_qualification::pending_recipes(
                &demand.probe_json,
                file.size,
                file.mtime,
            )
            .is_empty()
        {
            return Ok(None);
        }
    }
    Ok(Some(file))
}

/// A settled title's M7 outcome is recorded under the M7 identity (the M7
/// sources this daemon was built from and the tools it runs) and the fitted
/// F+ table it saw. At the end of the walk over open evaluations, reopen a
/// bounded batch of
/// titles with no recorded outcome, or refused (`unsupported`) under another
/// identity or table, each with a queued title job; a later maintenance turn
/// runs them from their stored aggregate, without rescanning the title. The
/// store marks each reopen so a title reopens at most once per identity and
/// table. An M7 outcome is a record of the experiment that no playback
/// decision waits for, so the maintenance walk offers a reopened title behind
/// the titles still to be scanned ([`TitleMaintenanceCursor`]).
async fn reopen_stale_m7_titles(state: &ProbeDeps, tools: &ToolSet) {
    if state.m7_experiment_dir.is_none() {
        return;
    }
    let identity = super::m7_title::identity(tools);
    match state
        .store
        .reopen_stale_dv_m7_titles(
            &identity,
            plurx_core::transcode::dv_refit::FIT_VERSION,
            16,
            now_ms(),
        )
        .await
    {
        Ok(titles) if !titles.is_empty() => {
            tracing::info!(?titles, %identity, "reopened stale M7 titles for evaluation");
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "listing stale M7 titles"),
    }
}

/// Before a pass binds a title to this scanner, or lists titles under it,
/// keep the aggregates it would only reproduce. A read decides first, so a
/// pass with nothing to carry writes nothing. False when the carry cannot be
/// decided: bind nothing this pass rather than rotate.
async fn carry_title_aggregates(state: &ProbeDeps, scanner: &str, generation: i64) -> bool {
    match state
        .store
        .carry_forward_dv_title_verdicts(
            scanner,
            generation,
            &crate::dv_tools::title_scanner_predecessors(),
        )
        .await
    {
        Ok(0) => true,
        Ok(carried) => {
            tracing::info!(
                carried,
                "kept title aggregates this scanner reproduces from its predecessor"
            );
            true
        }
        Err(error) => {
            tracing::warn!(%error, "carrying title aggregates forward");
            false
        }
    }
}

/// Run the stale-FEL pass when it is due, before the scheduler picks this
/// turn's title. The listing lives in memory, so a restarted node has none
/// until a pass runs. Run inside the maintenance turn, the pass filled the
/// listing and the same turn then claimed a maintenance title: the first turn
/// after every restart gave a disk's only background reader to an M7
/// evaluation, ahead of the titles just listed for that disk (seen
/// 2026-12-23), and a node restarted often never reached them. Not gated on an
/// idle title backlog either: a scanner change rebuilds that backlog, and an
/// idle-only pass would never run while it drains. Work under the lane's own
/// idle admission, released before the turn takes its own; a pass that cannot
/// start stays due.
#[cfg(target_os = "linux")]
pub(super) async fn refresh_stale_fel_titles(state: &ProbeDeps) {
    if !state.transcode.fel_stale_pass_due()
        || !state
            .jobs
            .execution_authority()
            .may_execute_job(JobKind::DvTitleScan)
            .await
    {
        return;
    }
    let Some(_admission) = state.transcode.admit_dv_title(false).await else {
        return;
    };
    let tools = match ToolSet::capture().await {
        Ok(Some(tools)) => tools,
        Ok(None) => return,
        Err(error) => {
            tracing::debug!(%error, "title scanner unavailable");
            return;
        }
    };
    let scanner = tools.title_scanner_digest();
    if !carry_title_aggregates(state, &scanner, crate::dv_tools::TITLE_SCANNER_GENERATION).await {
        return;
    }
    state.transcode.fel_stale_pass_started();
    stale_fel_pass(state, &tools, &scanner).await;
}

/// A reconstruction, recipe or encoder-class change leaves every FEL verdict
/// measured under the old identity. Once per stale-FEL interval, whatever
/// title work waits: retire the pre-v4 verdicts, requests and v1 verdicts no
/// v4 lookup reads (a store write, no measurement, whatever the FEL setting);
/// then list the stale titles for this node's `Requalify` turns, which
/// request and claim one title's measurement at a time on its existing
/// aggregate: no rescan. The titles this node's sweep already reopened come
/// first, read from their durable waiters, so a refused claim or a restart
/// does not drop them. With FEL re-encoding off, or no FEL backend, the
/// listing is emptied and this node's queued sweep reopens are ended: only
/// this node may claim them, and while it cannot measure they would hold each
/// title's one job from the nodes that can. Nothing is lost with them: the
/// title stays stale, so the first pass that can measure lists it again.
#[cfg(target_os = "linux")]
async fn stale_fel_pass(state: &ProbeDeps, tools: &ToolSet, scanner: &str) {
    const STALE_LISTING: u32 = 128;
    retire_obsolete_fel(state).await;
    let titles = match stale_fel_listing(state, tools, scanner, STALE_LISTING).await {
        Some(titles) => titles,
        None => {
            if let Err(error) = state
                .store
                .retire_dv_fel_requalification(&state.node_id, now_ms(), STALE_LISTING)
                .await
            {
                tracing::warn!(%error, "ending FEL re-qualification this node cannot measure");
            }
            Vec::new()
        }
    };
    state.transcode.list_stale_fel_titles(titles);
}

/// The titles this node's `Requalify` turns should measure. `None` while
/// this node cannot measure at all: FEL re-encoding or DV conversion off, or
/// no FEL backend. Empty when the pass cannot read its inputs this time.
#[cfg(target_os = "linux")]
async fn stale_fel_listing(
    state: &ProbeDeps,
    tools: &ToolSet,
    scanner: &str,
    limit: u32,
) -> Option<Vec<i64>> {
    use plurx_core::store::{keys, stored_switch};
    if !state.transcode.fel_qualification_capable() {
        return None;
    }
    let identity = match state
        .transcode
        .fel_identity(&tools.fel_reconstruction_identity())
        .await
    {
        Ok(identity) => identity,
        Err(error) => {
            tracing::debug!(%error, "FEL identity unavailable for re-qualification");
            return Some(Vec::new());
        }
    };
    // The same switches and defaults the measurement request applies.
    for (key, default) in [(keys::DV_FEL_REENCODE, false), (keys::DV_CONVERT, true)] {
        match state.store.get_setting(key).await {
            Ok(value) if stored_switch(value.as_deref(), default) => {}
            Ok(_) => return None,
            Err(error) => {
                tracing::warn!(%error, key, "reading a DV setting for FEL re-qualification");
                return Some(Vec::new());
            }
        }
    }
    match state
        .store
        .dv_fel_stale_titles(&identity, scanner, &state.node_id, now_ms(), limit)
        .await
    {
        Ok(titles) => Some(titles),
        Err(error) => {
            tracing::warn!(%error, "listing FEL titles to re-qualify");
            Some(Vec::new())
        }
    }
}

/// Drain the store's obsolete FEL state (pre-v4 rows, and every FEL key on a
/// title scanned as MEL) a bounded page at a time. Every node
/// runs it; the write is idempotent, so concurrent passes only shorten it.
#[cfg(target_os = "linux")]
async fn retire_obsolete_fel(state: &ProbeDeps) {
    const PAGE: u32 = 64;
    const PAGES_PER_PASS: usize = 8;
    for _ in 0..PAGES_PER_PASS {
        match state.store.retire_obsolete_dv_fel(PAGE).await {
            Ok(0) => return,
            Ok(retired) => {
                tracing::info!(target: "plurxd::dv", retired, "retired obsolete FEL state")
            }
            Err(error) => {
                tracing::warn!(%error, "retiring pre-v4 FEL verdicts");
                return;
            }
        }
    }
}

/// The title's settlement after its M7 evaluation: the outcome to publish
/// with the aggregate (`None`: M7 did not run, record nothing), or a yield
/// that keeps the aggregate for the retry.
fn m7_settlement(
    aggregate: &TitleOutput,
    evaluation: super::m7_title::Evaluation,
    identity: &str,
    interrupted: bool,
    now: i64,
) -> Result<Option<M7TitleOutcome>, JobSettlement> {
    use super::m7_title::EvaluationError;
    let deferred = match &evaluation {
        Ok(_) => false,
        Err(error @ EvaluationError::Deferred(_)) => {
            tracing::debug!(file_id = aggregate.file_id, %error, "maintenance M7 retry pending");
            true
        }
        Err(error @ (EvaluationError::Unsupported(_) | EvaluationError::Inconclusive(_))) => {
            tracing::debug!(file_id = aggregate.file_id, %error, "maintenance M7 experiment ended");
            false
        }
    };
    let (reason, delay) = if interrupted {
        ("title_interrupted", 5_000)
    } else if deferred {
        ("m7_retry_pending", 30_000)
    } else {
        return Ok(super::m7_title::outcome_record(&evaluation, identity));
    };
    Err(JobSettlement::Yield {
        error_code: Some(reason.into()),
        not_before_ms: now.saturating_add(delay),
        checkpoint: Some(serde_json::json!({"fel_title_aggregate": aggregate})),
    })
}

async fn complete_title<E, P>(
    demand: &TitleDemand,
    output: TitleOutput,
    identity: &str,
    evaluate: E,
    interrupted: impl FnOnce() -> bool,
    publish: impl FnOnce(TitleOutput, Option<M7TitleOutcome>) -> P,
    retry_at: impl FnOnce() -> i64,
) -> Result<(), JobSettlement>
where
    E: Future<Output = (super::m7_title::Evaluation, Option<String>)>,
    P: Future<Output = Result<JobPublishOutcome, StoreError>>,
{
    // The native_fel_head waiter reopens an already-settled title only to
    // rebuild that node's local prefix: M7 does not run, and the
    // generation's recorded outcome stays as it was.
    let (evaluation, observed_fit) = if demand.fel_head_target.is_some() {
        (Ok(super::m7_title::Evaluated::Skipped), None)
    } else {
        evaluate.await
    };
    let m7 =
        m7_settlement(&output, evaluation, identity, interrupted(), now_ms())?.map(|mut m7| {
            m7.observed_fit_table = observed_fit;
            m7
        });
    match publish(output.clone(), m7).await {
        Ok(JobPublishOutcome::Published { .. } | JobPublishOutcome::AlreadyPublished { .. }) => {
            Ok(())
        }
        Ok(JobPublishOutcome::ArtifactConflict) => Err(JobSettlement::Yield {
            error_code: Some("m7_fit_changed".into()),
            not_before_ms: now_ms().saturating_add(5_000),
            checkpoint: Some(serde_json::json!({"fel_title_aggregate": output})),
        }),
        Ok(JobPublishOutcome::LostOwnership | JobPublishOutcome::SourceChanged) => {
            Err(JobSettlement::Stop {
                error_code: "title_publication_fenced".into(),
            })
        }
        Err(error) => {
            tracing::warn!(%error, "title publication unavailable");
            Err(JobSettlement::Retry {
                error_code: "title_publication_failed".into(),
                not_before_ms: retry_at(),
            })
        }
    }
}

/// The aggregate this title's job may settle with instead of reading the
/// file: one stored under the generation the worker's bind left unchanged.
/// Only a publisher bound to that generation's scanner stores one (an index
/// pass's ride-along, or an earlier job), and a bind to another scanner
/// rotates the generation and drops it in the same transaction — so a
/// generation that moved, or a document read before it moved, reuses nothing.
pub(super) fn reusable_aggregate(
    demand: &TitleDemand,
    bound_revision: i64,
) -> Option<plurx_core::scan::dv_title::DvTitleStats> {
    if bound_revision != demand.probe_revision || !demand.aggregate_current {
        return None;
    }
    plurx_core::scan::dv_title::DvTitleStats::from_probe_json(&demand.probe_json)
}

#[expect(
    clippy::too_many_arguments,
    reason = "one owned title attempt retains source, tools, physical and durable admission"
)]
async fn execute(
    state: ProbeDeps,
    file: plurx_core::domain::MediaFile,
    demand: TitleDemand,
    reused: Option<plurx_core::scan::dv_title::DvTitleStats>,
    tools: Arc<ToolSet>,
    admission: crate::fragment_admission::FragmentAdmission,
    job: plurx_core::store::background_jobs::BackgroundJob,
    active: ActiveBackgroundJob,
    shutdown: CancellationToken,
    yield_reason: YieldReason,
    verdict_only: bool,
) -> bool {
    #[cfg(not(target_os = "linux"))]
    let _ = verdict_only;
    // One new Arc allocation shares this SAME moved original admission with
    // its native/pipe cleanup. This lifetime carrier is no finite peak bound.
    let admission = Arc::new(admission);
    let fence = active.fence();
    let cancel = fence.loss_token().child_token();
    // Stage and elapsed for Activity, keyed by this attempt's job id and
    // fence. Dropping it on any return (published, failed, yielded, fenced
    // out, or unwound) removes the row, so no finished attempt reads as
    // running.
    let progress_guard = job
        .token
        .as_ref()
        .map(|token| Arc::clone(&state.jobs).start_title_progress(token, file.id));
    let progress = progress_guard
        .as_ref()
        .map(|guard| guard.as_ref() as &dyn AnalysisProgressSink);
    let reused = reused.or_else(|| {
        job.checkpoint
            .as_ref()
            .and_then(|checkpoint| checkpoint.get("fel_title_aggregate"))
            .and_then(|value| serde_json::from_value::<TitleOutput>(value.clone()).ok())
            .filter(|out| {
                out.file_id == file.id
                    && out.probe_revision == demand.probe_revision
                    && out.source_size == file.size
                    && out.source_mtime == file.mtime
                    && out.scanner_digest == tools.title_scanner_digest()
                    && out.stats.complete
            })
            .map(|out| out.stats)
    });
    let source_version = crate::fragment_index_cluster::inspect_source(&file)
        .await
        .ok();
    // Native FEL prewarm targets exist only where the native backend runs.
    #[cfg(target_os = "linux")]
    let prewarm_target = state.transcode.native_fel_head_target_file() == Some(file.id);
    #[cfg(not(target_os = "linux"))]
    let prewarm_target = false;
    let mode = if demand.playback_requested {
        TitleAcquisitionMode::Playback
    } else if prewarm_target {
        TitleAcquisitionMode::NativePrewarm
    } else {
        TitleAcquisitionMode::Maintenance
    };
    // A whole-title scan cannot checkpoint (its aggregate lives in the
    // scanner), so viewer demand parks it rather than costing a re-read.
    let result = acquire_title(
        mode,
        reused,
        super::run_source_admitted_parkable(
            state.transcode.as_ref(),
            &admission,
            &cancel,
            &shutdown,
            progress,
            &fence,
            || async {
                source_version.is_some()
                    && tools.is_current().await
                    && crate::fragment_index_cluster::inspect_source(&file)
                        .await
                        .ok()
                        == source_version
            },
            // Reported when the scan first runs: a reused aggregate or a
            // viewer's qualification-only turn never reaches it.
            async {
                report_stage(progress, dv_title_stage::SCANNING);
                super::dv_title::scan(
                    &file,
                    &demand.probe_json,
                    &tools,
                    state.transcode.runtime_cache_dir(),
                )
                .await
            },
        ),
        #[cfg(target_os = "linux")]
        box_background_work(|| {
            qualify_owned(
                &state,
                &file,
                &demand,
                &tools,
                &admission,
                &cancel,
                &shutdown,
                &fence,
                &source_version,
                progress,
            )
        }),
        #[cfg(not(target_os = "linux"))]
        std::future::ready(QualifyEnd::NotDue),
    )
    .await;
    if let Ok((TitleAcquisition::QualificationOnly(reused), end)) = result {
        // The independently stored quality receipt can serve the viewer now.
        // Complete-title statistics remain separate maintenance work: never
        // use a live admission to scan the full source or invent an aggregate.
        let settlement =
            if snapshot(&file.path).await != Some((demand.source_size, demand.source_mtime)) {
                JobSettlement::Stop {
                    error_code: "title_source_changed".into(),
                }
            } else {
                // A turn the scheduler stopped keeps its reason.
                let interrupted = shutdown.is_cancelled() || cancel.is_cancelled();
                #[cfg(target_os = "linux")]
                let owed = !interrupted
                    && measurement_owed(
                        &state,
                        &file,
                        &tools,
                        Some(demand.playback_recipes.as_slice()),
                    )
                    .await;
                #[cfg(not(target_os = "linux"))]
                let owed = false;
                let aggregate = reused.map(|stats| TitleOutput {
                    file_id: file.id,
                    probe_revision: demand.probe_revision,
                    source_size: demand.source_size,
                    source_mtime: demand.source_mtime,
                    scanner_digest: tools.title_scanner_digest(),
                    stats,
                });
                hand_back(
                    if interrupted {
                        QualifyEnd::Interrupted
                    } else {
                        end
                    },
                    owed,
                    interruption_code(&yield_reason),
                    aggregate.as_ref(),
                    now_ms(),
                )
            };
        if let Err(error) = fence.settle(settlement).await {
            tracing::warn!(%error,"title qualification continuation unavailable");
        }
        active.finish().await;
        drop(admission);
        return false;
    }
    let mut published = false;
    let settlement = if shutdown.is_cancelled() || cancel.is_cancelled() {
        // A manual cancel/source supersession has already invalidated our token,
        // so this cannot turn it back into queued work. A scheduler preemption
        // has not: its ordinary Yield retains the same durable demand.
        Some(JobSettlement::Yield {
            error_code: Some(interruption_code(&yield_reason).into()),
            not_before_ms: now_ms().saturating_add(5000),
            checkpoint: None,
        })
    } else if snapshot(&file.path).await != Some((demand.source_size, demand.source_mtime)) {
        Some(JobSettlement::Stop {
            error_code: "title_source_changed".into(),
        })
    } else {
        match result {
            Ok((TitleAcquisition::Complete(stats), end)) => {
                #[cfg(not(target_os = "linux"))]
                let _ = end;
                // A title this scan found to have no full layer (MEL, or RPUs
                // that disagree) is never FEL-qualified: a request left on it
                // can never be answered by a measurement, so it must not hold
                // the aggregate back.
                #[cfg(target_os = "linux")]
                let full_layer = !plurx_core::scan::dv_title::el_kind_rules_out_fel(stats.el_kind);
                let output = TitleOutput {
                    file_id: file.id,
                    probe_revision: demand.probe_revision,
                    source_size: demand.source_size,
                    source_mtime: demand.source_mtime,
                    scanner_digest: tools.title_scanner_digest(),
                    stats,
                };
                #[cfg(target_os = "linux")]
                let pending_here =
                    full_layer && measurement_owed(&state, &file, &tools, None).await;
                #[cfg(not(target_os = "linux"))]
                let pending_here = false;
                #[cfg(target_os = "linux")]
                let handed_back = verdict_only.then(|| {
                    hand_back(
                        end,
                        pending_here,
                        interruption_code(&yield_reason),
                        Some(&output),
                        now_ms(),
                    )
                });
                #[cfg(not(target_os = "linux"))]
                let handed_back: Option<JobSettlement> = None;
                if handed_back.is_some() {
                    handed_back
                } else if pending_here {
                    Some(JobSettlement::Yield {
                        error_code: Some("fel_recipe_pending".into()),
                        not_before_ms: now_ms().saturating_add(5000),
                        checkpoint: Some(serde_json::json!({"fel_title_aggregate":output})),
                    })
                } else {
                    let context = super::m7_comparison::TitleContext {
                        renditions: state.renditions,
                        store: state.store.as_ref(),
                        transcode: state.transcode.as_ref(),
                        runtime_cache: &state.runtime_cache_dir,
                        experiment_dir: state.m7_experiment_dir.as_deref(),
                        ffmpeg: &state.ffmpeg,
                        file: &file,
                        demand: &demand,
                        tools: &tools,
                        admission: &admission,
                        fence: &fence,
                        cancel: &cancel,
                        shutdown: &shutdown,
                        progress,
                    };
                    let identity = super::m7_title::identity(&tools);
                    let outcome = complete_title(
                        &demand,
                        output,
                        &identity,
                        super::m7_title::evaluate(&context, &stats),
                        || cancel.is_cancelled() || shutdown.is_cancelled(),
                        |output, m7| {
                            report_stage(progress, dv_title_stage::PUBLISHING);
                            fence.publish_dv_title(output, m7)
                        },
                        || {
                            now_ms().saturating_add(crate::background_jobs::retry_delay_ms(
                                &job.id,
                                job.failed_attempts,
                            ))
                        },
                    )
                    .await;
                    published = outcome.is_ok();
                    outcome.err()
                }
            }
            Ok((TitleAcquisition::QualificationOnly(_), _)) => {
                unreachable!("live work returned after yielding")
            }
            Err(error) => Some(scan_failure_settlement(
                &error,
                &job.id,
                job.failed_attempts,
            )),
        }
    };
    if let Some(settlement) = settlement {
        if let Err(error) = fence.settle(settlement).await {
            tracing::warn!(%error,"title settlement unavailable");
        }
    }
    active.finish().await;
    drop(admission);
    published
}

#[cfg(target_os = "linux")]
#[expect(
    clippy::too_many_arguments,
    reason = "qualification retains the title attempt's source, fence and admission"
)]
async fn qualify_owned(
    state: &ProbeDeps,
    file: &plurx_core::domain::MediaFile,
    demand: &TitleDemand,
    tools: &ToolSet,
    admission: &Arc<crate::fragment_admission::FragmentAdmission>,
    cancel: &CancellationToken,
    shutdown: &CancellationToken,
    fence: &crate::background_jobs::JobFence,
    source_version: &Option<String>,
    progress: Option<&dyn AnalysisProgressSink>,
) -> QualifyEnd {
    let deps = super::fel_qualification::QualificationDeps {
        store: state.store.as_ref(),
        transcode: state.transcode.as_ref(),
        runtime_cache: &state.runtime_cache_dir,
    };
    let qualification = cancel.child_token();
    let result = super::run_source_admitted_probe(
        state.transcode.as_ref(),
        admission,
        &qualification,
        shutdown,
        progress,
        fence,
        || async {
            source_version.is_some()
                && tools.is_current().await
                && crate::fragment_index_cluster::inspect_source(file)
                    .await
                    .ok()
                    == *source_version
        },
        async {
            if demand.playback_requested {
                super::fel_qualification::qualify_requested_if_due(
                    deps,
                    file,
                    &demand.probe_json,
                    tools,
                    admission,
                    &qualification,
                    demand
                        .playback_recipes
                        .first()
                        .map(String::as_str)
                        .unwrap_or(""),
                    progress,
                )
                .await
            } else {
                let recipe = maintenance_recipe(
                    demand,
                    state.transcode.native_fel_head_target_file() == Some(file.id),
                );
                let verdict = super::fel_qualification::qualify_maintenance_if_due(
                    deps,
                    file,
                    &demand.probe_json,
                    tools,
                    admission,
                    &qualification,
                    recipe,
                    progress,
                )
                .await;
                if verdict.is_ok() {
                    if let Some(version) = source_version.as_deref() {
                        // Only a head target renders; every other title
                        // returns at once.
                        if state.transcode.native_fel_head_target_file() == Some(file.id) {
                            report_stage(progress, dv_title_stage::PREPARING_PLAYBACK);
                        }
                        let prepared = box_background_work(|| {
                            state.transcode.prepare_native_fel_head(
                                file,
                                version,
                                Arc::new(tools.clone()),
                                admission,
                                &qualification,
                            )
                        })
                        .await;
                        if let Err(reason) = prepared {
                            tracing::debug!(target: "plurxd::dv", file_id = file.id, %reason,
                                "native FEL head preparation deferred");
                        }
                    }
                }
                verdict
            }
        },
    )
    .await;
    match &result {
        Ok(super::fel_qualification::Qualification::Stored(verdict)) => {
            tracing::debug!(target: "plurxd::dv", file_id = file.id,
                            admitted = verdict.admitted, "FEL qualification stored");
        }
        Ok(outcome) => {
            tracing::debug!(target: "plurxd::dv", file_id = file.id, ?outcome, "FEL qualification");
        }
        Err(error) => {
            tracing::warn!(target: "plurxd::dv", file_id = file.id, %error,
                            "FEL qualification did not complete; the title keeps the plain conversion");
        }
    }
    qualify_end(&result, qualification.is_cancelled())
}

/// A viewer's bounded quality receipt and the maintenance aggregate are
/// independent outputs. Constructing a scan future never starts its I/O.
enum TitleAcquisition {
    QualificationOnly(Option<plurx_core::scan::dv_title::DvTitleStats>),
    Complete(plurx_core::scan::dv_title::DvTitleStats),
}

/// Settle a complete-title scan that produced no aggregate.
///
/// A service interruption (pause, budget or grant) is contention, not a fault
/// in the title, so it yields without charging the attempt budget, as a
/// scheduler preemption does; charging it would let source contention
/// permanently fail a readable title. A storage read failure is charged like
/// any other transient read failure (the probe and subtitle paths do the
/// same), so a bad sector stays bounded by the attempt limit, but under its own
/// code. A content refusal of cleanly read, unchanged input is a verdict on
/// those bytes under this scanner: rereading them reaches the same refusal, so
/// the job fails once as `title_scan_refused`, which settles the title's
/// demand for that probe revision and scanner digest. A changed file (a new
/// probe revision) or a new scanner re-opens it. Any other scanner failure
/// stays a charged `title_scan_failed`. Every retry keeps the backoff, so a
/// whole-title read never restarts in a tight loop.
fn scan_failure_settlement(
    error: &TitleScanError,
    job_id: &str,
    failed_attempts: i64,
) -> JobSettlement {
    let not_before_ms = now_ms().saturating_add(crate::background_jobs::retry_delay_ms(
        job_id,
        failed_attempts,
    ));
    match error {
        TitleScanError::SourceInterrupted(_) => {
            tracing::info!(%error, job = job_id, "complete-title scan source interrupted");
            JobSettlement::Yield {
                error_code: Some("title_source_interrupted".into()),
                not_before_ms,
                checkpoint: None,
            }
        }
        TitleScanError::SourceReadFailed(_) => {
            tracing::warn!(%error, job = job_id, "complete-title scan source read failed");
            JobSettlement::Retry {
                error_code: "title_source_read_failed".into(),
                not_before_ms,
            }
        }
        TitleScanError::Refused(_) => {
            tracing::warn!(%error, job = job_id, "complete-title scan refused the title");
            JobSettlement::Fail {
                error_code: "title_scan_refused".into(),
            }
        }
        TitleScanError::Failed(_) => {
            tracing::warn!(%error, job = job_id, "complete-title scan failed");
            JobSettlement::Retry {
                error_code: "title_scan_failed".into(),
                not_before_ms,
            }
        }
    }
}

enum TitleAcquisitionMode {
    Playback,
    NativePrewarm,
    Maintenance,
}

async fn acquire_title<S, Q>(
    mode: TitleAcquisitionMode,
    reused: Option<plurx_core::scan::dv_title::DvTitleStats>,
    scan: S,
    qualify: Q,
) -> Result<(TitleAcquisition, QualifyEnd), TitleScanError>
where
    S: Future<Output = Result<plurx_core::scan::dv_title::DvTitleStats, TitleScanError>>,
    Q: Future<Output = QualifyEnd>,
{
    let scan = async {
        match reused {
            Some(stats) => Ok(stats),
            None => scan.await,
        }
    };
    let (stats, end) = match mode {
        TitleAcquisitionMode::Playback => {
            let end = qualify.await;
            return Ok((TitleAcquisition::QualificationOnly(reused), end));
        }
        TitleAcquisitionMode::NativePrewarm => {
            let end = qualify.await;
            (scan.await?, end)
        }
        TitleAcquisitionMode::Maintenance => {
            let stats = scan.await?;
            (stats, qualify.await)
        }
    };
    Ok((TitleAcquisition::Complete(stats), end))
}
