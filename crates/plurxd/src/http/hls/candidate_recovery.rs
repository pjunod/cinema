//! Candidate failure observations are authenticated against the incumbent,
//! never reconstructed from a caller's height or recovery-cause string.
use super::StartResponse;
use crate::{media_sessions::RemoteStartRequest, state::AppState, telemetry::NetworkIdentity};
use plurx_core::{
    domain::{MediaFile, MediaSessionRoute},
    playback::candidate::QualityCandidate,
    store::CandidateRecoveryScope,
};
use std::time::Duration;

pub(super) struct AcceptedDecoderProof {
    scope: CandidateRecoveryScope,
    session: String,
    incarnation: String,
    owner_epoch: i64,
    owner: String,
    recipe: [u8; 32],
    observed: std::time::Instant,
}
impl AcceptedDecoderProof {
    pub(super) fn session(&self) -> &str {
        &self.session
    }
    pub(super) fn fresh(&self) -> bool {
        std::time::Instant::now()
            .checked_duration_since(self.observed)
            .is_some_and(|age| age <= Duration::from_secs(15))
    }
    pub(super) fn matches(&self, bound: &BoundRecovery) -> bool {
        self.fresh()
            && self.scope == bound.scope
            && self.session == bound.route.session_id
            && self.incarnation == bound.route.incarnation_id
            && self.owner_epoch == bound.route.owner_epoch
            && self.owner == bound.route.owner_node_id
            && self.recipe == bound.candidate.recipe_digest
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClientRecoverySample {
    pub cause: plurx_core::store::CandidateRecoveryCause,
    pub event_id: String,
    pub candidate_id: plurx_core::playback::candidate::CandidateId,
    pub recipe_digest: [u8; 32],
    pub age_ms: u32,
    pub decoder_failed: bool,
    pub rendered_elapsed_ms: u32,
    pub position_progress_ms: u32,
    pub dropped_frames: u32,
    pub runway_ms: u32,
}

/// Best-effort fault recording cannot consume a quality response or block media.
pub(crate) async fn accept_sample(
    state: &AppState,
    network: &NetworkIdentity,
    session: Option<&str>,
    sample: &ClientRecoverySample,
) -> Option<String> {
    use plurx_core::store::{CandidateRecoveryCause, CandidateRecoveryObservation};
    if sample.age_ms > 15_000
        || uuid::Uuid::parse_str(&sample.event_id)
            .ok()
            .map(|id| id.to_string())
            .as_deref()
            != Some(sample.event_id.as_str())
        || sample.cause != CandidateRecoveryCause::Decode
        || !(sample.decoder_failed
            || (sample.rendered_elapsed_ms >= 4_000
                && sample.position_progress_ms >= 2_000
                && sample.dropped_frames >= 6
                && sample.runway_ms >= 10_000))
    {
        return None;
    }
    let observed =
        std::time::Instant::now().checked_sub(Duration::from_millis(u64::from(sample.age_ms)))?;
    // One advisory deadline for the whole acceptance: both incumbent proofs,
    // the durable observation and the readbacks share it.
    let deadline = super::link_receipts::advisory_deadline();
    tokio::time::timeout_at(deadline, async {
        let session = session?;
        let route = crate::media_sessions::read_media_session_route(
            &*state.store,
            crate::media_sessions::RouteReadSite::ReceiptFence,
            session,
        )
        .await
        .ok()??;
        if route.principal.local_user_id() != Some(network.user_id?)
            || route.recipe_json.len() > 64 * 1024
        {
            return None;
        }
        let recipe: RemoteStartRequest = serde_json::from_str(&route.recipe_json).ok()?;
        let file = state.store.get_file(recipe.request.file_id).await.ok()??;
        let bound = incumbent(
            state,
            network,
            &file,
            &route.playback_id,
            Some(session),
            deadline,
        )
        .await?;
        if bound.candidate.id != sample.candidate_id
            || bound.candidate.recipe_digest != sample.recipe_digest
        {
            return None;
        }
        state
            .store
            .observe_candidate_recovery(
                &CandidateRecoveryObservation {
                    scope: bound.scope.clone(),
                    route: bound.route.clone(),
                    recipe_digest: sample.recipe_digest,
                    event_id: sample.event_id.clone(),
                    cause: sample.cause,
                    quality_step: false,
                },
                super::unix_ms(),
            )
            .await
            .ok()??;
        // Reconstruct again after the durable await; stale accepted writes
        // remain memory, never a live admission proof for another attachment.
        let current = incumbent(
            state,
            network,
            &file,
            &route.playback_id,
            Some(session),
            deadline,
        )
        .await?;
        let proof = AcceptedDecoderProof {
            scope: bound.scope,
            session: bound.route.session_id,
            incarnation: bound.route.incarnation_id,
            owner_epoch: bound.route.owner_epoch,
            owner: bound.route.owner_node_id,
            recipe: sample.recipe_digest,
            observed,
        };
        if !proof.matches(&current) {
            return None;
        }
        state.link_receipts.record_decoder(proof)?;
        Some(sample.event_id.clone())
    })
    .await
    .ok()
    .flatten()
}

/// What became of a typed recovery cause. None of these is a playback
/// refusal: the cause is advisory evidence, and the reopen it rides on
/// proceeds either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CauseRecord {
    /// No typed cause: a fresh start or an ordinary stall reopen.
    Untyped,
    /// The cause was authenticated against the incumbent (and a decoder
    /// cause was durably recorded).
    Recorded(plurx_core::store::CandidateRecoveryCause),
    /// Missing, unknown, remote, expired or replayed evidence. The cause is
    /// simply not recorded and the create continues as an ordinary reopen.
    Unrecorded(&'static str),
}

#[cfg(test)]
impl CauseRecord {
    pub(super) fn recorded(self) -> bool {
        matches!(self, Self::Recorded(_))
    }
}

/// Consume a typed cause only after the create's durable request was acquired.
/// Replays cannot spend the single decoder-quality response again.
///
/// Missing/legacy/remote facts are Unknown, not an ordinary playback refusal:
/// failure to authenticate a cause never changes media authority, it only
/// leaves the cause unrecorded. All of it -- the incumbent proofs, the decoder
/// memory read and the durable observation -- shares the request's advisory
/// deadline, so a slow store leaves the cause `Unrecorded("deadline")` instead
/// of spending the startup allowance the create needs to answer.
pub(super) async fn observe(
    state: &AppState,
    network: Option<&NetworkIdentity>,
    file: Option<&MediaFile>,
    request: &crate::transcode::SessionRequest,
    nonce: Option<&str>,
    event: &str,
) -> CauseRecord {
    let deadline = super::link_receipts::advisory_deadline();
    match tokio::time::timeout_at(
        deadline,
        authenticate_cause(state, network, file, request, nonce, event, deadline),
    )
    .await
    {
        Ok(Ok(Some(cause))) => CauseRecord::Recorded(cause),
        Ok(Ok(None)) => CauseRecord::Untyped,
        Ok(Err(reason)) => CauseRecord::Unrecorded(reason),
        Err(_) => CauseRecord::Unrecorded("deadline"),
    }
}

async fn authenticate_cause(
    state: &AppState,
    network: Option<&NetworkIdentity>,
    file: Option<&MediaFile>,
    request: &crate::transcode::SessionRequest,
    nonce: Option<&str>,
    event: &str,
    deadline: tokio::time::Instant,
) -> Result<Option<plurx_core::store::CandidateRecoveryCause>, &'static str> {
    use crate::transcode::ReopenReason;
    use plurx_core::store::{CandidateRecoveryCause as Cause, CandidateRecoveryObservation};
    let Some(reason) = request.reopen_reason else {
        return Ok(None);
    };
    // A stall carries no typed cause, and a route change is not a failure:
    // neither is candidate-recovery evidence.
    if matches!(reason, ReopenReason::Stall | ReopenReason::Route) {
        return Ok(None);
    }
    let context = request
        .candidate_context
        .as_ref()
        .ok_or("typed recovery has no full candidate")?;
    let network = network.ok_or("typed recovery has no authenticated client namespace")?;
    let file = file.ok_or("typed recovery has no current source")?;
    let previous = request
        .previous_session_id
        .as_deref()
        .ok_or("typed recovery has no incumbent")?;
    let bound = incumbent(
        state,
        network,
        file,
        &request.playback_id,
        Some(previous),
        deadline,
    )
    .await
    .ok_or("typed recovery incumbent proof is unavailable")?;
    let changed = context.recipe_digest != bound.candidate.recipe_digest;
    let cause = match reason {
        ReopenReason::Link => {
            let proof = state
                .link_receipts
                .current_negative_until(state, network, file, nonce, &request.playback_id, deadline)
                .await
                .ok_or("Link recovery has no fresh incumbent negative proof")?;
            if proof.incumbent_session() != previous
                || proof.incumbent_recipe().0 != bound.candidate.recipe_digest
            {
                return Err("Link recovery proof belongs to another candidate");
            }
            Cause::Link
        }
        ReopenReason::Encode => {
            if !state
                .transcode
                .candidate_production_proof(bound.candidate.recipe_digest)
                .is_some_and(|speed| speed > 0 && speed < 1000)
            {
                return Err("Encode recovery has no fresh active producer-pressure proof");
            }
            Cause::Encode
        }
        ReopenReason::Decode => {
            if !state.link_receipts.decoder_current(&bound) {
                return Err("Decode recovery has no accepted current decoder evidence");
            }
            let memory = state
                .store
                .candidate_recovery_memory(&bound.scope)
                .await
                .map_err(|_| "decoder memory read failed")?;
            if changed && memory.decode_step_recipe.is_some() {
                return Err("decoder quality response already belongs to the compatibility owner");
            }
            Cause::Decode
        }
        ReopenReason::Hold => {
            if changed {
                return Err("Hold cannot change candidate");
            }
            Cause::Hold
        }
        ReopenReason::Authority => {
            if changed {
                return Err("Authority cannot change candidate");
            }
            Cause::Authority
        }
        ReopenReason::Stall | ReopenReason::Route => unreachable!(),
    };
    if cause != Cause::Decode {
        // Link and producer evidence have their own live proof owners. Hold and
        // authority are not failure ceilings. Never spend decoder memory merely
        // to record another observational recovery with the same recipe.
        let current = incumbent(
            state,
            network,
            file,
            &request.playback_id,
            Some(previous),
            deadline,
        )
        .await
        .ok_or("typed recovery incumbent changed during proof validation")?;
        if current.scope != bound.scope
            || current.route.incarnation_id != bound.route.incarnation_id
            || current.route.owner_epoch != bound.route.owner_epoch
            || current.candidate.id != bound.candidate.id
        {
            return Err("typed recovery incumbent changed during proof validation");
        }
        return Ok(Some(cause));
    }
    let now = super::unix_ms();
    let current = incumbent(
        state,
        network,
        file,
        &request.playback_id,
        Some(previous),
        deadline,
    )
    .await
    .ok_or("decoder incumbent changed before response admission")?;
    if !state.link_receipts.decoder_current(&current)
        || current.scope != bound.scope
        || current.route.incarnation_id != bound.route.incarnation_id
        || current.route.owner_epoch != bound.route.owner_epoch
    {
        return Err("decoder evidence changed before response admission");
    }
    let observation = CandidateRecoveryObservation {
        scope: bound.scope,
        route: bound.route,
        recipe_digest: bound.candidate.recipe_digest,
        event_id: event.to_owned(),
        cause,
        quality_step: cause == Cause::Decode && changed,
    };
    state
        .store
        .observe_candidate_recovery(&observation, now)
        .await
        .map_err(|_| "candidate recovery write failed")?
        .ok_or("candidate recovery was duplicate, stale or unavailable")?;
    Ok(Some(cause))
}

pub(super) struct BoundRecovery<C = QualityCandidate> {
    pub(super) scope: CandidateRecoveryScope,
    pub(super) route: MediaSessionRoute,
    pub(super) candidate: C,
}

#[derive(Clone, Copy)]
enum IncumbentCandidate {
    Required,
    OptionalForProcessedUpgrade,
}

pub(crate) async fn auto_catalog(
    state: &AppState,
    network: Option<&NetworkIdentity>,
    file: &MediaFile,
    playback: &str,
    catalog: Vec<QualityCandidate>,
    deadline: tokio::time::Instant,
) -> Vec<QualityCandidate> {
    let Some(network) = network else {
        return catalog;
    };
    let Some(bound) = incumbent(state, network, file, playback, None, deadline).await else {
        return catalog;
    };
    let memory = tokio::time::timeout_at(
        deadline,
        state.store.candidate_recovery_memory(&bound.scope),
    )
    .await;
    let Ok(Ok(memory)) = memory else {
        return catalog;
    };
    // A read cannot transfer a failure ceiling to a replacement attachment.
    let current = incumbent(
        state,
        network,
        file,
        playback,
        Some(&bound.route.session_id),
        deadline,
    )
    .await;
    if !current.is_some_and(|current| {
        current.scope == bound.scope
            && current.route.incarnation_id == bound.route.incarnation_id
            && current.candidate.id == bound.candidate.id
    }) {
        return catalog;
    }
    catalog
        .into_iter()
        .filter(|candidate| !memory.rejected_recipes.contains(&candidate.recipe_digest))
        .collect()
}

/// What this playback's recovery memory says about one processed recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProcessedRecoveryEvidence {
    /// No recovery memory refuses the recipe for the bound incumbent.
    Admissible,
    /// The recipe is in the incumbent's rejected set, or the incumbent the
    /// upgrade was planned against is no longer the playback's incumbent.
    Rejected,
    /// The incumbent or its memory could not be read. Not a verdict about the
    /// recipe; the reason names which read missed.
    Unavailable(RecoveryUnavailable),
}

