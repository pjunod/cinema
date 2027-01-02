//! Reconciliation of pre-worker analysis requests whose engine, source,
//! target or copy recipe changed. The admin page previews and applies the
//! first three; the fragment-index worker applies the retired-engine and
//! retired-recipe parts on every pass
//! (`AppState::reconcile_retired_analysis_requests`).

use std::collections::BTreeMap;

use plurx_core::store::{
    subtitle_source_pipeline_version, AnalysisRequest, LiveAnalysisEngines, NewAnalysisRequest,
    Store, StrandedRemedy, SubtitleSourceStamp,
};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::api_error::ApiError;

/// What reconciliation reads: the Store, this node's id, and — on a
/// replicated node — the peer activity inventory that carries each worker's
/// engine digest. The admin handler builds it from `AppState`; the
/// fragment-index worker from its `JobManager`.
#[derive(Clone, Copy)]
pub struct ReconcileContext<'a> {
    pub store: &'a dyn Store,
    pub node_id: &'a str,
    pub jobs: Option<&'a plurxd_cluster::cluster::Jobs>,
    pub peers: Option<&'a dyn PeerEngines>,
    /// This binary's build label, compared with what every peer reports
    /// before a recipe is called retired ([`every_member_runs_this_build`]).
    pub build: &'a str,
}

/// Only the activity transport interprets peer replies. An unavailable
/// inventory must still refuse reconciliation, even if local facts exist.
#[async_trait::async_trait]
pub trait PeerEngines: Send + Sync {
    /// Add each fresh peer's engine digest and, where it reports one, its
    /// binary's build label.
    async fn extend_engines(
        &self,
        engines: &mut BTreeMap<String, String>,
        builds: &mut BTreeMap<String, String>,
    ) -> Result<(), ApiError>;
}

/// The candidate reasons the background reconciler acts on, one per
/// [`StrandedRemedy`] it can apply: the request's target reports, fresh, a
/// different engine digest (`engine_changed`), or the target is not a
/// committed member and the row is re-homed here (`target_changed`). Source
/// changes stay with the operator's page.
pub(crate) const RETIRED_ENGINE_REASON: &str = "engine_changed";
pub(crate) const ABSENT_TARGET_REASON: &str = "target_changed";
/// The engine still runs, but no live worker's copy recipe yields the queued
/// build's pipeline digest any more ([`recipe_candidate_in`]).
pub(crate) const RETIRED_RECIPE_REASON: &str = "recipe_changed";

#[derive(Serialize)]
pub struct Candidate {
    pub request_id: String,
    pub candidate_id: String,
    pub file_id: String,
    pub title: String,
    pub target_node_id: String,
    pub replacement_node_id: String,
    pub reason: &'static str,
    pub eligible: bool,
    #[serde(skip)]
    pub replacement: Option<NewAnalysisRequest>,
}

/// The live engine set as last read, for callers that must not wait on a
/// peer fan-out (an enqueue on the playback path). Every successful
/// inventory read refreshes it; older than [`LIVE_ENGINES_TTL`] it is
/// unknown.
static LIVE_ENGINES: std::sync::RwLock<
    Option<(std::time::Instant, std::sync::Arc<LiveAnalysisEngines>)>,
> = std::sync::RwLock::new(None);
const LIVE_ENGINES_TTL: std::time::Duration = std::time::Duration::from_secs(90);

/// The engines live workers ran at the last inventory read, or `None` when
/// there has been none recently. Feeds the enqueue caps
/// (`enqueue_analysis_request_with`, `enqueue_or_promote_subtitle_source_with`),
/// which treat `None` as "count every active row", and the rule for which
/// failures can run again, which compares a request with what its own target
/// reports. Carries no membership, so a node missing here is unknown, not gone.
pub fn live_engines_snapshot() -> Option<std::sync::Arc<LiveAnalysisEngines>> {
    let guard = LIVE_ENGINES.read().ok()?;
    let (at, live) = guard.as_ref()?;
    (at.elapsed() <= LIVE_ENGINES_TTL && !live.engines.is_empty()).then(|| live.clone())
}

