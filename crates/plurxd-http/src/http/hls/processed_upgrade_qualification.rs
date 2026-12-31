//! A missing exact quality receipt may finish while the ordinary play is live.
//! Accepted control exchanges are the only retry events: no timer, repeated
//! measurement, client protocol, or persisted executable authority is added.
use super::*;
use crate::playback_control::{
    ClientSelection, ControlRequestV1, DynamicCapabilities, EffectiveSelection,
};
use crate::transcode::PendingFelQualification;

pub(super) const RETENTION: std::time::Duration = std::time::Duration::from_secs(86_400);
const CHECK_BUDGET: std::time::Duration = std::time::Duration::from_secs(4);

pub(super) struct AwaitingQualification {
    pub(super) intent: Box<UpgradeIntent>,
    pub(super) wait: PendingFelQualification,
    pub(super) report: ProcessingSkip,
    pub(super) recorded: std::time::Instant,
    pub(super) cancelled: tokio_util::sync::CancellationToken,
    presented_at: std::time::Instant,
    memory: SharedCapacityMemory,
    selection: Option<ClientSelection>,
    checking: Option<u64>,
    /// When this viewer's live demand on its title's scan was last renewed.
    #[cfg(target_os = "linux")]
    demand_renewed: Option<std::time::Instant>,
}

/// What the viewer reads once a wait has lasted [`RETENTION`].
pub(super) const EXPIRED: &str =
    "the qualification wait expired; this session keeps its ordinary picture";

impl AwaitingQualification {
    pub(super) fn expired(&self) -> bool {
        self.recorded.elapsed() >= RETENTION
    }

    /// The entry that ends this wait and tells its viewer `reason`.
    pub(super) fn end(&self, reason: &str) -> Entry {
        self.cancelled.cancel();
        Entry::Skipped {
            playback_id: self.intent.playback_id.clone(),
            report: ProcessingSkip {
                generation: self.intent.incarnation_id.clone(),
                reason: reason.into(),
            },
            recorded: std::time::Instant::now(),
        }
    }
}

/// How long a waiting viewer's live demand on its title's scan lasts, and how
/// often its rendering exchanges renew it. Background source readers take
/// turns one at a time and only playback demand may read beside them, so a
/// viewer that is not counted waits for every library and subtitle job ahead
/// of its title. The demand does not lift the cap on concurrent readers or the
/// viewer's own playback priority; upkeep cancels it once renewals stop.
#[cfg(target_os = "linux")]
const VIEWER_DEMAND_MS: i64 = 90_000;
#[cfg(target_os = "linux")]
const VIEWER_RENEWAL: std::time::Duration = std::time::Duration::from_secs(30);

/// Hold (or renew) the live demand of `session_id`, awaiting its title's FEL
/// measurement as `generation`, on that title's scan.
#[cfg(target_os = "linux")]
pub(in crate::http::hls) fn hold_viewer_demand(
    state: &AppState,
    session_id: &str,
    generation: &str,
) {
    let (file_id, request) = {
        let mut entries = lock();
        match entries.get_mut(session_id) {
            Some(Entry::AwaitingQualification(wait))
                if wait.report.generation == generation
                    && wait
                        .demand_renewed
                        .is_none_or(|renewed| renewed.elapsed() >= VIEWER_RENEWAL) =>
            {
                wait.demand_renewed = Some(std::time::Instant::now());
                (wait.wait.file_id, wait.wait.request.clone())
            }
            _ => return,
        }
    };
    let state = state.clone();
    let viewer = session_id.to_owned();
    tokio::spawn(async move {
        let now = crate::media_sessions::unix_ms();
        let tools = match crate::vodencode::dv_runtime::ToolSet::capture().await {
            Ok(Some(tools)) => tools,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(target: "plurxd::http::hls", %error, "title viewer scanner unavailable");
                return;
            }
        };
        let scanner = tools.title_scanner_digest();
        let generation = crate::dv_tools::TITLE_SCANNER_GENERATION;
        // Attaching may rotate a title off a predecessor scanner, which drops
        // its aggregate: keep the ones this scanner would only reproduce, and
        // rotate nothing while that cannot be decided.
        if let Err(error) = state
            .store
            .carry_forward_dv_title_verdicts(
                &scanner,
                generation,
                &crate::dv_tools::title_scanner_predecessors(),
            )
            .await
        {
            tracing::warn!(target: "plurxd::http::hls", file_id, %error,
                "a waiting viewer's title was left alone: its scanner's carry-forward failed");
            return;
        }
        match state
            .store
            .attach_dv_title_viewer(plurx_core::store::dv_title_jobs::TitleViewerRequest {
                file_id,
                viewer,
                request,
                scanner_digest: scanner,
                scanner_generation: generation,
                deadline_ms: now.saturating_add(VIEWER_DEMAND_MS),
                now_ms: now,
            })
            .await
        {
            Ok(true) => state.jobs.title_viewer_wake.notify_one(),
            Ok(false) => tracing::debug!(target: "plurxd::http::hls", file_id,
                "no title scan is queued yet for a waiting viewer; the next exchange retries"),
            Err(error) => tracing::warn!(target: "plurxd::http::hls", file_id, %error,
                "a waiting viewer's demand on its title scan was not recorded"),
        }
    });
}