/// Which read of an incumbent's recovery memory missed, and how. Each exit of
/// the bind has its own reason, and a deadline names the read it was waiting
/// on, so a refused upgrade says what to fix instead of one generic wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecoveryUnavailable {
    /// The deadline passed during the playback's route read.
    DeadlineRouteRead,
    /// The deadline passed while fencing the source for the link identity.
    DeadlineSourceIdentity,
    /// The deadline passed during the route re-read after the source fence.
    DeadlineRouteReread,
    /// The deadline passed during the recovery-memory read.
    DeadlineMemoryRead,
    /// The viewer's network identity names no local user.
    NoNetworkUser,
    /// The store answered the route read with an error.
    RouteStoreError,
    /// The playback has no route.
    NoRoute,
    /// The route is owned by another node.
    RouteOwnedElsewhere,
    /// The route is not active.
    RouteNotActive,
    /// The route is still publishing.
    RoutePublishing,
    /// The route's owner lease has expired.
    RouteLeaseExpired,
    /// The route belongs to another session than the one planned against.
    RouteOtherSession,
    /// The route's recipe or response exceeds its bound.
    RouteOversized,
    /// The route's recipe does not decode or does not describe this playback.
    RecipeMismatch,
    /// The route's response does not decode or does not match its recipe.
    ResponseMismatch,
    /// The response lists no single selected candidate within its bound.
    CandidateMismatch,
    /// The selected candidate's id is not the one its recipe digest names.
    CandidateIdentity,
    /// The network identity carries no credential generation.
    NoCredentialGeneration,
    /// The source could not be opened or stat'ed for its fence.
    SourceFenceOpen,
    /// The source changed while it was fenced.
    SourceChanged,
    /// The store answered the route re-read after the source fence with an
    /// error.
    RouteRereadStoreError,
    /// The playback had no route at the re-read after the source fence.
    RouteRereadMissing,
    /// The route re-read after the source fence no longer matches the bound
    /// route (another incarnation, owner, epoch or recipe, or no longer
    /// active).
    RouteMoved,
    /// The bound scope is not a valid recovery scope.
    ScopeInvalid,
    /// The store answered the recovery-memory read with an error.
    MemoryStoreError,
}