fn publish_live_engines(engines: &BTreeMap<String, String>) {
    let live = std::sync::Arc::new(LiveAnalysisEngines {
        engines: engines.clone(),
        members: None,
    });
    if let Ok(mut guard) = LIVE_ENGINES.write() {
        *guard = Some((std::time::Instant::now(), live));
    }
}

/// Every live worker's fragment-index engine digest by node: this node's,
/// when its engine is current, and each voter peer whose activity snapshot
/// reported one inside the last 30 seconds. A node absent here retires
/// nothing, neither its failures nor its queued requests: an unreported or
/// stale worker is not evidence of a new engine.
pub async fn engines_in(ctx: ReconcileContext<'_>) -> Result<BTreeMap<String, String>, ApiError> {
    Ok(inventory_in(ctx).await?.0)
}

/// [`engines_in`], with the build label each of those workers reported.
async fn inventory_in(
    ctx: ReconcileContext<'_>,
) -> Result<(BTreeMap<String, String>, BTreeMap<String, String>), ApiError> {
    let (engines, builds) = read_engines(ctx).await?;
    publish_live_engines(&engines);
    Ok((engines, builds))
}

/// Whether every committed member reports, fresh, an engine and this very
/// build. A copy recipe is code, not only an engine: a member on another
/// build may still yield a digest this one no longer does, and a silent one
/// may be on any build. Until all agree, no recipe is known to be retired.
/// A build that cannot name its commit agrees with nobody but itself.
fn every_member_runs_this_build(
    ctx: ReconcileContext<'_>,
    live: &LiveAnalysisEngines,
    builds: &BTreeMap<String, String>,
) -> bool {
    live.every_member_reports()
        && live.members.as_ref().is_some_and(|members| {
            members.iter().all(|member| {
                member == ctx.node_id
                    || (ctx.build != "unknown"
                        && !ctx.build.ends_with("-dirty")
                        && builds.get(member).is_some_and(|build| build == ctx.build))
            })
        })
}

/// The committed members, this node included, for the absent-target remedy:
/// `{this node}` on a single node, `None` when replicated membership could
/// not be read (which disables that remedy rather than guessing).
async fn read_members(ctx: ReconcileContext<'_>) -> Option<std::collections::BTreeSet<String>> {
    ctx.jobs?.reconciliation_members(ctx.node_id).await.ok()
}

async fn read_engines(
    ctx: ReconcileContext<'_>,
) -> Result<(BTreeMap<String, String>, BTreeMap<String, String>), ApiError> {
    let mut engines = BTreeMap::new();
    let mut builds = BTreeMap::from([(ctx.node_id.to_owned(), ctx.build.to_owned())]);
    if crate::ffmpeg::fragment_index_engine_is_current().await {
        engines.insert(
            ctx.node_id.to_owned(),
            crate::ffmpeg::fragment_index_engine_digest().await,
        );
    }
    if let (Some(jobs), Some(peers)) = (ctx.jobs, ctx.peers) {
        if !jobs.clustered() {
            return Ok((engines, builds));
        }
        peers.extend_engines(&mut engines, &mut builds).await?;
    }
    Ok((engines, builds))
}