// Live FEL measurement is scheduled only on Linux.
#[cfg(not(target_os = "linux"))]
pub(in crate::http::hls) fn hold_viewer_demand(
    _state: &AppState,
    _session_id: &str,
    _generation: &str,
) {
}

pub(super) fn retain(
    intent: &UpgradeIntent,
    run: &UpgradeRun,
    wait: PendingFelQualification,
) -> bool {
    if !wait.valid() || wait.file_id != intent.request.file_id || run.cancelled().is_cancelled() {
        return false;
    }
    let mut entries = lock();
    if !matches!(entries.get(&intent.session_id), Some(Entry::Running { claim, report: None, .. }) if *claim == run.claim)
    {
        return false;
    }
    let report = ProcessingSkip {
        generation: intent.incarnation_id.clone(),
        reason: wait.reason().into(),
    };
    entries.insert(
        intent.session_id.clone(),
        Entry::AwaitingQualification(Box::new(AwaitingQualification {
            intent: Box::new(intent.clone()),
            wait,
            report,
            recorded: std::time::Instant::now(),
            cancelled: run.cancelled.clone(),
            presented_at: run.presented_at,
            memory: Arc::clone(&run.memory),
            selection: None,
            checking: None,
            #[cfg(target_os = "linux")]
            demand_renewed: None,
        })),
    );
    true
}

#[derive(Clone)]
pub(super) struct ControlInputs {
    pub(super) route: MediaSessionRoute,
    pub(super) recipe: RemoteStartRequest,
    pub(super) selection: ClientSelection,
    pub(super) delivered: EffectiveSelection,
    pub(super) capabilities: Option<DynamicCapabilities>,
    pub(super) previous_target_height: u32,
}

struct Check {
    session: String,
    claim: u64,
    intent: Box<UpgradeIntent>,
    wait: PendingFelQualification,
    cancelled: tokio_util::sync::CancellationToken,
    presented_at: std::time::Instant,
    memory: SharedCapacityMemory,
}

fn same_accepted_selection(before: &ClientSelection, after: &ClientSelection, target: u32) -> bool {
    use crate::playback_control::QualitySelection;
    let normalized = |selection: &ClientSelection| {
        let mut selection = selection.clone();
        if let QualitySelection::Auto { height, .. } = selection.quality {
            selection.quality = QualitySelection::Auto {
                height: Some(height.unwrap_or(i64::from(target))),
                candidate_id: None,
            };
        }
        selection
    };
    normalized(before) == normalized(after)
}