impl RecoveryUnavailable {
    pub(crate) const ALL: [Self; 25] = [
        Self::DeadlineRouteRead,
        Self::DeadlineSourceIdentity,
        Self::DeadlineRouteReread,
        Self::DeadlineMemoryRead,
        Self::NoNetworkUser,
        Self::RouteStoreError,
        Self::NoRoute,
        Self::RouteOwnedElsewhere,
        Self::RouteNotActive,
        Self::RoutePublishing,
        Self::RouteLeaseExpired,
        Self::RouteOtherSession,
        Self::RouteOversized,
        Self::RecipeMismatch,
        Self::ResponseMismatch,
        Self::CandidateMismatch,
        Self::CandidateIdentity,
        Self::NoCredentialGeneration,
        Self::SourceFenceOpen,
        Self::SourceChanged,
        Self::RouteRereadStoreError,
        Self::RouteRereadMissing,
        Self::RouteMoved,
        Self::ScopeInvalid,
        Self::MemoryStoreError,
    ];

    /// This reason's position in [`Self::ALL`]. Exhaustive, so a new variant
    /// does not compile until it has a slot (a test pins `ALL[index] == self`).
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::DeadlineRouteRead => 0,
            Self::DeadlineSourceIdentity => 1,
            Self::DeadlineRouteReread => 2,
            Self::DeadlineMemoryRead => 3,
            Self::NoNetworkUser => 4,
            Self::RouteStoreError => 5,
            Self::NoRoute => 6,
            Self::RouteOwnedElsewhere => 7,
            Self::RouteNotActive => 8,
            Self::RoutePublishing => 9,
            Self::RouteLeaseExpired => 10,
            Self::RouteOtherSession => 11,
            Self::RouteOversized => 12,
            Self::RecipeMismatch => 13,
            Self::ResponseMismatch => 14,
            Self::CandidateMismatch => 15,
            Self::CandidateIdentity => 16,
            Self::NoCredentialGeneration => 17,
            Self::SourceFenceOpen => 18,
            Self::SourceChanged => 19,
            Self::RouteRereadStoreError => 20,
            Self::RouteRereadMissing => 21,
            Self::RouteMoved => 22,
            Self::ScopeInvalid => 23,
            Self::MemoryStoreError => 24,
        }
    }

    /// The metric label and the reason's name in a refusal.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::DeadlineRouteRead => "deadline_route_read",
            Self::DeadlineSourceIdentity => "deadline_source_identity",
            Self::DeadlineRouteReread => "deadline_route_reread",
            Self::DeadlineMemoryRead => "deadline_memory_read",
            Self::NoNetworkUser => "no_network_user",
            Self::RouteStoreError => "route_store_error",
            Self::NoRoute => "no_route",
            Self::RouteOwnedElsewhere => "route_owned_elsewhere",
            Self::RouteNotActive => "route_not_active",
            Self::RoutePublishing => "route_publishing",
            Self::RouteLeaseExpired => "route_lease_expired",
            Self::RouteOtherSession => "route_other_session",
            Self::RouteOversized => "route_oversized",
            Self::RecipeMismatch => "recipe_mismatch",
            Self::ResponseMismatch => "response_mismatch",
            Self::CandidateMismatch => "candidate_mismatch",
            Self::CandidateIdentity => "candidate_identity",
            Self::NoCredentialGeneration => "no_credential_generation",
            Self::SourceFenceOpen => "source_fence_open",
            Self::SourceChanged => "source_changed",
            Self::RouteRereadStoreError => "route_reread_store_error",
            Self::RouteRereadMissing => "route_reread_missing",
            Self::RouteMoved => "route_moved",
            Self::ScopeInvalid => "scope_invalid",
            Self::MemoryStoreError => "memory_store_error",
        }
    }

    /// Whether the read ran out of time rather than answering.
    pub(crate) const fn is_deadline(self) -> bool {
        matches!(
            self,
            Self::DeadlineRouteRead
                | Self::DeadlineSourceIdentity
                | Self::DeadlineRouteReread
                | Self::DeadlineMemoryRead
        )
    }
}