/// Whether `old` should be replaced, and by what — the same decision for an
/// operator's previewed apply and for the background reconciler.
pub async fn candidate_in(
    ctx: ReconcileContext<'_>,
    old: &AnalysisRequest,
    engines: &BTreeMap<String, String>,
    reassign: bool,
) -> Result<Candidate, ApiError> {
    let mut row = Candidate {
        request_id: old.request_id.clone(),
        candidate_id: String::new(),
        file_id: old.file_id.to_string(),
        title: format!("File {}", old.file_id),
        target_node_id: old.target_node_id.clone(),
        replacement_node_id: old.target_node_id.clone(),
        reason: "current",
        eligible: false,
        replacement: None,
    };
    // A submitted request is decided below: only a retired engine frees it.
    let submitted = old.state == "submitted" && old.component == "fragment_index";
    if !(submitted || (old.state == "queued" && old.result_cache_key.is_empty()))
        || old.cancel_requested
    {
        row.reason = "worker_owned";
        return Ok(row);
    }
    if old.component != "fragment_index" {
        row.reason = "other_component";
        return Ok(row);
    }
    if old.requested_generation.starts_with("predict:")
        || old
            .pipeline_version
            .starts_with(plurx_core::store::analysis_coordination::PIPELINE_PREFIX)
    {
        row.reason = "producer_owned";
        return Ok(row);
    }
    let Some(file) = ctx.store.get_file(old.file_id).await? else {
        row.reason = "source_missing";
        return Ok(row);
    };
    if let Some(item) = ctx.store.get_item(file.item_id).await? {
        row.title = item.title;
    }
    let engine = if let Some(engine) = engines.get(&old.target_node_id) {
        engine
    } else if reassign {
        let Some(engine) = engines.get(ctx.node_id) else {
            row.reason = "worker_unknown";
            return Ok(row);
        };
        // A redirected request must have a source on its new node. The normal
        // worker still owns full attestation; this bounded check is only admission.
        if !matches!(
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                crate::fragment_index_cluster::inspect_copy_source(&file)
            )
            .await,
            Ok(Ok(_))
        ) {
            row.reason = "source_unavailable";
            return Ok(row);
        }
        ctx.node_id.clone_into(&mut row.replacement_node_id);
        engine
    } else {
        row.reason = "worker_unknown";
        return Ok(row);
    };
    // Its build is a worker's to run while some engine still yields it.
    // The write checks the build again; this keeps a preview from offering a
    // row it would refuse.
    if submitted
        && (engines.values().any(|live| live == &old.pipeline_version)
            || ctx
                .store
                .cluster_fragment_index_job(&old.result_cache_key, &old.target_node_id)
                .await?
                .is_none_or(|build| build.state != "queued"))
    {
        row.reason = "worker_owned";
        return Ok(row);
    }
    // The forced-successor uniqueness key deliberately spans target nodes.
    // A same-engine rebuild cannot be replaced while its old slot is active.
    if old.force_rebuild
        && engine == &old.pipeline_version
        && file.size == old.source_size
        && file.mtime == old.source_mtime
        && row.replacement_node_id != old.target_node_id
    {
        row.reason = "rebuild_target";
        return Ok(row);
    }
    let generation = crate::background_work::analysis_request_generation(
        &file,
        &old.component,
        engine,
        &old.video_identity,
        false,
    );
    row.reason = if file.size != old.source_size || file.mtime != old.source_mtime {
        "source_changed"
    } else if row.replacement_node_id != old.target_node_id {
        "target_changed"
    } else if engine != &old.pipeline_version {
        "engine_changed"
    } else {
        "current"
    };
    if row.reason == "current" {
        return Ok(row);
    }
    // Stable identity makes an uncertain response safe to retry. A forced
    // predecessor keeps its explicit rebuild intent without generating another
    // forced generation on every preview.
    let identity = serde_json::to_vec(&(
        old,
        engine,
        &row.replacement_node_id,
        file.size,
        file.mtime,
        &generation,
    ))
    .map_err(|error| ApiError::Internal(error.to_string()))?;
    row.candidate_id = hex::encode(Sha256::digest(identity));
    let id = row.candidate_id.clone();
    row.replacement = Some(NewAnalysisRequest {
        request_id: id.clone(),
        file_id: old.file_id,
        source_size: file.size,
        source_mtime: file.mtime,
        component: old.component.clone(),
        pipeline_version: engine.clone(),
        video_identity: old.video_identity.clone(),
        requested_generation: if old.force_rebuild { id } else { generation },
        priority: old.priority.clone(),
        trigger: old.trigger.clone(),
        force_rebuild: old.force_rebuild,
        target_node_id: row.replacement_node_id.clone(),
        not_before_ms: 0,
        created_at_ms: 0,
    });
    if old.force_rebuild {
        if let Some(occupied) = ctx
            .store
            .analysis_reconciliation_forced_slot(
                row.replacement.as_ref().expect("replacement derived above"),
            )
            .await?
        {
            if occupied.target_node_id != row.replacement_node_id {
                row.reason = "rebuild_target";
                row.replacement = None;
                return Ok(row);
            }
        }
    }
    row.eligible = true;
    Ok(row)
}

/// Requests whose queued build some worker was found able to make, and when.
/// A backlog waits for days, and each check reads the file's facts from the
/// Store. This binary's recipes cannot change while it runs, so only a changed
/// file fact or engine can end the answer; one is noticed a TTL later, and an
/// engine nobody runs any more is the retired-engine half's to find.
static LIVE_RECIPES: std::sync::Mutex<BTreeMap<String, std::time::Instant>> =
    std::sync::Mutex::new(BTreeMap::new());