impl Check {
    fn take(
        session: &str,
        generation: &str,
        selection: &ClientSelection,
        eligible: bool,
    ) -> Option<Self> {
        let mut entries = lock();
        let Some(Entry::AwaitingQualification(wait)) = entries.get_mut(session) else {
            return None;
        };
        if wait.intent.incarnation_id != generation {
            return None;
        }
        let reason = if wait.expired() {
            Some(EXPIRED)
        } else if wait.selection.as_ref().is_some_and(|held| {
            !same_accepted_selection(
                held,
                selection,
                wait.intent
                    .request
                    .processed_ask_target_height()
                    .unwrap_or(wait.wait.request.output.height),
            )
        }) {
            Some("the playback selection changed while reconstruction was being qualified")
        } else {
            None
        };
        if let Some(reason) = reason {
            let ended = wait.end(reason);
            entries.insert(session.to_owned(), ended);
            return None;
        }
        if !eligible || wait.checking.is_some() || wait.cancelled.is_cancelled() {
            return None;
        }
        wait.selection.get_or_insert_with(|| selection.clone());
        let claim = NEXT_CLAIM.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        wait.checking = Some(claim);
        Some(Self {
            session: session.to_owned(),
            claim,
            intent: wait.intent.clone(),
            wait: wait.wait.clone(),
            cancelled: wait.cancelled.clone(),
            presented_at: wait.presented_at,
            memory: Arc::clone(&wait.memory),
        })
    }

    fn terminal(&self, reason: &str) {
        let mut entries = lock();
        let Some(Entry::AwaitingQualification(wait)) = entries.get(&self.session) else {
            return;
        };
        if wait.checking != Some(self.claim) || wait.cancelled.is_cancelled() {
            return;
        }
        let playback_id = wait.intent.playback_id.clone();
        let generation = wait.intent.incarnation_id.clone();
        let reason: String = reason
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(512)
            .collect();
        tracing::info!(
            target: "plurxd::http::hls",
            session = %crate::transcode::session_log_id(&self.session),
            file_id = self.wait.file_id,
            %reason,
            "FEL qualification continuation stopped"
        );
        entries.insert(
            self.session.clone(),
            Entry::Skipped {
                playback_id,
                report: ProcessingSkip { generation, reason },
                recorded: std::time::Instant::now(),
            },
        );
    }

    fn ready(
        &self,
        request: crate::transcode::SessionRequest,
        owner_epoch: i64,
    ) -> Option<(Box<UpgradeIntent>, UpgradeRun)> {
        let mut entries = lock();
        let Some(Entry::AwaitingQualification(wait)) = entries.get(&self.session) else {
            return None;
        };
        if wait.checking != Some(self.claim) || wait.cancelled.is_cancelled() {
            return None;
        }
        let mut intent = wait.intent.clone();
        let mut request = request;
        request.require_fel_qualification(wait.wait.clone())?;
        intent.auto_policy = request.automatic;
        intent.request = request;
        let report = ProcessingSkip { generation: intent.incarnation_id.clone(),
            reason: "reconstruction qualification completed; this session still uses the ordinary conversion until replacement".into() };
        entries.insert(
            self.session.clone(),
            Entry::Running {
                playback_id: intent.playback_id.clone(),
                incarnation_id: intent.incarnation_id.clone(),
                claim: self.claim,
                cancelled: self.cancelled.clone(),
                report: Some(report),
                capacity: None,
            },
        );
        Some((
            intent,
            UpgradeRun {
                session_id: self.session.clone(),
                claim: self.claim,
                cancelled: self.cancelled.clone(),
                presented_at: self.presented_at,
                expected_owner_epoch: Some(owner_epoch),
                memory: Arc::clone(&self.memory),
                viewer_moves: 0,
            },
        ))
    }
}

impl Drop for Check {
    fn drop(&mut self) {
        if let Some(Entry::AwaitingQualification(wait)) = lock().get_mut(&self.session) {
            if wait.checking == Some(self.claim) {
                wait.checking = None;
            }
        }
    }
}

/// Called only after this exchange was accepted. A changed ask cancels a
/// pending continuation even when that exchange is not eligible for an upgrade.
#[allow(clippy::too_many_arguments)]
pub(in crate::http::hls) fn note_accepted_control(
    state: &AppState,
    route: &MediaSessionRoute,
    recipe: &RemoteStartRequest,
    request: &ControlRequestV1,
    delivered: &EffectiveSelection,
    capabilities: Option<&DynamicCapabilities>,
    eligible: bool,
) {
    if route.owner_node_id != state.node_id
        || route.state != "active"
        || route.drain_deadline_ms.is_some()
        || request.generation != route.incarnation_id
    {
        return;
    }
    let Some(check) = Check::take(
        &route.session_id,
        &route.incarnation_id,
        &request.selection,
        eligible,
    ) else {
        return;
    };
    let state = state.clone();
    let previous_target_height = check
        .intent
        .request
        .processed_ask_target_height()
        .unwrap_or(0);
    let inputs = ControlInputs {
        route: route.clone(),
        recipe: recipe.clone(),
        selection: request.selection.clone(),
        delivered: delivered.clone(),
        capabilities: capabilities.cloned(),
        previous_target_height,
    };
    tokio::spawn(async move {
        check_with(
            &state,
            check,
            inputs,
            |state, wait, inputs| async move { resolve_current(&state, &wait, &inputs).await },
            |state, intent, run, pending| start_upgrade_claim(state, intent, run, Some(pending)),
        )
        .await;
    });
}