impl From<super::link_receipts::SourceIdentityMiss> for RecoveryUnavailable {
    fn from(miss: super::link_receipts::SourceIdentityMiss) -> Self {
        use super::link_receipts::SourceIdentityMiss as Miss;
        match miss {
            Miss::NoUser => Self::NoNetworkUser,
            Miss::NoCredentialGeneration => Self::NoCredentialGeneration,
            Miss::FenceOpen => Self::SourceFenceOpen,
            Miss::Changed => Self::SourceChanged,
        }
    }
}

/// The read a bind is waiting on, so a deadline can say which one it cut.
/// Atomic because the bind runs inside spawned (`Send`) upgrade tasks.
#[derive(Default)]
pub(super) struct RecoveryReadStage(std::sync::atomic::AtomicU8);

impl RecoveryReadStage {
    pub(super) const ROUTE: u8 = 0;
    pub(super) const SOURCE: u8 = 1;
    pub(super) const REREAD: u8 = 2;
    pub(super) const MEMORY: u8 = 3;

    pub(super) fn enter(&self, stage: u8) {
        self.0.store(stage, std::sync::atomic::Ordering::Relaxed);
    }

    pub(super) fn deadline(&self) -> RecoveryUnavailable {
        match self.0.load(std::sync::atomic::Ordering::Relaxed) {
            Self::SOURCE => RecoveryUnavailable::DeadlineSourceIdentity,
            Self::REREAD => RecoveryUnavailable::DeadlineRouteReread,
            Self::MEMORY => RecoveryUnavailable::DeadlineMemoryRead,
            _ => RecoveryUnavailable::DeadlineRouteRead,
        }
    }
}