const LIVE_RECIPE_TTL: std::time::Duration = std::time::Duration::from_secs(15 * 60);
/// Past this many a new answer is not kept, only checked again.
const LIVE_RECIPES_MAX: usize = 8_192;

fn recipe_recently_live(request_id: &str) -> bool {
    LIVE_RECIPES.lock().is_ok_and(|seen| {
        seen.get(request_id)
            .is_some_and(|at| at.elapsed() < LIVE_RECIPE_TTL)
    })
}

fn remember_live_recipe(request_id: &str) {
    let Ok(mut seen) = LIVE_RECIPES.lock() else {
        return;
    };
    if seen.len() >= LIVE_RECIPES_MAX {
        seen.retain(|_, at| at.elapsed() < LIVE_RECIPE_TTL);
    }
    if seen.len() < LIVE_RECIPES_MAX {
        seen.insert(request_id.to_owned(), std::time::Instant::now());
    }
}

/// The replacement for a submitted request whose queued build no live worker
/// can make although its engine still runs, or `None` when some worker can.
///
/// A build's pipeline digest covers more than the engine: the copy argv and
/// the revisions of the parsers and transforms compiled into the binary. A
/// release that moves one of them leaves every queued build of the old recipe
/// unmakeable, and nothing else retires it, because its engine is live.
///
/// The answer is computed for this row from the file's current facts: every
/// identity any node may build, whatever its Dolby Vision capability, under
/// every live engine. The caller has established that every member runs this
/// build, so this node's recipe code speaks for all of them. The successor
/// keeps the engine, target and video identity; the worker that resolves it
/// derives the current digest, and settles an identity nothing emits any more
/// as `pipeline_superseded`.
///
/// Its generation names the predecessor. The ordinary generation covers the
/// engine but not the recipe, so it is the one the old request already holds.
///
/// A forced rebuild is left alone: its uniqueness slot spans the engine and
/// identity, so the Store refuses a same-engine successor while it is active.
async fn recipe_candidate_in(
    ctx: ReconcileContext<'_>,
    old: &AnalysisRequest,
    live: &LiveAnalysisEngines,
) -> Result<Option<NewAnalysisRequest>, ApiError> {
    if old.state != "submitted"
        || old.component != "fragment_index"
        || old.cancel_requested
        || old.force_rebuild
        || old.requested_generation.starts_with("predict:")
        || old
            .pipeline_version
            .starts_with(plurx_core::store::analysis_coordination::PIPELINE_PREFIX)
    {
        return Ok(None);
    }
    if recipe_recently_live(&old.request_id) {
        return Ok(None);
    }
    let Some(build) = ctx
        .store
        .cluster_fragment_index_job(&old.result_cache_key, &old.target_node_id)
        .await?
        .filter(|build| build.state == "queued")
    else {
        return Ok(None);
    };
    let Some(file) = ctx
        .store
        .get_file(old.file_id)
        .await?
        .filter(|file| file.size == old.source_size && file.mtime == old.source_mtime)
    else {
        return Ok(None);
    };
    let videos = match crate::fragindex::video_identity_options_any_node(ctx.store, &file).await {
        Ok(videos) => videos,
        // Without the file's transform facts nothing is known to be retired.
        Err(error) => {
            tracing::debug!(%error, file_id = file.id, "reading a queued build's recipe facts");
            return Ok(None);
        }
    };
    let engines = live.digests();
    if videos.is_empty() {
        return Ok(None);
    }
    if videos.iter().any(|(video, _)| {
        engines.iter().any(|engine| {
            crate::fragment_index_cluster::pipeline_digest(&file, engine, *video)
                == build.pipeline_sha256
        })
    }) {
        remember_live_recipe(&old.request_id);
        return Ok(None);
    }
    let generation = plurx_core::segplan::argv_fingerprint(&[
        "analysis-recipe-successor".to_owned(),
        old.request_id.clone(),
    ]);
    // Derived from the row alone, so two voters racing on it, each holding
    // the same snapshot, write one successor.
    let request_id = hex::encode(Sha256::digest(
        serde_json::to_vec(&(RETIRED_RECIPE_REASON, old))
            .map_err(|error| ApiError::Internal(error.to_string()))?,
    ));
    Ok(Some(NewAnalysisRequest {
        request_id,
        file_id: old.file_id,
        source_size: old.source_size,
        source_mtime: old.source_mtime,
        component: old.component.clone(),
        pipeline_version: old.pipeline_version.clone(),
        video_identity: old.video_identity.clone(),
        requested_generation: generation,
        priority: old.priority.clone(),
        trigger: old.trigger.clone(),
        force_rebuild: false,
        target_node_id: old.target_node_id.clone(),
        not_before_ms: 0,
        created_at_ms: 0,
    }))
}