enum Resolution {
    Pending,
    Terminal(String),
    Ready(Box<crate::transcode::SessionRequest>),
}

enum Receipt {
    Missing,
    Rejected(String),
    Admitted,
}

fn exact_receipt(
    wait: &PendingFelQualification,
    size: i64,
    mtime: i64,
    settings_generation: i64,
    document: Option<&str>,
) -> Receipt {
    if size != wait.request.source_size || mtime != wait.request.source_mtime {
        return Receipt::Rejected(
            "the source changed while reconstruction was being qualified".into(),
        );
    }
    if settings_generation != wait.settings_generation {
        return Receipt::Rejected(
            "playback settings changed while reconstruction was being qualified".into(),
        );
    }
    use plurx_core::transcode::dv_fel_qualification::{verdict_for, VerdictState};
    match verdict_for(document, &wait.request) {
        VerdictState::Missing => Receipt::Missing,
        VerdictState::Current(verdict) if !verdict.admitted => Receipt::Rejected(verdict.refusal()),
        VerdictState::Current(_) => Receipt::Admitted,
    }
}

async fn resolve_current(
    state: &AppState,
    wait: &PendingFelQualification,
    inputs: &ControlInputs,
) -> Result<Resolution, ()> {
    let snapshot = state
        .store
        .playback_planning_snapshot(wait.file_id, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .map_err(|_| ())?;
    let Some(snapshot) = snapshot else {
        return Ok(Resolution::Terminal(
            "the qualified source is no longer available".into(),
        ));
    };
    if snapshot.file.size != wait.request.source_size
        || snapshot.file.mtime != wait.request.source_mtime
        || inputs.recipe.source_size != wait.request.source_size
        || inputs.recipe.source_mtime != wait.request.source_mtime
    {
        return Ok(Resolution::Terminal(
            "the source changed while reconstruction was being qualified".into(),
        ));
    }
    match exact_receipt(
        wait,
        snapshot.file.size,
        snapshot.file.mtime,
        snapshot.generation,
        snapshot.probe_json.as_deref(),
    ) {
        Receipt::Missing => return Ok(Resolution::Pending),
        Receipt::Rejected(reason) => return Ok(Resolution::Terminal(reason)),
        Receipt::Admitted => {}
    }
    match crate::fragment_index_cluster::inspect_source(&snapshot.file).await {
        Ok(version) if version == wait.source_object_version => {}
        Ok(_) => {
            return Ok(Resolution::Terminal(
                "the held source object changed while reconstruction was being qualified".into(),
            ))
        }
        Err(_) => {
            return Ok(Resolution::Terminal(
                "the source object could not be revalidated for reconstruction".into(),
            ))
        }
    }
    if !state.transcode.pending_fel_backend_current(wait).await {
        return Ok(Resolution::Terminal(
            "the reconstruction helper or encoder is unavailable or changed after qualification"
                .into(),
        ));
    }
    let fresh = super::super::preparation::replan_qualified_upgrade(
        state,
        &inputs.route,
        &inputs.recipe,
        &inputs.selection,
        &inputs.delivered,
        inputs.capabilities.as_ref(),
        &snapshot.file,
        inputs.previous_target_height,
    )
    .await;
    use super::super::preparation::QualifiedUpgradeReplanError;
    let fresh = match fresh {
        Ok(request) => request,
        Err(QualifiedUpgradeReplanError::Retry) => return Ok(Resolution::Pending),
        Err(QualifiedUpgradeReplanError::Terminal(reason)) => {
            return Ok(Resolution::Terminal(reason));
        }
    };
    let current = state
        .transcode
        .processed_planning_authority(&fresh, None)
        .await
        .map_err(|_| ())?;
    if current.as_ref().is_none_or(|current| {
        current.generation != wait.settings_generation
            || current.file.id != wait.file_id
            || current.file.size != wait.request.source_size
            || current.file.mtime != wait.request.source_mtime
    }) {
        return Ok(Resolution::Terminal(
            "the reconstruction plan changed while refreshing its authority".into(),
        ));
    }
    Ok(Resolution::Ready(Box::new(fresh)))
}

async fn check_with<F, Fut, R>(
    state: &AppState,
    check: Check,
    inputs: ControlInputs,
    resolve: F,
    resume: R,
) where
    R: FnOnce(
        &AppState,
        Box<UpgradeIntent>,
        UpgradeRun,
        super::super::preparation::PendingCandidateGuard,
    ),
    F: FnOnce(AppState, PendingFelQualification, ControlInputs) -> Fut,
    Fut: std::future::Future<Output = Result<Resolution, ()>>,
{
    // Claim first, including the read-only check, so a newer viewer-directed
    // ask cancels it before it can promote an old accepted exchange.
    let Some(pending) = super::super::preparation::begin_processed_upgrade(
        &check.intent.playback_id,
        &check.cancelled,
    ) else {
        return;
    };
    let owner_epoch = inputs.route.owner_epoch;
    let principal = inputs.route.principal.clone();
    let recipe_json = inputs.route.recipe_json.clone();
    let cancelled = pending.cancellation_token();
    let deadline = tokio::time::Instant::now() + CHECK_BUDGET;
    let result = tokio::select! {
        () = cancelled.cancelled() => return,
        result = tokio::time::timeout_at(deadline, resolve(state.clone(), check.wait.clone(), inputs)) => result,
    };
    if cancelled.is_cancelled() {
        return;
    }
    match result {
        Ok(Ok(Resolution::Pending)) | Ok(Err(())) | Err(_) => {}
        Ok(Ok(Resolution::Terminal(reason))) => check.terminal(&reason),
        Ok(Ok(Resolution::Ready(request))) => {
            if cancelled.is_cancelled() {
                return;
            }
            let current = tokio::select! {
                () = cancelled.cancelled() => return,
                current = tokio::time::timeout_at(deadline,
                    state.store.media_session_route_by_incarnation(&check.intent.incarnation_id)) => current,
            };
            if !matches!(current, Ok(Ok(Some(route))) if route.state == "active" && route.owner_node_id == state.node_id
                && route.session_id == check.session && route.playback_id == check.intent.playback_id
                && route.owner_epoch == owner_epoch && route.principal == principal && route.recipe_json == recipe_json)
            {
                return;
            }
            if cancelled.is_cancelled() {
                return;
            }
            if let Some((intent, run)) = check.ready(*request, owner_epoch) {
                resume(state, intent, run, pending);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(in crate::http::hls) async fn exercise_check<F, Fut, R>(
    state: &AppState,
    route: &MediaSessionRoute,
    recipe: &RemoteStartRequest,
    selection: &ClientSelection,
    delivered: &EffectiveSelection,
    resolve: F,
    resume: R,
) where
    F: FnOnce(AppState, PendingFelQualification) -> Fut,
    Fut: std::future::Future<Output = Result<Option<crate::transcode::SessionRequest>, String>>,
    R: FnOnce(Box<UpgradeIntent>, UpgradeRun, super::super::preparation::PendingCandidateGuard),
{
    let Some(check) = Check::take(&route.session_id, &route.incarnation_id, selection, true) else {
        return;
    };
    let inputs = ControlInputs {
        route: route.clone(),
        recipe: recipe.clone(),
        selection: selection.clone(),
        delivered: delivered.clone(),
        capabilities: None,
        previous_target_height: 1080,
    };
    check_with(
        state,
        check,
        inputs,
        |state, wait, _| async move {
            Ok(match resolve(state, wait).await {
                Ok(None) => Resolution::Pending,
                Ok(Some(request)) => Resolution::Ready(Box::new(request)),
                Err(reason) => Resolution::Terminal(reason),
            })
        },
        |_, intent, run, pending| resume(intent, run, pending),
    )
    .await;
}

#[cfg(test)]
#[path = "processed_upgrade_qualification_tests.rs"]
pub(super) mod tests;