pub(crate) async fn processed_candidate_recovery_evidence(
    state: &AppState,
    network: Option<&NetworkIdentity>,
    file: &MediaFile,
    playback: &str,
    candidate: &QualityCandidate,
    predecessor: Option<&MediaSessionRoute>,
    deadline: tokio::time::Instant,
) -> ProcessedRecoveryEvidence {
    let Some(predecessor) = predecessor.filter(|route| route.state == "active") else {
        return ProcessedRecoveryEvidence::Admissible;
    };
    let Some(network) = network else {
        return ProcessedRecoveryEvidence::Rejected;
    };
    let stage = RecoveryReadStage::default();
    // Original and manual starts can own this recovery lifetime without a
    // selected catalog row. They still inherit rejected recipes in that scope.
    let bind = || {
        bind_incumbent(
            state,
            network,
            file,
            playback,
            Some(&predecessor.session_id),
            IncumbentCandidate::OptionalForProcessedUpgrade,
            &stage,
        )
    };
    // Err is an unreadable incumbent or memory; Ok(false) is a verdict.
    let read = async {
        let bound = bind().await?;
        if bound.route.incarnation_id != predecessor.incarnation_id {
            return Ok(false);
        }
        stage.enter(RecoveryReadStage::MEMORY);
        let memory = state
            .store
            .candidate_recovery_memory(&bound.scope)
            .await
            .map_err(|_| RecoveryUnavailable::MemoryStoreError)?;
        let current = bind().await?;
        Ok::<_, RecoveryUnavailable>(
            current.scope == bound.scope
                && same_incumbent_authority(&bound.route, &current.route)
                && current.candidate.as_ref().map(|c| c.id)
                    == bound.candidate.as_ref().map(|c| c.id)
                && !memory.rejected_recipes.contains(&candidate.recipe_digest),
        )
    };
    match tokio::time::timeout_at(deadline, read).await {
        Ok(Ok(true)) => ProcessedRecoveryEvidence::Admissible,
        Ok(Ok(false)) => ProcessedRecoveryEvidence::Rejected,
        Ok(Err(reason)) => ProcessedRecoveryEvidence::Unavailable(reason),
        Err(_) => ProcessedRecoveryEvidence::Unavailable(stage.deadline()),
    }
}