const RECONCILE_PAGE: i64 = 100;

/// Requests the background reconciler replaced, by candidate reason.
static RECONCILED_ENGINE_CHANGED: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static RECONCILED_TARGET_CHANGED: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static RECONCILED_RECIPE_CHANGED: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
/// Stranded subtitle-source requests the background reconciler retired.
static RETIRED_SUBTITLE_SOURCES: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub fn prometheus() -> String {
    format!(
        "# HELP plurx_analysis_reconciled_total Queued or unclaimed fragment-index requests replaced onto a live engine, by reason.\n\
         # TYPE plurx_analysis_reconciled_total counter\n\
         plurx_analysis_reconciled_total{{reason=\"{RETIRED_ENGINE_REASON}\"}} {}\n\
         plurx_analysis_reconciled_total{{reason=\"{ABSENT_TARGET_REASON}\"}} {}\n\
         plurx_analysis_reconciled_total{{reason=\"{RETIRED_RECIPE_REASON}\"}} {}\n\
         # HELP plurx_analysis_subtitle_sources_retired_total Queued subtitle-source requests retired because no live worker runs their engine.\n\
         # TYPE plurx_analysis_subtitle_sources_retired_total counter\n\
         plurx_analysis_subtitle_sources_retired_total {}\n",
        RECONCILED_ENGINE_CHANGED.load(std::sync::atomic::Ordering::Relaxed),
        RECONCILED_TARGET_CHANGED.load(std::sync::atomic::Ordering::Relaxed),
        RECONCILED_RECIPE_CHANGED.load(std::sync::atomic::Ordering::Relaxed),
        RETIRED_SUBTITLE_SOURCES.load(std::sync::atomic::Ordering::Relaxed)
    )
}

/// What one background reconciliation pass did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    /// Active rows read this pass (bounded by the pass limit).
    pub scanned: usize,
    /// Stranded rows (no live worker runs their engine) the pass acted on:
    /// the target reports a different engine, or the target is not a
    /// committed member and the row was re-homed here.
    pub retired: usize,
    /// Of those, the ones whose successor this pass committed. A retired row
    /// not replaced lost a race to another reconciler, or is held by a live
    /// playback waiter until that waiter's deadline.
    pub replaced: usize,
    /// Of `retired`, the rows whose target is absent from committed
    /// membership (re-homed through the reassign path).
    pub absent_target: usize,
    /// Of `retired`, the rows whose engine still runs but whose queued build
    /// is of a recipe no live worker makes.
    pub retired_recipe: usize,
    /// Stranded rows whose target is a member with no fresh engine report:
    /// nothing is retired on the absence of evidence.
    pub skipped_unfresh: usize,
    /// Stranded subtitle sources retired. Backfill finds the file again from
    /// coverage; a viewer's row was re-enqueued under a live engine first.
    pub retired_subtitles: usize,
    /// The cursor reached the end of the table and starts over next pass.
    pub wrapped: bool,
}

/// One bounded pass of the stranded-request half of reconciliation.
///
/// The root cause it removes: a request names the engine digest of the node
/// that asked, and the claim filters on an exact digest, so after a deploy
/// changes the engine every queued request under the old digest is
/// unclaimable by anyone, forever — it is never charged an attempt, so the
/// attempt sweep never retires it, and it counts against the active cap.
///
/// Which rows: exactly the ones [`LiveAnalysisEngines`] calls stranded, the
/// rule the queue health's `incompatible` and the enqueue caps also use. The
/// health counts only pre-worker rows; the pass and the caps also cover a
/// submitted row whose build is unclaimed. A row some live worker can still claim
/// (its own target, or another idle member through the claim's cross-node
/// arm) is left alone. Of the stranded rows: a target that reports, fresh, a
/// different engine gets the row replaced onto that engine; a target absent
/// from committed membership gets it re-homed here through the reassign
/// path (source checked on this node); a removed target's row is never
/// touched — removal retires it and the reconcile statements refuse it; a
/// silent member's row stays (absence of evidence) and stays counted.
/// Replacement goes through the same `candidate` decision and the same
/// atomic insert-then-cancel the operator's page uses, so two voters racing
/// on one row commit exactly one successor.
///
/// A stranded subtitle source has the same cause and no target. Its row also
/// counts against the backfill's queue depth and hides its file from backfill
/// discovery, so leaving it stops that file's coverage for good. See
/// [`retire_stranded_subtitles`].
///
/// A build can be as unclaimable while its engine runs, when a release moved
/// the recipe around that engine. Those rows are replaced only while every
/// member runs this build: see [`recipe_candidate_in`].
///
/// `cursor` persists across passes so a large table is walked, not re-read
/// from its first page; `own_targets_only` keeps a learner to the rows that
/// name it.
pub async fn reconcile_retired(
    ctx: ReconcileContext<'_>,
    cursor: &mut String,
    limit: usize,
    own_targets_only: bool,
) -> Result<ReconcileReport, ApiError> {
    let (engines, builds) = inventory_in(ctx).await?;
    if let Some(engine) = engines.get(ctx.node_id) {
        record_own_engine(ctx, engine).await?;
    }
    let live = LiveAnalysisEngines {
        engines,
        members: read_members(ctx).await,
    };
    reconcile_retired_against(ctx, &live, &builds, cursor, limit, own_targets_only).await
}

/// Keep this node's engine on record, for the time it does not answer: its
/// failed requests under engines it has left must not become live failures
/// again because it is off. Only this node writes the row, and only when its
/// engine changed, which takes a restart.
pub async fn record_own_engine(ctx: ReconcileContext<'_>, engine: &str) -> Result<(), ApiError> {
    let key = plurx_core::store::last_analysis_engine_key(ctx.node_id);
    if ctx.store.get_setting(&key).await?.as_deref() != Some(engine) {
        ctx.store.put_setting(&key, engine).await?;
    }
    Ok(())
}