/// A Decision has no playback identity in its public intent. Only its exact
/// installed-incumbent receipt may identify the lifetime to read; absent live
/// proof keeps the ordinary catalog, never borrows a namespace's latest player.
///
/// Also returns the Decision's live positive proof, so the warm-Auto
/// narrowing after it ([`super::link_receipts::positive_catalog_with_proof`])
/// reuses this proof instead of proving the same receipt a third time. The
/// proof is taken once to find the incumbent, and once more after the
/// recovery-memory reads as the re-check that the memory still belongs to
/// that incumbent; the returned proof is the later of the two, or the first
/// when nothing after it ran. The playback comes from the proof's own
/// validated route read rather than a separate one.
pub(crate) async fn decision_catalog(
    state: &AppState,
    network: Option<&NetworkIdentity>,
    file: &MediaFile,
    nonce: Option<&str>,
    catalog: Vec<QualityCandidate>,
    deadline: tokio::time::Instant,
) -> (
    Vec<QualityCandidate>,
    Option<super::link_receipts::LiveLinkProof>,
) {
    let Some(network) = network else {
        return (catalog, None);
    };
    let Some(proof) = state
        .link_receipts
        .current_positive_until(
            state,
            network,
            file,
            nonce,
            None,
            Some(&state.node_id),
            deadline,
        )
        .await
    else {
        return (catalog, None);
    };
    if proof.transfer().is_none() {
        return (catalog, Some(proof));
    }
    let playback = proof.playback_id().to_owned();
    let filtered = auto_catalog(
        state,
        Some(network),
        file,
        &playback,
        catalog.clone(),
        deadline,
    )
    .await;
    let Some(current) = state
        .link_receipts
        .current_positive_until(
            state,
            network,
            file,
            nonce,
            Some(&playback),
            Some(&state.node_id),
            deadline,
        )
        .await
    else {
        return (catalog, None);
    };
    if current.incumbent_session() != proof.incumbent_session() {
        return (catalog, Some(current));
    }
    (filtered, Some(current))
}