/// [`reconcile_retired`] against an inventory already read.
pub async fn reconcile_retired_against(
    ctx: ReconcileContext<'_>,
    live: &LiveAnalysisEngines,
    builds: &BTreeMap<String, String>,
    cursor: &mut String,
    limit: usize,
    own_targets_only: bool,
) -> Result<ReconcileReport, ApiError> {
    let mut report = ReconcileReport::default();
    if live.engines.is_empty() {
        return Ok(report);
    }
    let one_build = every_member_runs_this_build(ctx, live, builds);
    while report.scanned < limit {
        let page = ctx
            .store
            .analysis_reconciliation_page(cursor, RECONCILE_PAGE)
            .await?;
        let full = page.len() == RECONCILE_PAGE as usize;
        match page.last() {
            Some(last) => last.request_id.clone_into(cursor),
            None => cursor.clear(),
        }
        let mut subtitles = Vec::new();
        for old in &page {
            report.scanned += 1;
            // A learner's pass covers only rows that name it; a subtitle
            // source names nobody, so the voters retire those.
            if !own_targets_only && live.remedy(old) == Some(StrandedRemedy::SubtitleSource) {
                subtitles.push(old);
                continue;
            }
            // Cheap filters first: a row some live worker can claim is not
            // stranded (`remedy`), and that needs no Store read. Whether a
            // submitted row's build is still unclaimed is the write's check.
            if (own_targets_only && old.target_node_id != ctx.node_id)
                || old.component != "fragment_index"
                || old.cancel_requested
            {
                continue;
            }
            let (reassign, reason, counter) = match live.remedy(old) {
                None => {
                    if one_build {
                        if let Some(replacement) = recipe_candidate_in(ctx, old, live).await? {
                            report.retired += 1;
                            report.retired_recipe += 1;
                            if ctx
                                .store
                                .reconcile_analysis_request(
                                    old,
                                    &replacement,
                                    crate::clock::clock_ms(),
                                )
                                .await?
                            {
                                report.replaced += 1;
                                RECONCILED_RECIPE_CHANGED
                                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                    }
                    continue;
                }
                // Collected above; a subtitle source never gets this far.
                Some(StrandedRemedy::SubtitleSource) => continue,
                Some(StrandedRemedy::TargetSilent) => {
                    report.skipped_unfresh += 1;
                    continue;
                }
                Some(StrandedRemedy::TargetEngine(_)) => {
                    (false, RETIRED_ENGINE_REASON, &RECONCILED_ENGINE_CHANGED)
                }
                Some(StrandedRemedy::TargetAbsent) => {
                    (true, ABSENT_TARGET_REASON, &RECONCILED_TARGET_CHANGED)
                }
            };
            let candidate = candidate_in(ctx, old, &live.engines, reassign).await?;
            if candidate.reason != reason || !candidate.eligible {
                continue;
            }
            report.retired += 1;
            report.absent_target += usize::from(reassign);
            if let Some(replacement) = candidate.replacement {
                if ctx
                    .store
                    .reconcile_analysis_request(old, &replacement, crate::clock::clock_ms())
                    .await?
                {
                    report.replaced += 1;
                    counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
        report.retired_subtitles += retire_stranded_subtitles(ctx, live, &subtitles).await?;
        if !full {
            cursor.clear();
            report.wrapped = true;
            break;
        }
    }
    Ok(report)
}

/// Retire one page's stranded subtitle sources in one write.
///
/// Backfill rows need no successor: that demand is derived from coverage, and
/// the backfill re-derives it under the live engine at its own queue depth.
/// Replacing every row instead would refill the queue the depth keeps short.
/// Any other row is demand somebody expressed, normally a viewer, so an
/// equivalent request under a live engine is secured before the old one goes;
/// if it cannot be, the row waits for the next pass. Changing a file cancels
/// its requests, so finding one whose file moved on is only a race.
async fn retire_stranded_subtitles(
    ctx: ReconcileContext<'_>,
    live: &LiveAnalysisEngines,
    stranded: &[&AnalysisRequest],
) -> Result<usize, ApiError> {
    // A silent member may be the one worker that can still claim these.
    if stranded.is_empty() || !live.every_member_reports() {
        return Ok(0);
    }
    let Some(engine) = live
        .engines
        .get(ctx.node_id)
        .or_else(|| live.engines.values().next())
    else {
        return Ok(0);
    };
    let mut retire = Vec::with_capacity(stranded.len());
    for old in stranded {
        if old.trigger != "background" {
            let current =
                ctx.store.get_file(old.file_id).await?.is_some_and(|file| {
                    file.size == old.source_size && file.mtime == old.source_mtime
                });
            if current {
                let stamp = SubtitleSourceStamp {
                    file_id: old.file_id,
                    source_size: old.source_size,
                    source_mtime: old.source_mtime,
                    pipeline_version: subtitle_source_pipeline_version(engine),
                };
                let priority = if old.priority == "foreground" {
                    "foreground"
                } else {
                    "normal"
                };
                match ctx
                    .store
                    .enqueue_or_promote_subtitle_source_with(
                        &stamp,
                        priority,
                        crate::clock::clock_ms(),
                        Some(live),
                    )
                    .await
                {
                    Ok(Some(row))
                        if matches!(
                            row.state.as_str(),
                            "queued" | "running" | "submitted" | "ready"
                        ) => {}
                    // The live generation already ended, or its repair
                    // allowance is spent: nothing would serve this demand.
                    Ok(_) => continue,
                    Err(error) => {
                        tracing::warn!(%error, request_id = %old.request_id,
                            "re-enqueuing a stranded subtitle source");
                        continue;
                    }
                }
            }
        }
        retire.push(old.request_id.clone());
    }
    let retired = ctx
        .store
        .retire_stranded_subtitle_requests(&retire, live, crate::clock::clock_ms())
        .await?;
    RETIRED_SUBTITLE_SOURCES.fetch_add(retired, std::sync::atomic::Ordering::Relaxed);
    Ok(usize::try_from(retired).unwrap_or(usize::MAX))
}