/// Missing/legacy/remote facts are Unknown, not an ordinary playback refusal.
/// Bounded by the caller's request advisory `deadline`, never a private cap.
pub(super) async fn incumbent(
    state: &AppState,
    network: &NetworkIdentity,
    file: &MediaFile,
    playback: &str,
    previous: Option<&str>,
    deadline: tokio::time::Instant,
) -> Option<BoundRecovery> {
    let stage = RecoveryReadStage::default();
    let bound = tokio::time::timeout_at(
        deadline,
        bind_incumbent(
            state,
            network,
            file,
            playback,
            previous,
            IncumbentCandidate::Required,
            &stage,
        ),
    )
    .await
    .ok()?
    .ok()?;
    Some(BoundRecovery {
        scope: bound.scope,
        route: bound.route,
        candidate: bound.candidate?,
    })
}

/// [`incumbent`] without its deadline, naming the exit that did not bind.
/// `stage` tracks the read in flight for a caller's deadline.
async fn bind_incumbent(
    state: &AppState,
    network: &NetworkIdentity,
    file: &MediaFile,
    playback: &str,
    previous: Option<&str>,
    candidate_requirement: IncumbentCandidate,
    stage: &RecoveryReadStage,
) -> Result<BoundRecovery<Option<QualityCandidate>>, RecoveryUnavailable> {
    use RecoveryUnavailable as Miss;
    let user = network.user_id.ok_or(Miss::NoNetworkUser)?;
    let principal = plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user };
    stage.enter(RecoveryReadStage::ROUTE);
    let route = state
        .store
        .media_session_route_for_playback(&principal, playback)
        .await
        .map_err(|_| Miss::RouteStoreError)?
        .ok_or(Miss::NoRoute)?;
    if route.owner_node_id != state.node_id {
        return Err(Miss::RouteOwnedElsewhere);
    }
    if route.state != "active" {
        return Err(Miss::RouteNotActive);
    }
    if route.publication_ready_at_ms != 0 {
        return Err(Miss::RoutePublishing);
    }
    if route.lease_expires_at_ms <= super::unix_ms() {
        return Err(Miss::RouteLeaseExpired);
    }
    if previous.is_some_and(|id| id != route.session_id) {
        return Err(Miss::RouteOtherSession);
    }
    if route.recipe_json.len() > 64 * 1024 || route.response_json.len() > 1024 * 1024 {
        return Err(Miss::RouteOversized);
    }
    let recipe: RemoteStartRequest =
        serde_json::from_str(&route.recipe_json).map_err(|_| Miss::RecipeMismatch)?;
    if recipe.principal.local_user_id() != Some(user)
        || recipe.request.file_id != file.id
        || recipe.source_size != file.size
        || recipe.source_mtime != file.mtime
        || recipe.incarnation_id != route.incarnation_id
        || recipe.request.playback_id != playback
    {
        return Err(Miss::RecipeMismatch);
    }
    let response: StartResponse =
        serde_json::from_str(&route.response_json).map_err(|_| Miss::ResponseMismatch)?;
    let candidate = incumbent_candidate(&route, &recipe, response, candidate_requirement)?;
    stage.enter(RecoveryReadStage::SOURCE);
    let source = super::link_receipts::SourceLinkIdentity::for_request_classified(network, file)
        .await
        .map_err(Miss::from)?;
    // Source work may await. A retired/replaced incumbent cannot mint memory.
    stage.enter(RecoveryReadStage::REREAD);
    let current = state
        .store
        .media_session_route_for_playback(&principal, playback)
        .await
        .map_err(|_| Miss::RouteRereadStoreError)?
        .ok_or(Miss::RouteRereadMissing)?;
    if !same_incumbent_authority(&route, &current)
        || current.state != "active"
        || current.publication_ready_at_ms != 0
        || current.lease_expires_at_ms <= super::unix_ms()
    {
        return Err(Miss::RouteMoved);
    }
    let scope = source.recovery_scope(playback, &route.recovery_epoch);
    if !scope.valid() {
        return Err(Miss::ScopeInvalid);
    }
    Ok(BoundRecovery {
        scope,
        route,
        candidate,
    })
}

fn same_incumbent_authority(left: &MediaSessionRoute, right: &MediaSessionRoute) -> bool {
    left.incarnation_id == right.incarnation_id
        && left.session_id == right.session_id
        && left.owner_node_id == right.owner_node_id
        && left.owner_epoch == right.owner_epoch
        && left.recovery_epoch == right.recovery_epoch
        && left.recipe_json == right.recipe_json
}

fn incumbent_candidate(
    route: &MediaSessionRoute,
    recipe: &RemoteStartRequest,
    response: StartResponse,
    requirement: IncumbentCandidate,
) -> Result<Option<QualityCandidate>, RecoveryUnavailable> {
    use RecoveryUnavailable as Miss;
    if response.session_id != route.session_id
        || response.quality_candidate_id != recipe.candidate_id
    {
        return Err(Miss::ResponseMismatch);
    }
    let Some(id) = response.quality_candidate_id else {
        return match requirement {
            IncumbentCandidate::OptionalForProcessedUpgrade
                if recipe.candidate_catalog.is_none() =>
            {
                Ok(None)
            }
            _ => Err(Miss::ResponseMismatch),
        };
    };
    let candidates = response
        .quality_candidates
        .filter(|candidates| candidates.len() <= 64)
        .ok_or(Miss::CandidateMismatch)?;
    // One public row; a response stored before the catalogue repeated no ID
    // may list worker twins of the same recipe, which address that one row.
    let candidate = plurx_core::playback::candidate::single_public_row(&candidates, id)
        .cloned()
        .ok_or(Miss::CandidateMismatch)?;
    if !candidate.identity_matches() {
        return Err(Miss::CandidateIdentity);
    }
    Ok(Some(candidate))
}
