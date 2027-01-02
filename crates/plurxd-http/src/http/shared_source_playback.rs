//! Private Source HLS start coordination. Wire data is never producer authority.
use super::{
    error::ApiError,
    hls::{CreateSession, SourcePlaybackTarget},
};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse as _;
use serde_json::Value;
use std::{collections::BTreeMap, fmt::Write as _, sync::Mutex};
use uuid::Uuid;

pub(crate) use crate::sharing::start_decode::{
    SHARING_START_DOLBY_VISION_UNSUPPORTED, SOURCE_START_REFUSAL_CODES, SOURCE_START_STAGES,
};

pub(crate) mod receiver_presentation;

#[path = "shared_source_forwarding.rs"]
pub(crate) mod forwarding;
use forwarding::{AuthenticationHeaders, SourceHeaders};
#[path = "shared_source_ingress.rs"]
mod ingress;
use ingress::{
    apply_forward_custody, end_unadmitted, execute_forward_unassigned_cleanup, preferred_owner,
    prepare_forward_start, resolve_forward_route, source_forward_locality,
    validate_retained_forward, LocatedSource, OwnerCandidate, SourceFilesystem,
};

#[path = "shared_source_direct.rs"]
pub(crate) mod direct;

#[path = "shared_source_superseded.rs"]
mod superseded;
pub(crate) use superseded::reconcile_loop as superseded_reconcile_loop;

struct SourceStartInput {
    reference: SourcePlaybackTarget,
    session: CreateSession,
    request_id: Uuid,
    // The canonical complete client recipe is retained for exact retry identity;
    // the actual engine's normalized fingerprint is separately bound at prepare.
    canonical_recipe: Vec<u8>,
}
#[derive(Default)]
pub(crate) struct SourceStartRegistry {
    forwarding: forwarding::ForwardingRegistry,
    superseded_drains: Mutex<BTreeMap<Uuid, tokio::task::JoinHandle<()>>>,
    entries: std::sync::Mutex<Vec<std::sync::Arc<SourceStartEntry>>>,
    settled: std::sync::Mutex<std::collections::VecDeque<std::sync::Arc<SourceStartEntry>>>,
    #[cfg(test)]
    member_auth_pause: crate::seam_hooks::PauseSlot,
    #[cfg(test)]
    member_range_pause: crate::seam_hooks::PauseSlot,
    #[cfg(test)]
    next_status_budget_ms: std::sync::atomic::AtomicU32,
    #[cfg(test)]
    verified_status_retries: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    signed_custody_retries: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    member_handler_calls: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    fail_reference_read: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    expire_direct_open: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    discovery_pause: crate::seam_hooks::PauseSlot,
    #[cfg(test)]
    preparation_finished_pause: crate::seam_hooks::PauseSlot,
    /// Holds a forwarded Start at its owner, before its custody is checked.
    #[cfg(test)]
    forwarded_start_pause: crate::seam_hooks::PauseSlot,
    /// Holds a Start before it registers its own connection.
    #[cfg(test)]
    start_registration_pause: crate::seam_hooks::PauseSlot,
}
struct SourceStartEntry {
    identity: SourceStartIdentity,
    grant: Uuid,
    viewer: String,
    authenticated_hashes: std::sync::Mutex<Vec<String>>,
    published: std::sync::Mutex<Option<SourcePublishedLineage>>,
    ending: std::sync::Mutex<Option<std::sync::Arc<SourceEndOwner>>>,
    end_deadline: std::sync::OnceLock<std::time::Instant>,
    local_custody: std::sync::Mutex<Vec<ingress::LocalCustody>>,
    /// The node the durable ingress ledger first recorded as this share's
    /// ingress: the forwarding node, or this node when nothing forwarded it.
    /// Display only (the Activity path); never custody or routing authority.
    ingress_node: std::sync::OnceLock<String>,
    registration_gate: std::sync::Arc<ingress::RegistrationGate>,
    changed: tokio::sync::Notify,
    result: std::sync::Mutex<Option<Result<SourceStartOwned, SourceStartFailure>>>,
    // HTTP terminal observation only. Never native/application close authority.
    direct_terminal: std::sync::Mutex<Option<SourceDirectTerminal>>,
    task: SourceStartTask,
}
// These are retained observations of this exact task, not wire authority or a
// negative-admission proof. In particular a joined task or failed Store write
// cannot prove that a historical/competing assignment has no physical owner.
#[derive(Default)]
struct SourceStartTask {
    stage: std::sync::Mutex<SourceStartTaskStage>,
    joined: std::sync::Mutex<Option<SourceStartTaskJoined>>,
    cleanup: std::sync::Mutex<Option<SourceUninvokedCleanup>>,
    cleanup_confirmation: std::sync::Mutex<Option<Uuid>>,
    supervisor: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}
#[derive(Default)]
enum SourceStartTaskStage {
    #[default]
    Registered,
    ReadingIntent {
        planned_incarnation: Uuid,
    },
    IntentReady {
        planned_incarnation: Uuid,
        _intent: plurx_core::sharing_source_sessions::SourceSessionIntent,
    },
    Claiming {
        planned_incarnation: Uuid,
        // Preserve the actual opaque prepared intent across an unknown claim
        // outcome, never as an adopted factory or physical-admission authority.
        intent: plurx_core::sharing_source_sessions::SourceSessionIntent,
    },
    /// The Store answered this planned incarnation's claim, and the answer
    /// wrote no binding (unavailable, at capacity or in conflict). Unlike a
    /// lost reply, nothing durable or physical is owed for it.
    Unclaimed {
        planned_incarnation: Uuid,
    },
    Acquired(plurx_core::sharing_source_sessions::SourceBindingHandle),
    Assigning(plurx_core::sharing_source_sessions::SourceBindingHandle),
    Assigned(plurx_core::sharing_source_sessions::SourceDispatchAssignment),
    Activating(plurx_core::sharing_source_sessions::SourceDispatchAssignment),
    InvokingFactory(plurx_core::sharing_source_sessions::SourceDispatchAssignment),
    FactoryRefused(crate::transcode::source_actor::SourceWorkerNoAdmission),
}
enum SourceStartTaskJoined {
    Returned,
    PanickedOrCancelled,
}
// Private invocation custody: only the supervisor that joined the actual Start
// task can retain this receipt. It covers this acquired incarnation, never a
// historical request or an assignment reconstructed from durable rows.
#[derive(Clone)]
enum SourceUninvokedCleanup {
    UncertainG0 {
        planned_incarnation: Uuid,
        intent: Box<plurx_core::sharing_source_sessions::SourceSessionIntent>,
    },
    /// The claim affirmatively wrote nothing for this planned incarnation.
    /// There is no row to release: the joined task is the whole obligation,
    /// so its End settles without a Store exchange.
    Unclaimed {
        planned_incarnation: Uuid,
    },
    G0(plurx_core::sharing_source_sessions::SourceBindingHandle),
    G1(plurx_core::sharing_source_sessions::SourceDispatchAssignment),
}
impl SourceUninvokedCleanup {
    fn incarnation(&self) -> Uuid {
        match self {
            Self::UncertainG0 {
                planned_incarnation,
                ..
            }
            | Self::Unclaimed {
                planned_incarnation,
            } => *planned_incarnation,
            Self::G0(binding) => binding.incarnation_id(),
            Self::G1(assignment) => assignment.binding().incarnation_id(),
        }
    }
    async fn release(&self, state: &crate::state::AppState) -> Result<(), SourceStartFailure> {
        use plurx_core::sharing_source_sessions::SourceReleaseOutcome;
        let result = match self {
            Self::Unclaimed { .. } => return Ok(()),
            Self::UncertainG0 { intent, .. } => {
                state
                    .store
                    .release_source_uncertain_uninvoked_claim(intent)
                    .await
            }
            Self::G0(binding) => state.store.release_source_never_dispatched(binding).await,
            Self::G1(assignment) => {
                state
                    .store
                    .settle_source_assigned_without_activation(assignment)
                    .await
            }
        }
        .map_err(|_| SourceStartFailure::Unresolved)?;
        match result {
            SourceReleaseOutcome::Released | SourceReleaseOutcome::ExactReplay => Ok(()),
            SourceReleaseOutcome::Refused => Err(SourceStartFailure::Unresolved),
        }
    }
}
impl SourceStartTaskStage {
    fn incarnation(&self) -> Option<Uuid> {
        match self {
            Self::Registered => None,
            Self::ReadingIntent {
                planned_incarnation,
            }
            | Self::IntentReady {
                planned_incarnation,
                ..
            }
            | Self::Claiming {
                planned_incarnation,
                ..
            }
            | Self::Unclaimed {
                planned_incarnation,
            } => Some(*planned_incarnation),
            Self::Acquired(binding) | Self::Assigning(binding) => Some(binding.incarnation_id()),
            Self::Assigned(assignment)
            | Self::Activating(assignment)
            | Self::InvokingFactory(assignment) => Some(assignment.binding().incarnation_id()),
            Self::FactoryRefused(receipt) => Some(receipt.assignment().binding().incarnation_id()),
        }
    }
}
impl SourceStartEntry {
    fn retain_stage(&self, stage: SourceStartTaskStage) {
        *self.task.stage.lock().expect("Source owned start stage") = stage;
        self.changed.notify_waiters();
    }
    fn start_owned_task(
        self: &std::sync::Arc<Self>,
        state: std::sync::Arc<crate::state::AppState>,
        headers: SourceHeaders,
        input: SourceStartInput,
        deadline: std::time::Instant,
    ) {
        // The entry retains its supervisor, which owns the actual JoinHandle. Waiter loss
        // cannot drop this task or replace its retained claim/assignment stage.
        // Publish an outcome only after this exact worker future has joined.
        let entry = std::sync::Arc::clone(self);
        let worker_entry = std::sync::Arc::clone(self);
        let grant = self.grant;
        let cleanup_state = std::sync::Arc::clone(&state);
        let worker = tokio::spawn(async move {
            Box::pin(own_start(
                state,
                headers,
                input,
                grant,
                deadline,
                worker_entry,
            ))
            .await
        });
        let supervisor = tokio::spawn(async move {
            let (result, joined) = match worker.await {
                Ok(result) => (result, SourceStartTaskJoined::Returned),
                Err(_) => (
                    Err(SourceStartFailure::Unresolved),
                    SourceStartTaskJoined::PanickedOrCancelled,
                ),
            };
            if let Err(error) = &result {
                let stage = entry.task.stage.lock().expect("Source start stage").name();
                tracing::warn!(target: "plurx::sharing", stage, error_class = ?error, "Source initial Start failed");
            }
            if let Ok(owned) = &result {
                debug_assert_eq!(
                    entry
                        .task
                        .stage
                        .lock()
                        .expect("Source start stage")
                        .incarnation(),
                    Some(owned.assignment.binding().incarnation_id())
                );
            }
            if result.is_err() && matches!(joined, SourceStartTaskJoined::Returned) {
                // The exact future returned before dispatch; its prepared inputs
                // have dropped. A fresh acquired handle or this invocation's
                // retained planned nonce can fence only its exact g0 attempt;
                // refusal retains custody instead of fabricating g1 proof.
                let cleanup = match &*entry.task.stage.lock().expect("Source start stage") {
                    SourceStartTaskStage::Claiming {
                        planned_incarnation,
                        intent,
                    } => {
                        // Only this joined invocation's fresh planned nonce and
                        // opaque intent survive an unknown claim; an exact g0
                        // CAS may fence it, never release an adopted g1 owner.
                        Some(SourceUninvokedCleanup::UncertainG0 {
                            planned_incarnation: *planned_incarnation,
                            intent: Box::new(intent.clone()),
                        })
                    }
                    SourceStartTaskStage::Unclaimed {
                        planned_incarnation,
                    } => Some(SourceUninvokedCleanup::Unclaimed {
                        planned_incarnation: *planned_incarnation,
                    }),
                    SourceStartTaskStage::Acquired(binding)
                    | SourceStartTaskStage::Assigning(binding) => {
                        Some(SourceUninvokedCleanup::G0(binding.clone()))
                    }
                    SourceStartTaskStage::Assigned(assignment)
                    | SourceStartTaskStage::Activating(assignment) => {
                        Some(SourceUninvokedCleanup::G1(assignment.clone()))
                    }
                    SourceStartTaskStage::FactoryRefused(receipt) => {
                        Some(SourceUninvokedCleanup::G1(receipt.assignment().clone()))
                    }
                    _ => None,
                };
                *entry.task.cleanup.lock().expect("uninvoked Source custody") = cleanup;
                let _ = entry.release_uninvoked(&cleanup_state).await;
            }
            *entry.task.joined.lock().expect("actual Source task join") = Some(joined);
            *entry.result.lock().expect("Source HTTP outcome") = Some(result);
            entry.changed.notify_waiters();
        });
        *self
            .task
            .supervisor
            .lock()
            .expect("Source start supervisor owner") = Some(supervisor);
    }
}
struct SourceStartIdentity {
    owner_key: String,
    request_id: Uuid,
    reference: SourcePlaybackTarget,
    recipe_hash: [u8; 32],
    public_recipe_hash: [u8; 32],
    recipe: Vec<u8>,
    receiver_range: bool,
    /// What an End needs to settle this request if its Start never claims.
    unadmitted: plurx_core::sharing_source_sessions::UnadmittedSourceRequest,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceStartFailure {
    Unavailable,
    NotYet,
    RescanRequired,
    CopyTargetExceeded,
    CopyInitContractChanged,
    CopyClockUnknown,
    CopySyncUnverified,
    CopyInputLimit,
    CopyOutputSkew,
    CopyHevcInspectionFailed,
    HevcConfigurationUnsupported,
    /// The copy-head condition that found a declaration the copy cannot carry.
    SourceDeclarationUnsupported(&'static str),
    /// The copy-head condition where the head disagrees with the copy recipe.
    CopyRecipeDisagrees(&'static str),
    Capacity,
    Conflict,
    Unresolved,
    Unsupported,
    Deadline,
    /// Only the Store's exact atomic no-claim proof constructs this result.
    RetargetUnassigned,
}
/// Distinct shared viewers. Bound physical overlap separately.
const REGISTRY_SLOTS: usize = 8;
impl SourceStartRegistry {
    /// Retry the releases that failed Starts still owe, when they are about to
    /// refuse a new one. The supervisor tries each once, and its End may have
    /// been answered from the released binding without coming here.
    async fn settle_owed(&self, state: &crate::state::AppState) {
        let owed: Vec<_> = {
            let entries = self.entries.lock().expect("Source HTTP starts");
            if entries.len() < REGISTRY_SLOTS {
                return;
            }
            entries
                .iter()
                .filter(|entry| {
                    matches!(
                        *entry.result.lock().expect("Source HTTP outcome"),
                        Some(Err(_))
                    ) && !entry.actual_finished()
                })
                .cloned()
                .collect()
        };
        for entry in owed {
            let _ = entry.release_uninvoked(state).await;
        }
    }
    // This object is installed on one actual manager. No global pointer map,
    // rotating credential hash or user-supplied authority keys a retained task.
    fn register(
        &self,
        grant: Uuid,
        viewer: &str,
        input: &SourceStartInput,
        authenticated_hash: &str,
    ) -> Result<(std::sync::Arc<SourceStartEntry>, bool), SourceStartFailure> {
        use sha2::Digest;
        let principal = plurx_core::playback_principal::PlaybackPrincipal::sharing(grant, viewer)
            .map_err(|_| SourceStartFailure::Unavailable)?;
        let identity = SourceStartIdentity {
            owner_key: principal.owner_key(),
            request_id: input.request_id,
            reference: input.reference.clone(),
            recipe_hash: sha2::Sha256::digest(&input.canonical_recipe).into(),
            public_recipe_hash: receiver_presentation::public_recipe_hash(&input.canonical_recipe)
                .map_err(|_| SourceStartFailure::Conflict)?,
            recipe: input.canonical_recipe.clone(),
            receiver_range: receiver_presentation::range_bound(input),
            unadmitted: ingress::unadmitted_request(authenticated_hash, viewer, input),
        };
        let mut entries = self.entries.lock().expect("Source HTTP starts");
        // Bookkeeping capacity follows in-process ownership. An entry leaves
        // it once nothing here still works for it: a joined start that failed
        // before any actor existed, or an actor that has finished. Its receipt
        // stays in the bounded settled cache for replay and End lookup.
        let mut settled = self.settled.lock().expect("Source settled HTTP receipts");
        entries.retain(|entry| {
            if entry.actual_finished() {
                settled.push_back(std::sync::Arc::clone(entry));
                while settled.len() > 64 {
                    settled.pop_front();
                }
                false
            } else {
                true
            }
        });
        if let Some(entry) = entries.iter().chain(settled.iter()).find(|entry| {
            entry.identity.owner_key == identity.owner_key
                && entry.identity.request_id == identity.request_id
        }) {
            if entry.identity.reference != identity.reference
                || entry.identity.recipe_hash != identity.recipe_hash
            {
                return Err(SourceStartFailure::Conflict);
            }
            entry.remember_authenticated_hash(authenticated_hash)?;
            return Ok((std::sync::Arc::clone(entry), false));
        }
        // Each B incarnation has a distinct private playback ID. As in
        // the guarded claim, only one additional owner can share the
        // authenticated viewer's slot for this exact file.
        let incoming = (grant, viewer, input.reference.file_id.as_str());
        let mut viewers = std::collections::HashMap::new();
        for entry in entries.iter() {
            let key = (
                entry.grant,
                entry.viewer.as_str(),
                entry.identity.reference.file_id.as_str(),
            );
            *viewers.entry(key).or_insert(0) += 1;
        }
        if viewers.get(&incoming).is_some_and(|owners| *owners >= 2)
            || (viewers.len() >= REGISTRY_SLOTS && !viewers.contains_key(&incoming))
        {
            return Err(SourceStartFailure::Capacity);
        }
        let entry = std::sync::Arc::new(SourceStartEntry {
            identity,
            grant,
            viewer: viewer.to_owned(),
            authenticated_hashes: std::sync::Mutex::new(Vec::new()),
            published: std::sync::Mutex::new(None),
            ending: std::sync::Mutex::new(None),
            end_deadline: std::sync::OnceLock::new(),
            local_custody: Default::default(),
            ingress_node: std::sync::OnceLock::new(),
            registration_gate: Default::default(),
            changed: tokio::sync::Notify::new(),
            result: std::sync::Mutex::new(None),
            direct_terminal: Default::default(),
            task: SourceStartTask::default(),
        });
        entry.remember_authenticated_hash(authenticated_hash)?;
        entries.push(std::sync::Arc::clone(&entry));
        Ok((entry, true))
    }
}

#[derive(Clone, PartialEq, Eq)]
struct SourcePublishedLineage {
    incarnation_id: Uuid,
    session_id: Uuid,
    control_epoch: i64,
}
#[derive(Clone, serde::Serialize)]
struct SourceEndReceipt {
    reference: SourcePlaybackTarget,
    request_id: Uuid,
    incarnation_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    control_epoch: Option<i64>,
    state: &'static str,
    confirmation_id: Uuid,
    settled: bool,
}
struct SourceEndOwner {
    task: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    changed: tokio::sync::Notify,
    result: std::sync::Mutex<Option<Result<SourceEndReceipt, SourceStartFailure>>>,
}
impl SourceEndOwner {
    async fn wait(
        &self,
        deadline: std::time::Instant,
    ) -> Result<SourceEndReceipt, SourceStartFailure> {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(result) = self.result.lock().expect("Source End outcome").clone() {
                return result;
            }
            tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), changed)
                .await
                .map_err(|_| SourceStartFailure::Deadline)?;
        }
    }
}
#[derive(Clone, Copy)]
struct SourceDirectTerminal {
    incarnation_id: Uuid,
    confirmation_id: Uuid,
}

impl SourceStartRegistry {
    /// At most eight working entries plus 64 cached terminal receipts. Take
    /// only bounded handles under maps, then destroy rich aliases outside them.
    #[cfg(target_os = "linux")]
    pub(crate) fn reconcile_direct_applications(&self) {
        let entries: [Option<std::sync::Arc<SourceStartEntry>>; 72] = {
            let active = self.entries.lock().expect("Source HTTP starts");
            let settled = self.settled.lock().expect("Source settled HTTP receipts");
            let mut entries = std::array::from_fn(|_| None);
            for (slot, entry) in entries.iter_mut().zip(active.iter().chain(settled.iter())) {
                *slot = Some(std::sync::Arc::clone(entry));
            }
            entries
        };
        for entry in entries.into_iter().flatten() {
            entry.compact_direct_application();
        }
    }
}
impl SourceStartEntry {
    fn direct_terminal(&self) -> Option<SourceDirectTerminal> {
        *self
            .direct_terminal
            .lock()
            .expect("Source direct terminal observation")
    }
    fn compact_direct_application(&self) {
        let retired = {
            let mut result = self.result.lock().expect("Source HTTP outcome");
            let Some(Ok(owned)) = result.as_ref() else {
                return;
            };
            if !owned.actor.is_direct() || owned.actor.settlement_status() != Some(Ok(())) {
                return;
            }
            // This records the original actor's known HTTP/native/SQL outcome,
            // solely to replay terminal responses after dropping our alias.
            *self
                .direct_terminal
                .lock()
                .expect("Source direct terminal observation") = Some(SourceDirectTerminal {
                incarnation_id: owned.assignment.binding().incarnation_id(),
                confirmation_id: superseded::confirmation(&owned.assignment),
            });
            result.replace(Err(SourceStartFailure::Unavailable))
        };
        drop(retired);
        self.changed.notify_waiters();
    }
    fn terminal_end_receipt(&self, terminal: SourceDirectTerminal) -> SourceEndReceipt {
        let published = self.published.lock().expect("actual Source publication");
        SourceEndReceipt {
            reference: self.identity.reference.clone(),
            request_id: self.identity.request_id,
            incarnation_id: terminal.incarnation_id,
            session_id: published.as_ref().map(|p| p.session_id),
            control_epoch: published.as_ref().map(|p| p.control_epoch),
            state: "settled",
            confirmation_id: terminal.confirmation_id,
            settled: true,
        }
    }
}
fn terminal_status_facts(entry: &SourceStartEntry, incarnation_id: Uuid, settled: bool) -> Value {
    let published = entry
        .published
        .lock()
        .expect("actual Source publication")
        .clone();
    let mut facts = serde_json::json!({"reference":entry.identity.reference,"request_id":entry.identity.request_id,"incarnation_id":incarnation_id,"state":if settled {"settled"} else {"unresolved"}});
    if let Some(published) = published {
        facts["session_id"] = serde_json::json!(published.session_id);
        facts["control_epoch"] = serde_json::json!(published.control_epoch);
    }
    facts
}

impl SourceStartTaskStage {
    /// This stage's name, one of [`SOURCE_START_STAGES`].
    fn name(&self) -> &'static str {
        match self {
            Self::Registered => "registered",
            Self::ReadingIntent { .. } => "reading_intent",
            Self::IntentReady { .. } => "intent_ready",
            Self::Claiming { .. } => "claiming",
            Self::Unclaimed { .. } => "claim_refused",
            Self::Acquired(_) => "preparing",
            Self::Assigning(_) => "assigning",
            Self::Assigned(_) => "ingress_admission",
            Self::Activating(_) => "activation_authority",
            Self::InvokingFactory(_) => "factory_invocation",
            Self::FactoryRefused(_) => "factory_refused",
        }
    }
}
impl SourceStartEntry {
    fn actual_settled(&self) -> bool {
        let result = self.result.lock().expect("Source HTTP outcome");
        if self.direct_terminal().is_some() {
            return true;
        }
        result.as_ref().is_some_and(|result| {
            result
                .as_ref()
                .is_ok_and(|owned| owned.actor.settlement_status() == Some(Ok(())))
        })
    }
    /// A joined error may still own an ambiguous durable/physical obligation.
    /// Only an exact cleanup receipt allows that acquired obligation to leave
    /// admission capacity. Failure before any claim owns no durable work here.
    fn actual_finished(&self) -> bool {
        let result = self.result.lock().expect("Source HTTP outcome");
        if self.direct_terminal().is_some() {
            return true;
        }
        result.as_ref().is_some_and(|result| match result {
            Ok(owned) => owned.actor.settlement_status() == Some(Ok(())),
            Err(_) => {
                self.task
                    .cleanup_confirmation
                    .lock()
                    .expect("Source cleanup confirmation")
                    .is_some()
                    || self.failed_before_claim()
            }
        })
    }
    /// The joined Start returned without a claim of its own: it never sent
    /// one, or the Store's answer wrote nothing for it. This process owns
    /// nothing for it, which says nothing about another member or an earlier
    /// boot: only the Store can settle its End.
    fn failed_before_claim(&self) -> bool {
        matches!(
            *self.task.joined.lock().expect("Source joined task"),
            Some(SourceStartTaskJoined::Returned)
        ) && matches!(
            *self.task.stage.lock().expect("Source start stage"),
            SourceStartTaskStage::Registered
                | SourceStartTaskStage::ReadingIntent { .. }
                | SourceStartTaskStage::IntentReady { .. }
                | SourceStartTaskStage::Unclaimed { .. }
        )
    }
    /// End's release. A claim whose outcome is unknown may have written no row
    /// to release; fencing the request then proves it never will. Only an End
    /// may do that, since it also refuses every later Start of the request.
    async fn end_uninvoked(
        &self,
        state: &crate::state::AppState,
    ) -> Result<(Uuid, Uuid), SourceStartFailure> {
        let released = self.release_uninvoked(state).await;
        let uncertain = match &*self.task.cleanup.lock().expect("uninvoked Source custody") {
            Some(SourceUninvokedCleanup::UncertainG0 {
                planned_incarnation,
                ..
            }) if released.is_err() => *planned_incarnation,
            _ => return released,
        };
        ingress::settle_unadmitted(state, &self.identity.unadmitted, &self.identity.reference)
            .await?;
        let confirmation = *self
            .task
            .cleanup_confirmation
            .lock()
            .expect("Source cleanup confirmation")
            .get_or_insert_with(Uuid::new_v4);
        Ok((uncertain, confirmation))
    }
    async fn release_uninvoked(
        &self,
        state: &crate::state::AppState,
    ) -> Result<(Uuid, Uuid), SourceStartFailure> {
        let cleanup = self
            .task
            .cleanup
            .lock()
            .expect("uninvoked Source custody")
            .clone()
            .ok_or(SourceStartFailure::Unresolved)?;
        if self
            .task
            .cleanup_confirmation
            .lock()
            .expect("Source cleanup confirmation")
            .is_none()
        {
            cleanup.release(state).await?;
            let mut confirmation = self
                .task
                .cleanup_confirmation
                .lock()
                .expect("Source cleanup confirmation");
            confirmation.get_or_insert_with(|| match &cleanup {
                SourceUninvokedCleanup::G1(assignment) => superseded::confirmation(assignment),
                SourceUninvokedCleanup::G0(_) | SourceUninvokedCleanup::UncertainG0 { .. } => {
                    superseded::never_dispatched_confirmation(cleanup.incarnation())
                }
                SourceUninvokedCleanup::Unclaimed { .. } => Uuid::new_v4(),
            });
        }
        Ok((
            cleanup.incarnation(),
            self.task
                .cleanup_confirmation
                .lock()
                .expect("Source cleanup confirmation")
                .expect("actual cleanup receipt"),
        ))
    }
    fn remember_authenticated_hash(&self, hash: &str) -> Result<(), SourceStartFailure> {
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(SourceStartFailure::Unavailable);
        }
        let mut hashes = self
            .authenticated_hashes
            .lock()
            .expect("Source authenticated hashes");
        if !hashes.iter().any(|h| h == hash) {
            if hashes.len() >= 8 {
                return Err(SourceStartFailure::Capacity);
            }
            hashes.push(hash.to_owned());
        }
        Ok(())
    }
    fn observe_published(
        &self,
        owned: &SourceStartOwned,
        response: &super::hls::StartResponse,
    ) -> Result<(), SourceStartFailure> {
        let session_id =
            canonical_v4(&response.session_id).map_err(|_| SourceStartFailure::Unresolved)?;
        let control = response
            .control
            .as_ref()
            .ok_or(SourceStartFailure::Unresolved)?;
        let incarnation_id = owned.assignment.binding().incarnation_id();
        let control_epoch = i64::try_from(control.control_epoch)
            .ok()
            .filter(|e| *e > 0)
            .ok_or(SourceStartFailure::Unresolved)?;
        if control.generation != incarnation_id.to_string() {
            return Err(SourceStartFailure::Unresolved);
        }
        let actual = SourcePublishedLineage {
            incarnation_id,
            session_id,
            control_epoch,
        };
        let mut published = self.published.lock().expect("actual Source publication");
        if published.as_ref().is_some_and(|old| old != &actual) {
            return Err(SourceStartFailure::Conflict);
        }
        *published = Some(actual);
        Ok(())
    }
    fn validate_known(
        &self,
        known: Option<&SourcePublishedLineage>,
    ) -> Result<(), SourceStartFailure> {
        if let Some(known) = known {
            let actual = self.published.lock().expect("actual Source publication");
            if actual.as_ref() != Some(known) {
                return Err(SourceStartFailure::Conflict);
            }
        }
        Ok(())
    }
    fn end(
        self: &std::sync::Arc<Self>,
        state: std::sync::Arc<crate::state::AppState>,
    ) -> std::sync::Arc<SourceEndOwner> {
        let mut ending = self.ending.lock().expect("Source End owner");
        if let Some(owner) = ending.as_ref() {
            // The actor retains its actual physical proof and retries failed
            // SQL settlement. A prior error can recover only when that same
            // actor now reports actual terminal success. Pending/unknown and
            // successful receipts keep their exact original owner.
            let failed = matches!(
                *owner.result.lock().expect("Source End outcome"),
                Some(Err(_))
            );
            if !failed
                || (!self.actual_settled()
                    && !self.failed_before_claim()
                    && self
                        .task
                        .cleanup
                        .lock()
                        .expect("uninvoked Source custody")
                        .is_none())
            {
                return std::sync::Arc::clone(owner);
            }
        }
        let deadline = *self
            .end_deadline
            .get_or_init(|| std::time::Instant::now() + std::time::Duration::from_secs(305));
        let owner = std::sync::Arc::new(SourceEndOwner {
            task: std::sync::Mutex::new(None),
            changed: tokio::sync::Notify::new(),
            result: std::sync::Mutex::new(None),
        });
        *ending = Some(std::sync::Arc::clone(&owner));
        let entry = std::sync::Arc::clone(self);
        let task = std::sync::Arc::clone(&owner);
        // Insertion and detached spawn precede every wait/retirement await.
        // Disconnect loses only the HTTP waiter, never this actual obligation.
        let handle = tokio::spawn(async move {
            let result = async {
                // A live actor must request retirement before waiting for its
                // ingress writers: held response bodies finish on that signal.
                // The actor settles their custody before releasing its SQL row.
                let owned = match entry.wait(deadline).await {
                    Ok(owned) => owned,
                    Err(_) => {
                        if let Some(terminal) = entry.direct_terminal() {
                            return Ok(entry.terminal_end_receipt(terminal));
                        }
                        if let Some(assignment) = ingress::actual_assignment(&entry) {
                            ingress::retire_custody(&state, &assignment, deadline)
                                .await
                                .map_err(|_| SourceStartFailure::Unresolved)?;
                            entry.changed.notify_waiters();
                        }
                        if entry.failed_before_claim() {
                            return ingress::settle_unadmitted(
                                &state,
                                &entry.identity.unadmitted,
                                &entry.identity.reference,
                            )
                            .await;
                        }
                        let (incarnation_id, confirmation_id) = entry.end_uninvoked(&state).await?;
                        return Ok(SourceEndReceipt {
                            reference: entry.identity.reference.clone(),
                            request_id: entry.identity.request_id,
                            incarnation_id,
                            session_id: None,
                            control_epoch: None,
                            state: "settled",
                            confirmation_id,
                            settled: true,
                        });
                    }
                };
                owned
                    .actor
                    .retire_with_deadline(deadline)
                    .await
                    .map_err(SourceStartFailure::from)?;
                if owned.actor.settlement_status() != Some(Ok(())) {
                    return Err(SourceStartFailure::Unresolved);
                }
                let published = entry
                    .published
                    .lock()
                    .expect("actual Source publication")
                    .clone();
                // Use the same receipt identity as a durable replay after
                // restart, once physical/body/SQL settlement has completed.
                Ok(SourceEndReceipt {
                    reference: entry.identity.reference.clone(),
                    request_id: entry.identity.request_id,
                    incarnation_id: owned.assignment.binding().incarnation_id(),
                    session_id: published.as_ref().map(|p| p.session_id),
                    control_epoch: published.as_ref().map(|p| p.control_epoch),
                    state: "settled",
                    confirmation_id: superseded::confirmation(&owned.assignment),
                    settled: true,
                })
            }
            .await;
            if result.is_ok() {
                entry.compact_direct_application();
            }
            *task.result.lock().expect("Source End outcome") = Some(result);
            task.changed.notify_waiters();
        });
        *owner.task.lock().expect("Source End task owner") = Some(handle);
        owner
    }
}
impl SourceStartRegistry {
    /// Each live start's ingress node, keyed by the incarnation it was
    /// assigned. A start whose ledger recorded no ingress yet is absent.
    pub(crate) fn ingress_nodes(&self) -> std::collections::HashMap<Uuid, String> {
        let entries = self.entries.lock().expect("Source HTTP starts");
        entries
            .iter()
            .filter_map(|entry| {
                let node = entry.ingress_node.get()?.clone();
                let owned = entry
                    .result
                    .lock()
                    .expect("Source start result")
                    .as_ref()
                    .and_then(|result| result.as_ref().ok())
                    .map(|owned| owned.assignment.binding().incarnation_id());
                let incarnation = match owned {
                    Some(incarnation) => incarnation,
                    None => entry
                        .task
                        .stage
                        .lock()
                        .expect("Source owned start stage")
                        .incarnation()?,
                };
                Some((incarnation, node))
            })
            .collect()
    }
}
#[cfg(test)]
impl SourceStartRegistry {
    /// Entries still holding one of the registry's slots.
    pub(crate) fn live_entries(&self) -> usize {
        self.entries
            .lock()
            .expect("Source HTTP starts")
            .iter()
            .filter(|entry| !entry.actual_finished())
            .count()
    }
    /// Observe the idle lease of the copy serving this request.
    pub(crate) fn growing_fixture(
        &self,
        request_id: Uuid,
    ) -> Option<crate::transcode::source_actor::SourceGrowingFixture> {
        let entries = self.entries.lock().expect("Source HTTP starts");
        let entry = entries
            .iter()
            .find(|entry| entry.identity.request_id == request_id)?;
        let result = entry.result.lock().expect("Source start result");
        result.as_ref()?.as_ref().ok()?.actor.growing_fixture()
    }
}
impl SourceStartRegistry {
    fn current_entry(
        &self,
        grant: Uuid,
        hash: &str,
        viewer: &str,
        input: &SourceStartInput,
    ) -> Result<std::sync::Arc<SourceStartEntry>, SourceStartFailure> {
        use sha2::Digest;
        let recipe_hash: [u8; 32] = sha2::Sha256::digest(&input.canonical_recipe).into();
        let entries = self.entries.lock().expect("Source HTTP starts");
        let settled = self.settled.lock().expect("Source settled HTTP receipts");
        let entry = entries
            .iter()
            .chain(settled.iter())
            .find(|entry| {
                entry.grant == grant
                    && entry.viewer == viewer
                    && entry.identity.request_id == input.request_id
            })
            .ok_or(SourceStartFailure::Unresolved)?;
        if entry.identity.reference != input.reference || entry.identity.recipe_hash != recipe_hash
        {
            return Err(SourceStartFailure::Conflict);
        }
        entry.remember_authenticated_hash(hash)?;
        Ok(std::sync::Arc::clone(entry))
    }
    fn cleanup_entry(
        &self,
        hash: &str,
        viewer: &str,
        input: &SourceStartInput,
    ) -> Result<std::sync::Arc<SourceStartEntry>, SourceStartFailure> {
        let recipe_hash = receiver_presentation::public_recipe_hash(&input.canonical_recipe)
            .map_err(|_| SourceStartFailure::Conflict)?;
        let entries = self.entries.lock().expect("Source HTTP starts");
        let settled = self.settled.lock().expect("Source settled HTTP receipts");
        let entry = entries
            .iter()
            .chain(settled.iter())
            .find(|entry| {
                entry.viewer == viewer
                    && entry.identity.request_id == input.request_id
                    && entry
                        .authenticated_hashes
                        .lock()
                        .expect("Source authenticated hashes")
                        .iter()
                        .any(|h| h == hash)
            })
            .ok_or(SourceStartFailure::Unresolved)?;
        if entry.identity.reference != input.reference
            || entry.identity.public_recipe_hash != recipe_hash
        {
            return Err(SourceStartFailure::Conflict);
        }
        Ok(std::sync::Arc::clone(entry))
    }
}
struct SourceOperationInput {
    start: SourceStartInput,
    known: Option<SourcePublishedLineage>,
}
fn canonical_v4(value: &str) -> Result<Uuid, ApiError> {
    let id = Uuid::parse_str(value).map_err(|_| invalid())?;
    if id.get_version_num() != 4 || id.to_string() != value {
        return Err(invalid());
    }
    Ok(id)
}
fn parse_operation_request(
    bytes: &[u8],
    item: &str,
    file: &str,
    request: &str,
) -> Result<SourceOperationInput, ApiError> {
    if bytes.is_empty() || bytes.len() > 128 * 1024 {
        return Err(invalid());
    }
    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    let value = super::sharing_decision_decode::bounded_decision_value(&mut decoder)
        .map_err(|_| invalid())?;
    decoder.end().map_err(|_| invalid())?;
    let object = value.as_object().ok_or_else(invalid)?;
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "reference" | "session" | "incarnation_id" | "session_id" | "control_epoch"
        )
    }) {
        return Err(invalid());
    }
    let recipe=serde_json::to_vec(&serde_json::json!({"reference":object.get("reference").ok_or_else(invalid)?,"session":object.get("session").ok_or_else(invalid)?})).map_err(|_|invalid())?;
    let start = parse_start_request(&recipe, item, file)?;
    if canonical_v4(request)? != start.request_id {
        return Err(invalid());
    }
    let known = match (
        object.get("incarnation_id"),
        object.get("session_id"),
        object.get("control_epoch"),
    ) {
        (None, None, None) => None,
        (Some(inc), Some(sid), Some(epoch)) => Some(SourcePublishedLineage {
            incarnation_id: canonical_v4(inc.as_str().ok_or_else(invalid)?)?,
            session_id: canonical_v4(sid.as_str().ok_or_else(invalid)?)?,
            control_epoch: epoch.as_i64().filter(|e| *e > 0).ok_or_else(invalid)?,
        }),
        _ => return Err(invalid()),
    };
    Ok(SourceOperationInput { start, known })
}
// Live telemetry/control always requires the exact already-published lineage.
// Unlike End, neither operation may fall back to retained cleanup identity.
fn parse_live_operation(
    bytes: &[u8],
    item: &str,
    file: &str,
    request: &str,
    with_control: bool,
) -> Result<
    (
        SourceOperationInput,
        Option<crate::playback_control::ControlRequestV1>,
    ),
    ApiError,
> {
    if bytes.is_empty() || bytes.len() > 128 * 1024 {
        return Err(invalid());
    }
    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    let value = super::sharing_decision_decode::bounded_decision_value(&mut decoder)
        .map_err(|_| invalid())?;
    decoder.end().map_err(|_| invalid())?;
    let mut object = value.as_object().cloned().ok_or_else(invalid)?;
    let control = if with_control {
        Some(
            serde_json::from_value(object.remove("control").ok_or_else(invalid)?)
                .map_err(|_| invalid())?,
        )
    } else {
        None
    };
    let operation = parse_operation_request(
        &serde_json::to_vec(&object).map_err(|_| invalid())?,
        item,
        file,
        request,
    )?;
    let known = operation.known.as_ref().ok_or_else(invalid)?;
    if control
        .as_ref()
        .is_some_and(|control: &crate::playback_control::ControlRequestV1| {
            control.generation != known.incarnation_id.to_string()
                || i64::try_from(control.control_epoch).ok() != Some(known.control_epoch)
        })
    {
        return Err(invalid());
    }
    Ok((operation, control))
}
async fn live_operation_owner(
    state: &crate::state::AppState,
    headers: &SourceHeaders,
    input: &SourceOperationInput,
    connection: Option<&crate::SharingConnectionCancellation>,
    deadline: std::time::Instant,
) -> Result<(std::sync::Arc<SourceStartEntry>, SourceStartOwned), ApiError> {
    let viewer = viewer_hash(headers)?;
    let (hash, grant) = current_reference(state, headers, &input.start.reference).await?;
    let entry = state
        .source_http_starts
        .current_entry(grant, &hash, &viewer, &input.start)
        .map_err(SourceStartFailure::response)?;
    entry
        .validate_known(input.known.as_ref())
        .map_err(SourceStartFailure::response)?;
    receiver_presentation::require_current_receiver(&entry, headers)?;
    let owned = entry
        .wait(deadline)
        .await
        .map_err(SourceStartFailure::response)?;
    ingress::register_local(
        state,
        connection.ok_or_else(unavailable)?,
        &entry,
        &owned.assignment,
        deadline,
    )
    .await?;
    Ok((entry, owned))
}
async fn live_operation_response<G>(
    state: crate::state::AppState,
    headers: &SourceHeaders,
    input: SourceOperationInput,
    entry: &SourceStartEntry,
    connection: Option<axum::Extension<crate::SharingConnectionCancellation>>,
    content: (&'static str, Value, G),
) -> Result<axum::response::Response, ApiError>
where
    G: Into<std::sync::Arc<crate::transcode::source_actor::SourceResponseGuard>>,
{
    let (field, value, guard) = content;
    let assignment = ingress::actual_assignment(entry).ok_or_else(unavailable)?;
    ingress::publication_allowed(&state, &assignment)
        .await
        .map_err(|e| e.live_answer(headers))?;
    let (_, grant) = current_reference(&state, headers, &input.start.reference).await?;
    if grant != entry.grant {
        return Err(unavailable());
    }
    entry
        .validate_known(input.known.as_ref())
        .map_err(SourceStartFailure::response)?;
    let known = input.known.ok_or_else(invalid)?;
    let mut envelope = serde_json::json!({
        "reference": input.start.reference, "request_id": input.start.request_id,
        "incarnation_id": known.incarnation_id, "session_id": known.session_id,
        "control_epoch": known.control_epoch,
    });
    envelope[field] = value;
    let response =
        super::shared_library::source_file_json(grant, &input.start.reference, envelope)?;
    Ok(super::shared_library::guard_source_response(
        state,
        connection.map(|c| c.0),
        hold_source_body(response, guard.into()),
    )
    .await)
}
async fn vod_status(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    headers: SourceHeaders,
    axum::extract::Path((item, file, request)): axum::extract::Path<(String, String, String)>,
    connection: Option<axum::Extension<crate::SharingConnectionCancellation>>,
    body: axum::body::Body,
) -> Result<axum::response::Response, ApiError> {
    let deadline = headers.deadline(super::shared_request_budget::CONTROL);
    let bytes = axum::body::to_bytes(body, 128 * 1024)
        .await
        .map_err(|_| invalid())?;
    let (input, _) = parse_live_operation(&bytes, &item, &file, &request, false)?;
    let (entry, owned) = live_operation_owner(
        &state,
        &headers,
        &input,
        connection.as_ref().map(|value| &value.0),
        deadline,
    )
    .await?;
    let (status, guard) = owned
        .actor
        .open_status(deadline)
        .await
        .map_err(SourceStartFailure::from)
        .map_err(SourceStartFailure::response)?
        .into_parts();
    live_operation_response(
        state,
        &headers,
        input,
        &entry,
        connection,
        (
            "status",
            serde_json::to_value(status).map_err(|_| unavailable())?,
            guard,
        ),
    )
    .await
}
async fn control(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    headers: SourceHeaders,
    axum::extract::Path((item, file, request)): axum::extract::Path<(String, String, String)>,
    connection: Option<axum::Extension<crate::SharingConnectionCancellation>>,
    body: axum::body::Body,
) -> Result<axum::response::Response, ApiError> {
    let deadline = headers.deadline(super::shared_request_budget::COMMAND);
    let bytes = axum::body::to_bytes(body, 128 * 1024)
        .await
        .map_err(|_| invalid())?;
    let (input, control) = parse_live_operation(&bytes, &item, &file, &request, true)?;
    let request = control.ok_or_else(invalid)?;
    let (entry, owned) = live_operation_owner(
        &state,
        &headers,
        &input,
        connection.as_ref().map(|value| &value.0),
        deadline,
    )
    .await?;
    // A dropped HTTP waiter cannot discard an accepted actor exchange or its
    // nested observations. The exact owned task retains the physical guard.
    let command = request.clone();
    let task = tokio::spawn(Box::pin(async move {
        owned.actor.control(command, deadline).await
    }));
    let opened = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), task)
        .await
        .map_err(|_| SourceStartFailure::Deadline.response())?
        .map_err(|_| SourceStartFailure::Unresolved.response())?
        .map_err(SourceStartFailure::from)
        .map_err(SourceStartFailure::response)?;
    let (response, guard) = opened.into_response(&request);
    // An authenticated exchange the actor definitively refused is answered
    // with its closed refusal code, never collapsed into a transport status:
    // B must tell an ended session from a stale fence or a rate limit.
    let (field, value) = match response {
        Ok(response) => (
            "response",
            serde_json::to_value(response).map_err(|_| unavailable())?,
        ),
        Err(error) => (
            "refusal",
            serde_json::to_value(
                super::sharing_playback_wire::SharedControlRefusal::from_state(error),
            )
            .map_err(|_| unavailable())?,
        ),
    };
    live_operation_response(
        state,
        &headers,
        input,
        &entry,
        connection,
        (field, value, guard),
    )
    .await
}
async fn status(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    headers: SourceHeaders,
    axum::extract::Path((item, file, request)): axum::extract::Path<(String, String, String)>,
    connection: Option<axum::Extension<crate::SharingConnectionCancellation>>,
    body: axum::body::Body,
) -> Result<axum::response::Response, ApiError> {
    let deadline = headers.deadline(super::shared_request_budget::CONTROL);
    let bytes = axum::body::to_bytes(body, 128 * 1024)
        .await
        .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_status.body", error_class = "invalid", "Source status refused"); invalid() })?;
    let input = parse_operation_request(&bytes, &item, &file, &request).inspect_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_status.input", error_class = "invalid", "Source status refused"); })?;
    let viewer = viewer_hash(&headers).inspect_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_status.viewer", error_class = "invalid", "Source status refused"); })?;
    let hash = source_credential_hash(&headers).inspect_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_status.credential", error_class = "invalid", "Source status refused"); })?;
    let current = current_reference(&state, &headers, &input.start.reference).await;
    tracing::debug!(target: "plurx::sharing", stage = "source_status.current_reference", current_authority = current.is_ok(), "Source status authority observation");
    // A failed live proof is not a cleanup receipt. Keep the old
    // cleanup-only projection for legacy and recovery callers.
    let live = super::sharing::answer::affirmed(&headers);
    let current = if live { Ok(current?) } else { current };
    let entry = match current.as_ref() {
        Ok((current_hash, current_grant)) => state.source_http_starts.current_entry(
            *current_grant,
            current_hash,
            &viewer,
            &input.start,
        ),
        Err(_) => state
            .source_http_starts
            .cleanup_entry(&hash, &viewer, &input.start),
    };
    // An entry that claimed nothing cannot speak for a published lineage.
    let entry = entry.and_then(|entry| {
        if input.known.is_some() && entry.failed_before_claim() {
            Err(SourceStartFailure::Unresolved)
        } else {
            Ok(entry)
        }
    });
    let entry = match entry {
        Ok(entry) => Ok(entry),
        // Cleanup-only observation of a superseded boot's incarnation: the
        // durable terminal fact only, never live content or readiness.
        Err(missing) => {
            let require_sealed = current.is_ok() && !headers.cleanup_only();
            if !require_sealed || !headers.arrived_forwarded() {
                if let Some(facts) =
                    Box::pin(superseded::status(&state, &hash, &viewer, &input, require_sealed))
                        .await?
                {
                    return Ok(status_projection(facts, crate::sharing_client::persistence::Terminal::Superseded));
                }
            }
            Err(missing)
        }
    }
    .inspect_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_status.entry", error_class = "operation_refused", "Source status refused"); }).map_err(SourceStartFailure::response)?;
    entry
        .validate_known(input.known.as_ref())
        .inspect_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_status.known_lineage", error_class = "operation_refused", "Source status refused"); })
        .map_err(SourceStartFailure::response)?;
    if let Some(terminal) = entry.direct_terminal() {
        return Ok(status_projection(
            terminal_status_facts(&entry, terminal.incarnation_id, true),
            crate::sharing_client::persistence::Terminal::Ended,
        ));
    }
    let owned = match entry.wait(deadline).await {
        Ok(owned) => owned,
        Err(error) => {
            // Compaction may have replaced the live outcome after the first
            // terminal observation. Re-read before mapping a live-only error.
            if let Some(terminal) = entry.direct_terminal() {
                return Ok(status_projection(
                    terminal_status_facts(&entry, terminal.incarnation_id, true),
                    crate::sharing_client::persistence::Terminal::Ended,
                ));
            }
            return Err(error.response());
        }
    };
    let ledger = state
        .store
        .source_ingress_custody(&owned.assignment)
        .await
        // A Store that cannot answer passes only for an owner still live: an
        // ending one cannot be kept by a retry, whatever the Store says later.
        .map_err(|_| { let retiring = owned.actor.is_retiring(); tracing::warn!(target: "plurx::sharing", stage = "source_status.ledger_read", error_class = "store", retiring, "Source status refused"); if retiring { unavailable() } else { live_refusal_retry() } })?
        .ok_or_else(|| { tracing::warn!(target: "plurx::sharing", stage = "source_status.ledger_read", error_class = "absent", "Source status refused"); unavailable() })?;
    let ending =
        ledger.state.is_sealed() || entry.ending.lock().expect("Source ending owner").is_some();
    let cleanup_only = headers.cleanup_only() || current.is_err() || ending;
    if !cleanup_only {
        receiver_presentation::require_current_receiver(&entry, &headers)?;
        if !headers.arrived_forwarded()
            && receiver_presentation::recipe_uses_split(&entry.identity.recipe)
            && !receiver_presentation::authenticated_receiver_split(&headers)
        {
            return Err(receiver_presentation::unavailable());
        }
        ingress::register_local(
            &state,
            &connection.as_ref().ok_or_else(|| { tracing::warn!(target: "plurx::sharing", stage = "source_status.connection", error_class = "absent", "Source status refused"); unavailable() })?.0,
            &entry,
            &owned.assignment,
            deadline,
        )
        .await.inspect_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_status.register_local", error_class = "operation_refused", "Source status refused"); })?;
    }
    if let (Ok((_, current_grant)), true) =
        (current.as_ref(), owned.actor.is_direct() && !cleanup_only)
    {
        match direct::published_reply(
            &state,
            &headers,
            &entry,
            &owned,
            &input.start.reference,
            *current_grant,
            deadline,
        )
        .await
        {
            Ok(response) => {
                return Ok(super::shared_library::guard_source_response(
                    state,
                    connection.map(|c| c.0),
                    response,
                )
                .await)
            }
            // A direct owner has no HLS Start response to open: a refusal
            // that passes is answered as a retry. Any other has already
            // retired the owner and is answered with the terminal
            // projection below.
            Err(refusal) => {
                tracing::warn!(target: "plurx::sharing", stage = "source_status.direct_published", transient = refusal.transient, "Source status refused");
                // A recheck after the actor opened can itself fail. Only
                // the actor can attest retirement, never a failed store read.
                if refusal.transient || (live && !owned.actor.is_retiring()) {
                    return Err(refusal.answer);
                }
            }
        }
    }
    if current.is_ok() && !cleanup_only && !owned.actor.is_direct() {
        let opened = owned.actor.open_start_response(deadline).await;
        if let Err(refusal) = &opened {
            tracing::warn!(target: "plurx::sharing", stage = "source_status.vod_published", error_class = ?refusal.error, transient = refusal.is_transient(), "Source status refused");
            // A refusal that passes on its own is answered as one: a typed
            // retry the receiver keeps its live session through. Only a
            // terminal one falls through to the terminal projection below.
            if refusal.is_transient() {
                return Err(live_refusal_retry());
            }
        }
        if let Ok((response, guard)) = opened {
            ingress::publication_allowed(&state, &owned.assignment).await.inspect_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_status.publication_allowed", error_class = "operation_refused", "Source status refused"); }).map_err(|e|e.live_answer(&headers))?;
            entry
                .observe_published(&owned, &response)
                .inspect_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_status.observed_reply", error_class = "operation_refused", "Source status refused"); })
                .map_err(SourceStartFailure::response)?;
            // The same actual full Start envelope/guard is used for live status;
            // neither stored JSON nor cleanup authority can establish readiness.
            let (_, current_grant) =
                current_reference(&state, &headers, &input.start.reference).await.inspect_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_status.current_recheck", error_class = "operation_refused", "Source status refused"); })?;
            if current_grant != entry.grant {
                tracing::warn!(target: "plurx::sharing", stage = "source_status.grant_recheck", error_class = "mismatch", "Source status refused");
                return Err(unavailable());
            }
            let response = super::shared_library::source_file_json(
                entry.grant,
                &input.start.reference,
                serde_json::json!({"reference":input.start.reference,"incarnation_id":owned.assignment.binding().incarnation_id(),"response":response}),
            )?;
            return Ok(super::shared_library::guard_source_response(
                state,
                connection.map(|c| c.0),
                hold_start_body(response, guard),
            )
            .await);
        }
    }
    tracing::debug!(target: "plurx::sharing", stage = "source_status.cleanup_projection", cleanup_only, current_authority = current.is_ok(), "Source status returns terminal-only projection");
    // Revoked grants get no live metadata, resources or readiness. The exact
    // retained cleanup identity may observe only genuine terminal settlement.
    let facts = terminal_status_facts(
        &entry,
        owned.assignment.binding().incarnation_id(),
        owned.actor.settlement_status() == Some(Ok(())),
    );
    // The ingress may have lost a reference read even though this owner
    // is live. Only the owner's own evidence can make cleanup terminal.
    let ended = ending
        || owned.actor.is_retiring()
        || facts["state"] == "settled"
        || (!cleanup_only && !owned.actor.is_direct());
    if ended {
        Ok(status_projection(
            facts,
            crate::sharing_client::persistence::Terminal::Ended,
        ))
    } else {
        let mut response = axum::Json(facts).into_response();
        response
            .extensions_mut()
            .insert(super::sharing::answer::UnresolvedStatus);
        Ok(response)
    }
}

// Preserve the exact cleanup payload for older callers. Only an affirmed
// live request consumes the terminal marker at the outer guard.
fn status_projection(
    facts: Value,
    terminal: crate::sharing_client::persistence::Terminal,
) -> axum::response::Response {
    let mut response = axum::Json(facts).into_response();
    response.extensions_mut().insert(terminal);
    response
}
async fn end(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    headers: SourceHeaders,
    axum::extract::Path((item, file, request)): axum::extract::Path<(String, String, String)>,
    connection: Option<axum::Extension<crate::SharingConnectionCancellation>>,
    body: axum::body::Body,
) -> Result<axum::Json<SourceEndReceipt>, ApiError> {
    let bytes = axum::body::to_bytes(body, 128 * 1024)
        .await
        .map_err(|_| invalid())?;
    let input = parse_operation_request(&bytes, &item, &file, &request)?;
    let viewer = viewer_hash(&headers)?;
    let hash = source_credential_hash(&headers)?;
    // Cleanup authenticates only the exact previously owned obligation. It
    // grants no resource/status content permission and reads no expired grant.
    let entry = match state
        .source_http_starts
        .cleanup_entry(&hash, &viewer, &input.start)
        .and_then(|entry| {
            // An entry that claimed nothing knows nothing about the request.
            if entry.failed_before_claim() {
                Err(SourceStartFailure::Unresolved)
            } else {
                Ok(entry)
            }
        }) {
        Ok(entry) => entry,
        // No entry in this process. A superseded boot of this node may have
        // owned it; that settles from durable rows, anything else refuses.
        Err(missing) => {
            return Box::pin(superseded::end(
                &state,
                &headers,
                &hash,
                &viewer,
                &input,
                connection.as_ref().map(|extension| &extension.0),
                missing,
            ))
            .await
            .map(axum::Json);
        }
    };
    entry
        .validate_known(input.known.as_ref())
        .map_err(SourceStartFailure::response)?;
    let owner = entry.end(std::sync::Arc::new(state.clone()));
    let drivers = ingress::end_request_drivers(
        &state,
        &headers,
        connection.as_ref().map(|extension| &extension.0),
    );
    if ingress::end_uses_registered_driver(&state, &entry, &drivers).await? {
        // Either the ingress writer or a pooled internal writer may carry
        // existing media debt. Return before waiting for that same writer.
        return Err(SourceStartFailure::Unresolved.response());
    }
    let receipt = owner
        // A different driver may await the retained owner for a bounded reply;
        // retries preserve the same task and original retirement budget.
        .wait(headers.deadline(std::time::Duration::from_secs(9)))
        .await
        .map_err(SourceStartFailure::response)?;
    Ok(axum::Json(receipt))
}

#[derive(Clone)]
struct SourceStartOwned {
    actor: crate::transcode::source_actor::SourceViewerActor,
    assignment: plurx_core::sharing_source_sessions::SourceDispatchAssignment,
}
impl From<crate::transcode::source_actor::SourceWorkerError> for SourceStartFailure {
    fn from(value: crate::transcode::source_actor::SourceWorkerError) -> Self {
        use crate::transcode::source_actor::SourceWorkerError as E;
        match value {
            E::Unavailable => Self::Unavailable,
            E::NotYet => Self::NotYet,
            E::RescanRequired => Self::RescanRequired,
            E::CopyTargetExceeded => Self::CopyTargetExceeded,
            E::CopyInitContractChanged => Self::CopyInitContractChanged,
            E::CopyClockUnknown => Self::CopyClockUnknown,
            E::CopySyncUnverified => Self::CopySyncUnverified,
            E::CopyInputLimit => Self::CopyInputLimit,
            E::CopyOutputSkew => Self::CopyOutputSkew,
            E::CopyHevcInspectionFailed => Self::CopyHevcInspectionFailed,
            E::HevcConfigurationUnsupported => Self::HevcConfigurationUnsupported,
            E::SourceDeclarationUnsupported(condition) => {
                Self::SourceDeclarationUnsupported(condition)
            }
            E::CopyRecipeDisagrees(condition) => Self::CopyRecipeDisagrees(condition),
            E::Capacity => Self::Capacity,
            E::Conflict => Self::Conflict,
            E::Deadline => Self::Deadline,
            E::Unresolved => Self::Unresolved,
            E::Unsupported => Self::Unsupported,
        }
    }
}
impl SourceStartFailure {
    /// [`Self::response`], naming the failing `stage` for a receiver that
    /// affirmed it reads one (AC-7). Only a typed refusal and only a stage of
    /// [`SOURCE_START_STAGES`] gains the field; every other answer is as is.
    fn response_at(self, stage: Option<&'static str>) -> ApiError {
        let response = self.response();
        let Some(stage) = stage.filter(|stage| SOURCE_START_STAGES.contains(stage)) else {
            return response;
        };
        match response {
            ApiError::Typed {
                status,
                code,
                message,
            } => {
                let mut detail = serde_json::Map::new();
                detail.insert("stage".to_owned(), serde_json::Value::from(stage));
                ApiError::TypedDetail {
                    status,
                    code,
                    message,
                    detail,
                }
            }
            other => other,
        }
    }
    fn response(self) -> ApiError {
        let (status, code) = match self {
            Self::Conflict => (StatusCode::CONFLICT, "sharing_start_conflict"),
            Self::RescanRequired => (StatusCode::CONFLICT, "source_rescan_required"),
            Self::CopyTargetExceeded => (StatusCode::UNPROCESSABLE_ENTITY, "copy_target_exceeded"),
            Self::CopyInitContractChanged => (StatusCode::CONFLICT, "copy_init_contract_changed"),
            Self::CopyClockUnknown => (StatusCode::UNPROCESSABLE_ENTITY, "copy_clock_unknown"),
            Self::CopySyncUnverified => (StatusCode::UNPROCESSABLE_ENTITY, "copy_sync_unverified"),
            Self::CopyInputLimit => (StatusCode::UNPROCESSABLE_ENTITY, "copy_range_input_limit"),
            Self::CopyOutputSkew => (StatusCode::UNPROCESSABLE_ENTITY, "copy_observation_skew"),
            Self::CopyHevcInspectionFailed => (
                StatusCode::SERVICE_UNAVAILABLE,
                "copy_hevc_inspection_failed",
            ),
            Self::HevcConfigurationUnsupported => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "hevc_configuration_unsupported",
            ),
            // The one refusal whose reply names its condition: a closed
            // identifier, so the Source's answer says which declaration.
            Self::SourceDeclarationUnsupported(condition) => {
                let code = "source_declaration_unsupported";
                #[cfg(test)]
                eprintln!("actual Source Start refusal={code}");
                return ApiError::typed(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    code,
                    format!("The copy cannot carry this file's {condition} declaration"),
                );
            }
            // Named like a declaration refusal, but the disagreement is with
            // this delivery's own copy recipe, not proven to be the file's.
            Self::CopyRecipeDisagrees(condition) => {
                let code = "copy_recipe_disagrees";
                #[cfg(test)]
                eprintln!("actual Source Start refusal={code}");
                return ApiError::typed(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    code,
                    format!("The copy did not carry the {condition} its delivery planned"),
                );
            }
            Self::RetargetUnassigned => (StatusCode::CONFLICT, "sharing_start_relocate_unassigned"),
            Self::Capacity => (StatusCode::TOO_MANY_REQUESTS, "sharing_start_capacity"),
            Self::Unsupported => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "sharing_start_unsupported",
            ),
            Self::Unresolved => (StatusCode::SERVICE_UNAVAILABLE, "sharing_start_unresolved"),
            Self::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "sharing_start_unavailable"),
            Self::NotYet => {
                return ApiError::TypedRetry {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    code: "sharing_source_not_prepared",
                    message: "Source title qualification is pending".to_owned(),
                    retry_after_seconds: 1,
                }
            }
            Self::Deadline => (StatusCode::SERVICE_UNAVAILABLE, "sharing_start_deadline"),
        };
        ApiError::typed(status, code, "Shared start is unavailable")
    }
}
impl SourceStartEntry {
    /// This Start's own refusal, once its work has ended without publishing.
    /// `None` when it was published, or was retired for another reason.
    async fn failed_start(
        &self,
        stage_affirmed: bool,
        deadline: std::time::Instant,
    ) -> Option<ApiError> {
        let (failure, stage) = match self.wait(deadline).await {
            Err(failure) => (
                failure,
                Some(self.task.stage.lock().expect("Source start stage").name()),
            ),
            Ok(owned) => (
                owned.actor.startup_error()?.into(),
                owned.actor.startup_failure_stage(),
            ),
        };
        Some(failure.response_at(stage.filter(|_| stage_affirmed)))
    }
    async fn wait(
        &self,
        deadline: std::time::Instant,
    ) -> Result<SourceStartOwned, SourceStartFailure> {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(result) = self.result.lock().expect("Source HTTP outcome").clone() {
                return result;
            }
            tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), changed)
                .await
                .map_err(|_| SourceStartFailure::Deadline)?;
        }
    }
}
pub(crate) async fn settle_ingress_custody(
    state: &crate::state::AppState,
    assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
    deadline: std::time::Instant,
    mode: crate::sharing_connection_custody::DriverCloseMode,
) -> Result<(), ApiError> {
    ingress::retire_custody_with_mode(state, assignment, deadline, mode).await
}
pub(crate) fn internal_forwarding_router() -> axum::Router<crate::state::AppState> {
    axum::Router::new()
        .route(
            forwarding::LOCATE_PATH,
            axum::routing::post(forwarding::locate)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            forwarding::PREPARE_PATH,
            axum::routing::post(forwarding::prepare),
        )
        .route(
            forwarding::CONTROL_PATH,
            axum::routing::post(forwarding::receive_control),
        )
        .route(
            forwarding::FORWARD_PATH,
            axum::routing::post(forwarding::receive),
        )
        .route(
            forwarding::REGISTER_PATH,
            axum::routing::post(forwarding::register_http),
        )
        .route(
            forwarding::ACK_PATH,
            axum::routing::post(forwarding::ack_http),
        )
        .layer(axum::extract::DefaultBodyLimit::max(
            forwarding::MAX_WIRE_BYTES,
        ))
}
pub(crate) fn peer_router(state: crate::state::AppState) -> axum::Router<crate::state::AppState> {
    axum::Router::new()
        .route(
            "/sharing/v1/items/{item}/files/{file}/sessions",
            axum::routing::post(start),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            super::shared_library::source_content_guard,
        ))
        .merge(
            axum::Router::new()
                .route(
                    "/sharing/v1/items/{item}/files/{file}/sessions/{request}/end",
                    axum::routing::post(end),
                )
                .route(
                    "/sharing/v1/items/{item}/files/{file}/sessions/{request}/status",
                    axum::routing::post(status),
                )
                .route(
                    "/sharing/v1/items/{item}/files/{file}/sessions/{request}/vod-status",
                    axum::routing::post(vod_status),
                )
                .route(
                    "/sharing/v1/items/{item}/files/{file}/sessions/{request}/control",
                    axum::routing::post(control),
                )
                .route(
                    "/sharing/v1/items/{item}/files/{file}/sessions/{request}/resources",
                    axum::routing::post(resources),
                )
                .route(
                    "/sharing/v1/items/{item}/files/{file}/sessions/{request}/direct",
                    axum::routing::post(direct::direct_bytes),
                ),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            forwarding::route_to_owner,
        ))
}
#[cfg(test)]
pub(crate) struct SourceReadJobGate {
    pub(crate) entered: std::sync::atomic::AtomicBool,
    pub(crate) complete: std::sync::atomic::AtomicBool,
    pub(crate) file_closed: std::sync::atomic::AtomicBool,
    released: std::sync::Mutex<bool>,
    release: std::sync::Condvar,
    #[cfg(target_os = "linux")]
    core: std::sync::Arc<
        plurx_core::adaptive_resources::runtime::direct_source::DirectSourceReadGate,
    >,
}
#[cfg(test)]
impl Default for SourceReadJobGate {
    fn default() -> Self {
        Self {
            entered: std::sync::atomic::AtomicBool::new(false),
            complete: std::sync::atomic::AtomicBool::new(false),
            file_closed: std::sync::atomic::AtomicBool::new(false),
            released: std::sync::Mutex::new(false),
            release: std::sync::Condvar::new(),
            #[cfg(target_os = "linux")]
            core: plurx_core::adaptive_resources::runtime::direct_source::DirectSourceReadGate::new(
            ),
        }
    }
}
#[cfg(test)]
impl SourceReadJobGate {
    pub(crate) fn entered(&self) -> bool {
        self.entered.load(std::sync::atomic::Ordering::SeqCst) || {
            #[cfg(target_os = "linux")]
            {
                self.core.entered()
            }
            #[cfg(not(target_os = "linux"))]
            {
                false
            }
        }
    }
    pub(crate) fn complete(&self) -> bool {
        self.complete.load(std::sync::atomic::Ordering::SeqCst) || {
            #[cfg(target_os = "linux")]
            {
                self.core.complete()
            }
            #[cfg(not(target_os = "linux"))]
            {
                false
            }
        }
    }
    pub(crate) fn file_closed(&self) -> bool {
        self.file_closed.load(std::sync::atomic::Ordering::SeqCst) || {
            #[cfg(target_os = "linux")]
            {
                self.core.file_closed()
            }
            #[cfg(not(target_os = "linux"))]
            {
                false
            }
        }
    }
    fn park(&self) -> std::io::Result<()> {
        let mut released = self.released.lock().expect("read job gate");
        self.entered
            .store(true, std::sync::atomic::Ordering::SeqCst);
        while !*released {
            let (next, timeout) = self
                .release
                .wait_timeout(released, std::time::Duration::from_secs(30))
                .expect("read gate wait");
            released = next;
            if timeout.timed_out() && !*released {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "test read gate abandoned",
                ));
            }
        }
        Ok(())
    }
    pub(crate) fn release(&self) {
        *self.released.lock().expect("read gate") = true;
        self.release.notify_all();
        #[cfg(target_os = "linux")]
        self.core.release();
    }
}
struct SourceReadFile {
    file: Option<std::fs::File>,
    #[cfg(test)]
    gate: Option<std::sync::Arc<SourceReadJobGate>>,
}
impl Drop for SourceReadFile {
    fn drop(&mut self) {
        // The owned OS file is really closed before the barrier credit is
        // returned by the enclosing reader's later guard-field drop.
        drop(self.file.take());
        #[cfg(test)]
        if let Some(gate) = &self.gate {
            gate.file_closed
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

struct SourceMediaPins {
    _retained: Option<std::sync::Arc<crate::vodserve::retained::RetainedVodArtifact>>,
    _cache: Option<crate::playback_cache::CachePin>,
    _projection: Option<std::sync::Arc<tokio::sync::OwnedSemaphorePermit>>,
}

// An owned read job retains its actual Source barrier independently of the
// waiting Body future. File drops before guard when the last owner goes away.
struct SourceFileReader {
    transfer: Option<std::sync::Arc<crate::source_custody::SharedDirectLease>>,
    file: std::sync::Mutex<SourceReadFile>,
    _pins: Option<SourceMediaPins>,
    guard: std::sync::Arc<crate::transcode::source_actor::SourceResponseGuard>,
}
const SOURCE_READ_JOB_LIMIT: usize = 8;
pub(super) static SOURCE_READ_JOBS: std::sync::LazyLock<std::sync::Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| {
        std::sync::Arc::new(tokio::sync::Semaphore::new(SOURCE_READ_JOB_LIMIT))
    });

pub(crate) fn source_read_job_occupancy() -> (usize, usize) {
    (
        SOURCE_READ_JOB_LIMIT.saturating_sub(SOURCE_READ_JOBS.available_permits()),
        SOURCE_READ_JOB_LIMIT,
    )
}
async fn source_file_body(
    file: crate::vodserve::ReadyFile,
    guard: std::sync::Arc<crate::transcode::source_actor::SourceResponseGuard>,
    len: u64,
    start: Option<u64>,
    pins: Option<SourceMediaPins>,
    #[cfg(test)] gate: Option<std::sync::Arc<SourceReadJobGate>>,
) -> Result<axum::body::Body, ApiError> {
    // Source custody currently selects the concrete legacy file owner. A
    // counted finite output has its own original native reader, which cannot
    // be converted into an uncounted Tokio file for this actor.
    let file = match file {
        crate::vodserve::ReadyFile::Local(file) => file,
        #[cfg(unix)]
        crate::vodserve::ReadyFile::Finite { .. } => return Err(unavailable()),
        // A selected copy object is likewise read only through its counted
        // native reader; it is never converted into an uncounted file here.
        #[cfg(target_os = "linux")]
        crate::vodserve::ReadyFile::Copy { .. } => return Err(unavailable()),
    };
    let transfer = match &guard.source_request {
        Some(session) => Some(session.ready().await.map_err(|_| unavailable())?),
        None => None,
    };
    let conversion_guard = std::sync::Arc::clone(&guard);
    // Tokio may already own an outstanding blocking operation. The conversion
    // task is detached from waiter cancellation and holds the real barrier until
    // into_std has actually joined it; dropping a JoinHandle is not a join.
    let conversion = tokio::spawn(async move {
        let mut file = file.into_std().await;
        if let Some(start) = start {
            // A seek is an lseek on the owned descriptor: no disk wait.
            std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(start))?;
        }
        Ok::<_, std::io::Error>(std::sync::Arc::new(SourceFileReader {
            transfer,
            file: std::sync::Mutex::new(SourceReadFile {
                file: Some(file),
                #[cfg(test)]
                gate,
            }),
            _pins: pins,
            guard: conversion_guard,
        }))
    });
    let reader = tokio::select! {biased;
        ()=guard.cancelled()=>return Err(unavailable()),
        result=conversion=>result.map_err(|_|unavailable())?.map_err(|_|unavailable())?,
    };
    let stream = futures_util::stream::try_unfold(
        (reader, len),
        |(reader, remaining)| async move {
            if remaining == 0 {
                return Ok(None);
            }
            let chunk = remaining.min(64 * 1024) as usize;
            let (size, read_activity) = match &reader.transfer {
                Some(session) => {
                    let (count, activity) = tokio::select! {biased;
                        ()=reader.guard.cancelled()=>return Err(std::io::Error::other("Source body retired")),
                        reserved=session.reserve_read(chunk)=>reserved?,
                    };
                    (count, Some(activity))
                }
                None => (chunk, None),
            };
            // Wait for a read slot rather than failing a live body: a long
            // direct body and a segment share these slots. Retirement still
            // ends the wait at once.
            let permit = tokio::select! {biased;
                ()=reader.guard.cancelled()=>return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied,"Source body retired")),
                permit=std::sync::Arc::clone(&SOURCE_READ_JOBS).acquire_owned()=>permit.map_err(|_| std::io::Error::other("Source read capacity"))?,
            };
            let job_reader = std::sync::Arc::clone(&reader);
            let job = tokio::task::spawn_blocking(move || {
                let read_activity = read_activity;
                use std::io::Read;
                let _permit = permit;
                let mut bytes = vec![0; size];
                #[cfg(test)]
                let gate = job_reader.file.lock().expect("Source reader").gate.clone();
                #[cfg(test)]
                if let Some(gate) = &gate {
                    gate.park()?;
                }
                let n = job_reader
                    .file
                    .lock()
                    .expect("Source file reader")
                    .file
                    .as_mut()
                    .expect("owned FD")
                    .read(&mut bytes)?;
                #[cfg(test)]
                if let Some(gate) = &gate {
                    gate.complete
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
                bytes.truncate(n);
                if n > 0 {
                    if let Some(activity) = &read_activity {
                        activity.completed();
                    }
                }
                Ok::<_, std::io::Error>(bytes)
            });
            let bytes = tokio::select! {biased;
                ()=reader.guard.cancelled()=>return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied,"Source body retired")),
                result=job=>result.map_err(std::io::Error::other)??,
            };
            if bytes.is_empty() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "Source resource truncated",
                ));
            }
            let count = bytes.len() as u64;
            let remaining = remaining - count;
            Ok(Some((bytes::Bytes::from(bytes), (reader, remaining))))
        },
    );
    Ok(axum::body::Body::from_stream(stream))
}
struct SourceResourceInput {
    range: Option<plurxd_app::sharing_client::ResourceRange>,
    operation: SourceOperationInput,
    resource: plurx_core::sharing_resources::SharingHlsResource,
}
fn parse_resource_request(
    bytes: &[u8],
    item: &str,
    file: &str,
    request: &str,
) -> Result<SourceResourceInput, ApiError> {
    if bytes.is_empty() || bytes.len() > 128 * 1024 {
        return Err(invalid());
    }
    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    let mut value = super::sharing_decision_decode::bounded_decision_value(&mut decoder)
        .map_err(|_| invalid())?;
    decoder.end().map_err(|_| invalid())?;
    let object = value.as_object_mut().ok_or_else(invalid)?;
    let range = object
        .remove("range")
        .map(|value| {
            // Require the closed C2 shape, including an explicit null open end.
            if value.get("end").is_none() {
                return Err(invalid());
            }
            serde_json::from_value::<plurxd_app::sharing_client::ResourceRange>(value)
                .map_err(|_| invalid())
        })
        .transpose()?;
    let resource = object.remove("resource").ok_or_else(invalid)?;
    let resource = plurx_core::sharing_resources::SharingHlsResource::parse(
        resource.as_str().ok_or_else(invalid)?,
    )
    .map_err(|_| invalid())?;
    let operation = parse_operation_request(
        &serde_json::to_vec(&value).map_err(|_| invalid())?,
        item,
        file,
        request,
    )?;
    if operation.known.is_none() {
        return Err(invalid());
    }
    if range.is_some_and(|requested| {
        !requested.valid() || !plurxd_app::sharing_client::ResourceRange::allowed(&resource)
    }) {
        return Err(invalid());
    }
    Ok(SourceResourceInput {
        range,
        operation,
        resource,
    })
}
async fn resources(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    headers: SourceHeaders,
    axum::extract::Path((item, file, request)): axum::extract::Path<(String, String, String)>,
    connection: Option<axum::Extension<crate::SharingConnectionCancellation>>,
    #[cfg(test)] read_gate: Option<axum::Extension<std::sync::Arc<SourceReadJobGate>>>,
    body: axum::body::Body,
) -> Result<axum::response::Response, ApiError> {
    use plurx_core::sharing_resources::{validate_sharing_playlist, SharingHlsResourceKind};
    let deadline = headers.deadline(super::shared_request_budget::DIRECT);
    let bytes = axum::body::to_bytes(body, 128 * 1024)
        .await
        .map_err(|_| invalid())?;
    let input = parse_resource_request(&bytes, &item, &file, &request)?;
    let viewer = viewer_hash(&headers)?;
    let (hash, grant) =
        current_reference(&state, &headers, &input.operation.start.reference).await?;
    let entry = state
        .source_http_starts
        .current_entry(grant, &hash, &viewer, &input.operation.start)
        .map_err(SourceStartFailure::response)?;
    receiver_presentation::require_current_receiver(&entry, &headers)?;
    entry
        .validate_known(input.operation.known.as_ref())
        .map_err(SourceStartFailure::response)?;
    let owned = entry
        .wait(deadline)
        .await
        .map_err(SourceStartFailure::response)?;
    ingress::register_local(
        &state,
        &connection.as_ref().ok_or_else(unavailable)?.0,
        &entry,
        &owned.assignment,
        deadline,
    )
    .await?;
    let opened = owned.actor.open_resource(&input.resource, deadline).await;
    let (_, current_grant) =
        current_reference(&state, &headers, &input.operation.start.reference).await?;
    ingress::publication_allowed(&state, &owned.assignment)
        .await
        .map_err(|e| e.live_answer(&headers))?;
    if current_grant != grant {
        return Err(unavailable());
    }
    let opened = opened.map_err(|refusal| {
        use crate::transcode::source_actor::SourceWorkerError;
        let error = refusal.error;
        let native_caption = input.resource.cached_subtitle_revision().is_none()
            && matches!(
                input.resource.kind(),
                SharingHlsResourceKind::SubtitlePlaylist { .. }
                    | SharingHlsResourceKind::SubtitleSegment { .. }
            );
        if error == SourceWorkerError::NotYet && refusal.is_transient() {
            segment_pending()
        } else if error == SourceWorkerError::Capacity
            || (error == SourceWorkerError::Deadline && native_caption)
        {
            ApiError::TypedRetry {
                status: StatusCode::TOO_MANY_REQUESTS,
                code: "sharing_resource_busy",
                message: "The shared playback resource is still preparing".into(),
                retry_after_seconds: 1,
            }
        } else if refusal.is_transient() {
            // The receiver relays this as unavailable and keeps the session.
            live_refusal_retry()
        } else if error == SourceWorkerError::Unavailable
            && super::sharing::answer::affirmed(&headers)
        {
            ApiError::typed(StatusCode::GONE, "session_ended", "Shared playback ended")
        } else {
            SourceStartFailure::from(error).response()
        }
    })?;
    let (payload, guard) = opened.into_parts();
    let guard = std::sync::Arc::new(guard);
    let mut subtitle_complete = None;
    let mut subtitle_absent = false;
    let mut content_range = None;
    let (body, len, etag, mime) = match payload {
        crate::transcode::source_actor::SourceResourcePayload::Playlist(bytes) => {
            validate_sharing_playlist(&input.resource, &bytes).map_err(|_| unavailable())?;
            let len = bytes.len() as u64;
            (
                axum::body::Body::from(bytes),
                len,
                None,
                "application/vnd.apple.mpegurl",
            )
        }
        crate::transcode::source_actor::SourceResourcePayload::SubtitleText(bytes) => {
            if !matches!(
                input.resource.kind(),
                SharingHlsResourceKind::SubtitleSegment { .. }
            ) {
                return Err(unavailable());
            }
            let len = bytes.len() as u64;
            (axum::body::Body::from(bytes), len, None, "text/vtt")
        }
        crate::transcode::source_actor::SourceResourcePayload::CachedSubtitle {
            bytes,
            complete,
            absent,
        } => {
            if input.resource.cached_subtitle_revision().is_none() {
                return Err(unavailable());
            }
            subtitle_complete = Some(complete);
            subtitle_absent = absent;
            let len = bytes.len() as u64;
            (axum::body::Body::from(bytes), len, None, "text/vtt")
        }
        crate::transcode::source_actor::SourceResourcePayload::File(ready) => {
            let mime = match input.resource.kind() {
                SharingHlsResourceKind::ChildInit {
                    role: plurx_core::sharing_resources::SharingHlsRole::Audio,
                } => "audio/mp4",
                SharingHlsResourceKind::ChildSegment {
                    role: plurx_core::sharing_resources::SharingHlsRole::Audio,
                } => "audio/iso.segment",
                SharingHlsResourceKind::Init | SharingHlsResourceKind::ChildInit { .. } => {
                    "video/mp4"
                }
                _ => "video/iso.segment",
            };
            let pins = SourceMediaPins {
                _retained: ready.retained_lease,
                _cache: ready.cache_pin,
                _projection: ready.projection_scratch,
            };
            use plurxd_app::sharing_client::ResourceContentRange;
            content_range = input.range.map(|range| range.resolve(ready.len));
            let len = content_range.map_or(ready.len, ResourceContentRange::length);
            let body = match content_range {
                Some(ResourceContentRange::Unsatisfiable { .. }) => axum::body::Body::empty(),
                _ => {
                    source_file_body(
                        ready.file,
                        std::sync::Arc::clone(&guard),
                        len,
                        input.range.map(|range| range.start),
                        Some(pins),
                        #[cfg(test)]
                        read_gate.map(|gate| gate.0),
                    )
                    .await?
                }
            };
            (body, len, Some(ready.etag), mime)
        }
    };
    let mut response = axum::response::Response::new(body);
    if let Some(range) = content_range {
        *response.status_mut() = range.status();
        response.headers_mut().insert(
            axum::http::header::CONTENT_RANGE,
            range.header().parse().map_err(|_| unavailable())?,
        );
    }
    let known = input.operation.known.as_ref().ok_or_else(invalid)?;
    let echoed = [
        (
            "cinemashare-reference",
            serde_json::to_string(&input.operation.start.reference).map_err(|_| invalid())?,
        ),
        (
            "cinemashare-request-id",
            input.operation.start.request_id.to_string(),
        ),
        (
            "cinemashare-incarnation-id",
            known.incarnation_id.to_string(),
        ),
        ("cinemashare-session-id", known.session_id.to_string()),
        ("cinemashare-control-epoch", known.control_epoch.to_string()),
        ("cinemashare-resource", input.resource.as_str().to_owned()),
        ("content-length", len.to_string()),
        ("content-type", mime.to_owned()),
    ];
    for (key, value) in echoed {
        response
            .headers_mut()
            .insert(key, value.parse().map_err(|_| unavailable())?);
    }
    if let Some(complete) = subtitle_complete {
        response.headers_mut().insert(
            "x-plurx-subtitle-complete",
            axum::http::HeaderValue::from_static(if complete { "true" } else { "false" }),
        );
        response.headers_mut().insert(
            "x-plurx-subtitle-absent",
            axum::http::HeaderValue::from_static(if subtitle_absent { "true" } else { "false" }),
        );
    }
    if let Some(etag) = etag {
        response
            .headers_mut()
            .insert("etag", etag.parse().map_err(|_| unavailable())?);
    }
    response.headers_mut().insert(
        "cache-control",
        axum::http::HeaderValue::from_static("no-store"),
    );
    super::shared_library::attach_source_file_authority(
        &mut response,
        grant,
        &input.operation.start.reference,
    );
    Ok(super::shared_library::guard_source_response(
        state,
        connection.map(|c| c.0),
        hold_source_body(response, guard),
    )
    .await)
}

#[derive(Default)]
struct SourceStartRefusals {
    counts: Mutex<BTreeMap<(&'static str, String), u64>>,
}

impl SourceStartRefusals {
    fn record(&self, response: &axum::response::Response) {
        let status = response.status();
        if !status.is_client_error() && !status.is_server_error() {
            return;
        }
        let stage = response
            .extensions()
            .get::<SourceStartStage>()
            .map_or("peer_guard", |stage| stage.0);
        let code = response
            .extensions()
            .get::<super::error::ApiErrorCode>()
            .map_or_else(
                || status.as_u16().to_string(),
                |code| code.code().to_owned(),
            );
        *self
            .counts
            .lock()
            .expect("Source Start refusal counts")
            .entry((stage, code))
            .or_default() += 1;
    }

    fn prometheus(&self) -> String {
        let mut out = String::from(
            "# HELP plurx_shared_source_start_refusals_total Shared Source Start refusals by stage and response code.\n\
             # TYPE plurx_shared_source_start_refusals_total counter\n",
        );
        for ((stage, code), count) in self
            .counts
            .lock()
            .expect("Source Start refusal counts")
            .iter()
        {
            let _ = writeln!(out, "plurx_shared_source_start_refusals_total{{stage=\"{stage}\",code=\"{code}\"}} {count}");
        }
        out
    }
}

static SOURCE_START_REFUSALS: std::sync::LazyLock<SourceStartRefusals> =
    std::sync::LazyLock::new(SourceStartRefusals::default);

pub(super) fn source_start_refusals_prometheus() -> String {
    SOURCE_START_REFUSALS.prometheus()
}

#[derive(Clone, Copy)]
pub(super) struct SourceStartStage(pub(super) &'static str);

pub(super) async fn observe_source_start(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let is_start = request.method() == axum::http::Method::POST
        && request
            .extensions()
            .get::<axum::extract::MatchedPath>()
            .is_some_and(|path| path.as_str() == forwarding::INGRESS_ROUTE);
    let response = next.run(request).await;
    if is_start {
        SOURCE_START_REFUSALS.record(&response);
    }
    response
}

async fn start(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    headers: SourceHeaders,
    axum::extract::Path((item, file)): axum::extract::Path<(String, String)>,
    connection: Option<axum::Extension<crate::SharingConnectionCancellation>>,
    clock: Option<axum::Extension<SourceStartClock>>,
    body: axum::body::Body,
) -> Result<axum::response::Response, axum::response::Response> {
    let refusal = |stage| {
        move |error: ApiError| {
            let mut response = error.into_response();
            response.extensions_mut().insert(SourceStartStage(stage));
            response
        }
    };
    let clock = clock
        .map(|clock| clock.0)
        .unwrap_or_else(|| SourceStartClock::new(&headers));
    let deadline = clock.work_deadline();
    let bytes = axum::body::to_bytes(body, 128 * 1024)
        .await
        .map_err(|_| invalid())
        .map_err(refusal("parse"))?;
    let input = parse_start_request(&bytes, &item, &file).map_err(refusal("parse"))?;
    let viewer = viewer_hash(&headers).map_err(refusal("authorize"))?;
    let (authenticated_hash, grant) = current_reference(&state, &headers, &input.reference)
        .await
        .map_err(refusal("authorize"))?;
    let target = input.reference.clone();
    receiver_presentation::require_receiver_for_start(&input, &headers)
        .map_err(refusal("receiver_presentation"))?;
    // Bounded by the client's clock; a cleanup it cuts short stays owed.
    let _ = clock
        .answer(state.source_http_starts.settle_owed(&state))
        .await;
    let (entry, new) = state
        .source_http_starts
        .register(grant, &viewer, &input, &authenticated_hash)
        .map_err(|failure| clock.refusal(failure))
        .map_err(refusal("register"))?;
    if new {
        // No await separates insertion and spawning the owned task. Disconnect
        // drops only a waiter; durable/physical work stays owned by this entry.
        let state = std::sync::Arc::new(state.clone());
        entry.start_owned_task(state, headers.clone(), input, deadline);
    }
    let assignment = clock
        .answer(ingress::assigned(
            &state,
            &entry,
            deadline,
            headers.receiver_start_refusal_stage(),
        ))
        .await
        .map_err(refusal("assignment"))?
        .map_err(refusal("assignment"))?;
    let connection = connection
        .ok_or_else(unavailable)
        .map_err(refusal("ingress"))?;
    // A receiver that affirmed it is told the stage its refusal failed at,
    // whether it reached this node directly or through an ingress that
    // carried the affirmation on the forward wire.
    let stage_affirmed = headers.receiver_start_refusal_stage();
    #[cfg(test)]
    state
        .source_http_starts
        .start_registration_pause
        .hold()
        .await;
    if let Err(refused) =
        ingress::register_local(&state, &connection.0, &entry, &assignment, deadline).await
    {
        // An ingress registers its connection before it forwards the Start,
        // and that first registration lets the owned work begin. Work that
        // fails at once seals the ledger before this connection joins it; the
        // viewer is still owed that failure, not the closed ledger.
        let failed = if ingress::custody_sealed(&state, &assignment).await {
            clock
                .answer(entry.failed_start(stage_affirmed, deadline))
                .await
                .map_err(refusal("prepare"))?
        } else {
            None
        };
        return Err(match failed {
            Some(failure) => refusal("prepare")(failure),
            None => refusal("ingress")(refused),
        });
    }
    let owned = clock
        .answer(entry.wait(deadline))
        .await
        .map_err(refusal("prepare"))?
        .map_err(|failure| {
            let stage =
                stage_affirmed.then(|| entry.task.stage.lock().expect("Source start stage").name());
            failure.response_at(stage)
        })
        .map_err(refusal("prepare"))?;
    if owned.actor.is_direct() {
        return direct::published_reply(&state, &headers, &entry, &owned, &target, grant, deadline)
            .await
            .map_err(|failure| failure.answer)
            .map_err(refusal("direct_published"));
    }
    // Wait for the first publication on the viewer's clock alone, then open
    // the response under the owner's: opening reserves a body and is not
    // abandoned midway.
    clock
        .answer(owned.actor.wait_ready(deadline))
        .await.map_err(refusal("wait_ready"))?
        .map_err(|e| {
            tracing::warn!(target: "plurx::sharing", stage = "source_start.wait_ready", error_class = ?e, "Source start refused");
            let stage = stage_affirmed.then(|| owned.actor.startup_failure_stage()).flatten();
            SourceStartFailure::from(e).response_at(stage)
        }).map_err(refusal("wait_ready"))?;
    let (response, guard) = owned
        .actor
        .open_start_response(deadline)
        .await
        .map_err(|refusal| {
            tracing::warn!(target: "plurx::sharing", stage = "source_start.open_response", error_class = ?refusal.error, transient = refusal.is_transient(), "Source start refused");
            if refusal.is_transient() {
                live_refusal_retry()
            } else {
                let stage = stage_affirmed.then(|| owned.actor.startup_failure_stage()).flatten();
                SourceStartFailure::from(refusal.error).response_at(stage)
            }
        }).map_err(refusal("open_response"))?;
    let (_, current_grant) = current_reference(&state, &headers, &target)
        .await
        .map_err(refusal("publish"))?;
    if current_grant != grant {
        return Err(refusal("publish")(unavailable()));
    }
    ingress::publication_allowed(&state, &owned.assignment)
        .await
        .map_err(ApiError::from)
        .map_err(refusal("publish"))?;
    entry
        .observe_published(&owned, &response)
        .map_err(SourceStartFailure::response)
        .map_err(refusal("publish"))?;
    let response = super::shared_library::source_file_json(
        grant,
        &target,
        serde_json::json!({"reference":target,"incarnation_id":owned.assignment.binding().incarnation_id(),"response":response}),
    ).map_err(refusal("publish"))?;
    Ok(hold_start_body(response, guard))
}
/// A peer Start's clock. A receiver that sends the viewer's remaining start
/// (only to a Source advertising `START_BUDGET_FEATURE`) gets the local
/// create's answer rule: an answer by `CreateStartupBudget::deadline`, and a
/// typed `startup_timeout` if the entry is still working then. The clock
/// bounds answers only. The entry's owned work keeps the fixed bound below,
/// which the worker caps with its own `source_start_budget_for_request`.
/// A Start without the header (an older receiver) keeps today's
/// refusals as well.
#[derive(Clone)]
pub(super) struct SourceStartClock {
    budget: Option<crate::media_pool::CreateStartupBudget>,
    fixed: std::time::Instant,
}
impl SourceStartClock {
    pub(super) fn new(headers: &HeaderMap) -> Self {
        Self {
            budget: super::hls::startup_allowance(headers)
                .map(crate::media_pool::CreateStartupBudget::new),
            fixed: std::time::Instant::now() + std::time::Duration::from_secs(305),
        }
    }
    /// Whether the caller sent the viewer's clock.
    pub(super) fn clocked(&self) -> bool {
        self.budget.is_some()
    }
    /// The bound of the entry's owned work, whatever the viewer sent.
    fn work_deadline(&self) -> std::time::Instant {
        self.fixed
    }
    /// Run a pure wait to the viewer's answer deadline; past it, the typed
    /// "not yet" (the owned work is untouched). Without a clock, the wait
    /// runs exactly as it always has.
    pub(super) async fn answer<T>(
        &self,
        wait: impl std::future::Future<Output = T>,
    ) -> Result<T, ApiError> {
        let Some(budget) = &self.budget else {
            return Ok(wait.await);
        };
        tokio::time::timeout_at(budget.deadline, wait)
            .await
            .map_err(|_| {
                super::hls::create_still_starting("The Source is still preparing this stream")
            })
    }
    /// Registration capacity is a full registry: no entry was made, so a
    /// retry later is a fresh, bounded attempt. A receiver that reads typed
    /// retries is told when, as the 429 `Retry-After` every busy peer answer
    /// carries (`PeerError::Busy` at B); B gives its viewer the local
    /// create's `media_session_overloaded`.
    fn refusal(&self, failure: SourceStartFailure) -> ApiError {
        if self.budget.is_some() && failure == SourceStartFailure::Capacity {
            return ApiError::TypedRetry {
                status: StatusCode::TOO_MANY_REQUESTS,
                code: "sharing_start_capacity",
                message: "The Source has no free start slot right now".to_owned(),
                retry_after_seconds: super::hls::MEDIA_SESSION_OVERLOADED_RETRY_AFTER_SECS,
            };
        }
        failure.response()
    }
}
fn hold_start_body(
    response: axum::response::Response,
    guard: crate::transcode::source_actor::SourceResponseGuard,
) -> axum::response::Response {
    hold_source_body(response, std::sync::Arc::new(guard))
}
fn hold_source_body(
    response: axum::response::Response,
    guard: std::sync::Arc<crate::transcode::source_actor::SourceResponseGuard>,
) -> axum::response::Response {
    use futures_util::{FutureExt, StreamExt};
    let (mut parts, body) = response.into_parts();
    parts.extensions.insert(std::sync::Arc::clone(&guard));
    let stream = futures_util::stream::try_unfold(
        (body.into_data_stream(), guard),
        |(mut stream, guard)| async move {
            let next = tokio::select! {biased;
                ()=guard.cancelled()=>return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied,"Source body retired")),
                next=stream.next()=>next,
            };
            // A parked physical read can outlive the first guard check. Poll a
            // fresh held-file/retirement check again before handing DATA out.
            if guard.cancelled().now_or_never().is_some() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Source body retired",
                ));
            }
            match next {
                Some(bytes) => Ok(Some((
                    bytes.map_err(std::io::Error::other)?,
                    (stream, guard),
                ))),
                None => Ok(None),
            }
        },
    );
    let body = axum::body::Body::from_stream(stream);
    axum::response::Response::from_parts(parts, body)
}
fn validate_initial_source_start(session: &CreateSession) -> Result<(), SourceStartFailure> {
    // No Source-safe predecessor/control factory exists yet. In particular a
    // foreign receiver UUID must never enter ordinary Local recovery lookup.
    // Retain the original complete recipe; refuse unsupported intent instead
    // of stripping fields or adapting it into an unrelated Local request.
    if session.previous_session_id.is_some()
        || session.reopen_reason.is_some()
        || session.control_sequence.is_some()
        || session.intent.is_some()
    {
        return Err(SourceStartFailure::Unsupported);
    }
    Ok(())
}
async fn own_start(
    state: std::sync::Arc<crate::state::AppState>,
    headers: SourceHeaders,
    input: SourceStartInput,
    grant: Uuid,
    deadline: std::time::Instant,
    entry: std::sync::Arc<SourceStartEntry>,
) -> Result<SourceStartOwned, SourceStartFailure> {
    use plurx_core::sharing_source_sessions::{
        SourceClaimOutcome, SourceIntentRead, SourceSessionRequest, SourceWriteAuthorityRead,
    };
    let reference = input.reference.clone();
    // Legacy v2 remains byte-for-byte stable. A separate bounded domain
    // proves new-protocol invocation provenance rather than trusting a token
    // that an old client could have injected into a historical v2 body.
    let invocation_fingerprint = ingress::fingerprint(&input);
    let (hash, current_grant) = current_reference(&state, &headers, &reference)
        .await
        .map_err(|_| SourceStartFailure::Unavailable)?;
    if grant != current_grant || std::time::Instant::now() >= deadline {
        return Err(SourceStartFailure::Unavailable);
    }
    let now = crate::state::clock_ms();
    let remaining = deadline
        .saturating_duration_since(std::time::Instant::now())
        .as_millis()
        .min(305000) as i64;
    let planned_incarnation = Uuid::new_v4();
    entry.retain_stage(SourceStartTaskStage::ReadingIntent {
        planned_incarnation,
    });
    let intent = state
        .store
        .prepare_source_session_intent(
            SourceSessionRequest {
                principal: plurx_core::playback_principal::PlaybackPrincipal::sharing(
                    grant,
                    &entry.viewer,
                )
                .map_err(|_| SourceStartFailure::Unavailable)?,
                request_id: input.request_id.to_string(),
                request_fingerprint: invocation_fingerprint.clone(),
                playback_id: input.session.playback_id.clone(),
                incarnation_id: planned_incarnation,
                ingress_registry_boot_id: state.sharing.accepted_drivers.boot_id(),
                now_ms: now,
                claim_expires_at_ms: now + remaining,
                credential_hash: hash,
                item_id: reference.item_id.clone(),
                file_id: reference.file_id.clone(),
                file_revision: reference.revision.clone(),
            },
            &state.sharing.key,
        )
        .await
        .map_err(|_| SourceStartFailure::Unresolved)?;
    let intent = match intent {
        SourceIntentRead::Ready(value) => value,
        SourceIntentRead::Unavailable => return Err(SourceStartFailure::Unavailable),
        SourceIntentRead::Capacity => return Err(SourceStartFailure::Capacity),
    };
    entry.retain_stage(SourceStartTaskStage::IntentReady {
        planned_incarnation,
        _intent: (*intent).clone(),
    });
    // Pure planning precedes owner designation; the claim rechecks the exact
    // catalog file revision atomically. No producer or Source I/O custody is
    // admitted by this preparation. Capture the claim's short-lived member
    // proof afterward so filesystem or Store planning waits cannot age it.
    let source_presentation = if receiver_presentation::range_bound(&input) {
        super::hls::SourceCopyPresentation::BoundedRange
    } else {
        super::hls::SourceCopyPresentation::FullVod
    };
    validate_initial_source_start(&input.session)?;
    // The FEL / RPU / DYN rows go only to a receiver known to decode them,
    // one that affirmed Dolby Vision relay: its own headers say so here, and
    // a recipe whose caps still claim Dolby Vision passed an ingress that
    // withholds those claims from every receiver that did not. An older
    // receiver round-trips the Start through a `StartResponse` that never
    // deserializes the rows, and would refuse it.
    let relays_enhancement = (!headers.arrived_forwarded()
        && receiver_presentation::authenticated_receiver_dolby_vision(&headers))
        || input
            .session
            .caps
            .as_ref()
            .is_some_and(|caps| caps.video.iter().any(|video| !video.dv_profiles.is_empty()));
    let mut prepared = Box::pin(direct::prepare_source_start(
        &state,
        &headers,
        reference.clone(),
        input.session,
        // The ingress already withheld Dolby Vision from this recipe for a
        // receiver that did not affirm relay; a Start taken here with the
        // receiver's own headers can also say so. A forwarded owner cannot
        // tell a withheld recipe from one that never claimed Dolby Vision.
        !headers.arrived_forwarded()
            && !receiver_presentation::authenticated_receiver_dolby_vision(&headers),
        relays_enhancement,
    ))
    .await?;
    // A copy is only ever a bounded presentation, which this Start did not ask
    // for. Refused before the claim, so no durable row is owed a release.
    if source_presentation == super::hls::SourceCopyPresentation::FullVod && prepared.is_hls_copy()
    {
        tracing::warn!(target: "plurx::sharing", stage = "source_start.presentation", "Source copy refused: the receiver asked for no bounded presentation");
        return Err(SourceStartFailure::Unsupported);
    }
    #[cfg(test)]
    state
        .source_http_starts
        .preparation_finished_pause
        .hold()
        .await;
    let members = state
        .cluster
        .source_members()
        .observe()
        .await
        .map_err(|_| SourceStartFailure::Unresolved)?
        .ok_or(SourceStartFailure::Unavailable)?;
    entry.retain_stage(SourceStartTaskStage::Claiming {
        planned_incarnation,
        intent: (*intent).clone(),
    });
    let binding = match state
        .store
        .claim_source_media_session(&intent, &members)
        .await
        .map_err(|_| SourceStartFailure::Unresolved)?
    {
        SourceClaimOutcome::Acquired(binding) => binding,
        // A committed old claim/replay without this retained HTTP owner is an
        // unresolved restart outcome, never evidence of no physical activation.
        // An older claim's row holds the request, so this one wrote nothing.
        // Its End must reach that claim, not wait on this entry.
        SourceClaimOutcome::InFlight(binding) | SourceClaimOutcome::Resolved { binding, .. } => {
            if binding.incarnation_id() != planned_incarnation {
                entry.retain_stage(SourceStartTaskStage::Unclaimed {
                    planned_incarnation,
                });
            }
            return Err(SourceStartFailure::Unresolved);
        }
        // The request already ended under another incarnation (an End settled
        // it before this claim, or this is a late replay). The Store wrote
        // nothing for the planned one, so there is no row to release.
        SourceClaimOutcome::Retired(binding) => {
            if binding.incarnation_id() != planned_incarnation {
                entry.retain_stage(SourceStartTaskStage::Unclaimed {
                    planned_incarnation,
                });
            }
            return Err(SourceStartFailure::Unresolved);
        }
        // Each of these is the Store's own answer for this fresh planned
        // incarnation, and none of them wrote a binding for it. A replayed
        // answer may name another incarnation's row for the same request;
        // that row is not this Start's to release, and the planned
        // incarnation's release could never match it. Retaining the
        // unknown-claim stage would owe a release of a row that does not
        // exist: End could never settle and the entry would hold its
        // registry slot until restart.
        outcome @ (SourceClaimOutcome::Conflict
        | SourceClaimOutcome::Unavailable
        | SourceClaimOutcome::Capacity(_)) => {
            entry.retain_stage(SourceStartTaskStage::Unclaimed {
                planned_incarnation,
            });
            return Err(match outcome {
                SourceClaimOutcome::Conflict => SourceStartFailure::Conflict,
                SourceClaimOutcome::Capacity(_) => SourceStartFailure::Capacity,
                _ => SourceStartFailure::Unavailable,
            });
        }
        SourceClaimOutcome::RetargetUnassigned => {
            // This is an affirmative atomic no-binding result, unlike an
            // error/lost reply. Preserve no ambiguous-claim cleanup obligation.
            entry.retain_stage(SourceStartTaskStage::Registered);
            return Err(SourceStartFailure::RetargetUnassigned);
        }
    };
    entry.retain_stage(SourceStartTaskStage::Acquired(binding.clone()));
    prepared.bind_invocation(&binding, source_presentation)?;
    if prepared.fingerprint() != invocation_fingerprint {
        return Err(SourceStartFailure::Unresolved);
    }
    let members = state
        .cluster
        .source_members()
        .observe()
        .await
        .map_err(|_| SourceStartFailure::Unresolved)?
        .ok_or(SourceStartFailure::Unresolved)?;
    entry.retain_stage(SourceStartTaskStage::Assigning(binding.clone()));
    let assignment = state
        .store
        .assign_source_dispatch(&binding, &state.sharing.key, &members)
        .await
        .map_err(|_| SourceStartFailure::Unresolved)?
        .ok_or(SourceStartFailure::Unresolved)?;
    entry.retain_stage(SourceStartTaskStage::Assigned(assignment.clone()));
    state
        .store
        .initialize_source_ingress_custody(&assignment)
        .await
        .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_start.ledger_initialize", error_class = "store", "Source initial admission refused"); SourceStartFailure::Unresolved })?;
    loop {
        let changed = entry.changed.notified();
        let ledger = state
            .store
            .source_ingress_custody(&assignment)
            .await
            .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_start.ledger_read", error_class = "store", "Source initial admission refused"); SourceStartFailure::Unresolved })?
            .ok_or_else(|| { tracing::warn!(target: "plurx::sharing", stage = "source_start.ledger_absent", error_class = "absent", "Source initial admission refused"); SourceStartFailure::Unresolved })?;
        if ledger.state.is_sealed() {
            tracing::warn!(target: "plurx::sharing", stage = "source_start.ledger_sealed", "Source initial admission refused");
            return Err(SourceStartFailure::Unresolved);
        }
        if let Some(registration) = ledger.state.open().next() {
            let _ = entry.ingress_node.set(registration.node_id.clone());
            break;
        }
        tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), changed)
            .await
            .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_start.ledger_wait", error_class = "deadline", "Source initial admission refused"); SourceStartFailure::Unresolved })?;
    }

    let members = state.cluster.source_members().observe()
        .await
        .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_start.members", error_class = "store", "Source initial admission refused"); SourceStartFailure::Unresolved })?
        .ok_or_else(|| { tracing::warn!(target: "plurx::sharing", stage = "source_start.ingress_members_absent", error_class = "absent", "Source initial admission refused"); SourceStartFailure::Unresolved })?;
    let ingress_permission = state
        .store
        .prepare_source_ingress_admission(
            &assignment,
            state.sharing.accepted_drivers.boot_id(),
            &members,
        )
        .await
        .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_start.ingress_permission", error_class = "store", "Source initial admission refused"); SourceStartFailure::Unresolved })?
        .ok_or_else(|| { tracing::warn!(target: "plurx::sharing", stage = "source_start.ingress_permission_absent", error_class = "absent", "Source initial admission refused"); SourceStartFailure::Unresolved })?;
    entry.retain_stage(SourceStartTaskStage::Activating(assignment.clone()));
    let activation = match state
        .store
        .prepare_source_activation_authority(&assignment, &state.sharing.key, &members)
        .await
        .map_err(|_| { tracing::warn!(target: "plurx::sharing", stage = "source_start.activation_authority", error_class = "store", "Source initial admission refused"); SourceStartFailure::Unresolved })?
    {
        SourceWriteAuthorityRead::Ready(value) => *value,
        SourceWriteAuthorityRead::Unavailable => { tracing::warn!(target: "plurx::sharing", stage = "source_start.activation_authority", error_class = "refused", "Source initial admission refused"); return Err(SourceStartFailure::Unresolved); },
        SourceWriteAuthorityRead::Capacity => { tracing::warn!(target: "plurx::sharing", stage = "source_start.activation_authority", error_class = "capacity", "Source initial admission refused"); return Err(SourceStartFailure::Capacity); },
    };
    entry.retain_stage(SourceStartTaskStage::InvokingFactory(assignment.clone()));
    let actor = match direct::start_prepared_worker(
        std::sync::Arc::clone(&state),
        assignment.clone(),
        activation,
        *ingress_permission,
        prepared,
        deadline,
    )
    .await
    {
        Ok(actor) => actor,
        Err(receipt) => {
            let reason = receipt.reason();
            entry.retain_stage(SourceStartTaskStage::FactoryRefused(receipt));
            #[cfg(test)]
            eprintln!("Source Start diagnostic stage=owner_factory reason={reason:?}");
            return Err(SourceStartFailure::from(reason));
        }
    };
    Ok(SourceStartOwned { actor, assignment })
}

// Read-only current authentication can precede owner insertion. It owns no
// durable or physical obligation and binds a stable grant across rotation.
async fn current_reference<H: AuthenticationHeaders + Send + Sync + ?Sized>(
    state: &crate::state::AppState,
    headers: &H,
    target: &SourcePlaybackTarget,
) -> Result<(String, Uuid), ApiError> {
    use plurx_core::{
        sharing::SharingIdentity, sharing_catalogue_details::CatalogueRevisionKey,
        store::sharing_catalogue_details::SourceDetailsRead,
    };
    let (hash, grant) = super::shared_library::authority(state, headers).await?;
    let removed = || {
        if super::sharing::answer::affirmed(headers.raw_headers()) {
            ApiError::typed(
                StatusCode::GONE,
                "source_changed",
                "Shared title no longer available",
            )
        } else {
            unavailable()
        }
    };
    let witness = state
        .store
        .source_item_file_witness(&hash, grant, target.item_id.clone(), target.file_id.clone())
        .await;
    #[cfg(test)]
    let witness = {
        use std::sync::atomic::Ordering;
        if state.source_http_starts.fail_reference_read.fetch_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |n| n.checked_sub(1),
        ) == Ok(1)
        {
            Err(plurx_core::error::StoreError::Identity(
                "fixture reference read".into(),
            ))
        } else {
            witness
        }
    };
    let witness = match witness.map_err(|_| unavailable())? {
        SourceDetailsRead::Authorized(witness) => witness,
        SourceDetailsRead::Capacity => return Err(unavailable()),
        SourceDetailsRead::Unavailable => return Err(removed()),
    };
    if !witness.matches_source_file(
        target.server_id,
        target.catalogue_epoch,
        &target.library_id,
        &target.item_id,
        &target.file_id,
    ) {
        return Err(removed());
    }
    let envelope = state
        .store
        .source_catalogue_revision_key(target.server_id, target.catalogue_epoch)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    let key = CatalogueRevisionKey::open(
        &state.sharing.key,
        SharingIdentity {
            server_id: target.server_id,
            catalogue_epoch: target.catalogue_epoch,
            created_at_ms: 0,
        },
        &envelope,
    )
    .map_err(|_| unavailable())?;
    if key.file_revision(&witness).map_err(|_| unavailable())? != target.revision {
        return Err(removed());
    }
    Ok((hash, grant))
}
/// A live session's refusal that passes on its own ([`LiveRefusal`]). The
/// receiver reads a 503 with `Retry-After` as the Source being unavailable
/// for now (`PeerError::Unavailable`), so it keeps the session and asks again;
/// a plain 503 would read as the Source refusing it for good.
///
/// [`LiveRefusal`]: crate::transcode::source_actor::LiveRefusal
fn live_refusal_retry() -> ApiError {
    ApiError::TypedRetry {
        status: StatusCode::SERVICE_UNAVAILABLE,
        code: crate::sharing_client::SOURCE_LIVE_RETRY_CODE,
        message: "Shared playback is briefly unavailable".to_owned(),
        retry_after_seconds: 1,
    }
}

fn segment_pending() -> ApiError {
    ApiError::TypedRetry {
        status: StatusCode::SERVICE_UNAVAILABLE,
        code: "segment_pending",
        message: "The segment is being produced".into(),
        retry_after_seconds: 1,
    }
}

#[tokio::test]
async fn shared_admission_store_custody_timeout_and_direct_failures_retry() {
    use super::sharing::answer::project;
    use crate::transcode::source_actor::SourceWorkerError;
    let gate = ingress::RegistrationGate::default();
    let _held = gate
        .acquire(std::time::Instant::now() + std::time::Duration::from_secs(1))
        .await
        .unwrap();
    let timed_out = gate.acquire(std::time::Instant::now()).await.unwrap_err();
    for (site, error) in [
        // current_reference, member reads, registration, ACK repair and the
        // 32-slot custody cap all answer through this exact constructor.
        ("store or custody", unavailable()),
        ("registration deadline", timed_out),
        (
            "direct deadline",
            SourceStartFailure::from(SourceWorkerError::Deadline).response(),
        ),
        (
            "direct stale proof",
            SourceStartFailure::from(SourceWorkerError::Unavailable).response(),
        ),
        (
            "direct body cap",
            SourceStartFailure::from(SourceWorkerError::Capacity).response(),
        ),
        ("unresolved", SourceStartFailure::Unresolved.response()),
        ("vod wait", segment_pending()),
    ] {
        let response = project(error.into_response()).await;
        assert!(
            matches!(
                response.status(),
                StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS
            ),
            "{site}"
        );
        assert_eq!(response.headers()["retry-after"], "1", "{site}");
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["persistence"], "transient", "{site}");
        assert_eq!(value["retry_after_ms"], 1000, "{site}");
        assert_eq!(value["code"] == "segment_pending", site == "vod wait");
    }
}

fn unavailable() -> ApiError {
    ApiError::typed(
        StatusCode::SERVICE_UNAVAILABLE,
        "sharing_playback_authority_unavailable",
        "Shared playback authority is unavailable",
    )
}

fn invalid() -> ApiError {
    ApiError::typed(
        StatusCode::BAD_REQUEST,
        "sharing_invalid_request",
        "Invalid shared start request",
    )
}
fn parse_start_request(bytes: &[u8], item: &str, file: &str) -> Result<SourceStartInput, ApiError> {
    if bytes.is_empty() || bytes.len() > 128 * 1024 {
        return Err(invalid());
    }
    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    let value = super::sharing_decision_decode::bounded_decision_value(&mut decoder)
        .map_err(|_| invalid())?;
    decoder.end().map_err(|_| invalid())?;
    let reference: SourcePlaybackTarget =
        serde_json::from_value(value.get("reference").cloned().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
    super::validate_source_start_request(bytes, &reference).map_err(|_| invalid())?;
    if plurx_core::sharing::SourceId::parse(item).map_err(|_| invalid())? != reference.item_id
        || plurx_core::sharing::SourceId::parse(file).map_err(|_| invalid())? != reference.file_id
    {
        return Err(invalid());
    }
    let session_value = value.get("session").ok_or_else(invalid)?;
    let session: CreateSession =
        serde_json::from_value(session_value.clone()).map_err(|_| invalid())?;
    let typed = serde_json::to_value(&session).map_err(|_| invalid())?;
    if !closed_provided_fields(session_value, &typed) {
        return Err(invalid());
    }
    let request_id = Uuid::parse_str(session.request_id.as_deref().ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    Ok(SourceStartInput {
        reference,
        session,
        request_id,
        canonical_recipe: bytes.to_vec(),
    })
}
// Ordinary CreateSession supports omitted optional fields and explicit numeric
// JSON integers for floating time fields. Close every provided field against
// the actual complete serializer without changing that existing contract.
fn closed_provided_fields(input: &Value, typed: &Value) -> bool {
    match (input, typed) {
        (Value::Object(input), Value::Object(typed)) => input.iter().all(|(name, value)| {
            typed
                .get(name)
                .is_some_and(|field| closed_provided_fields(value, field))
        }),
        (Value::Array(input), Value::Array(typed)) => {
            input.len() == typed.len()
                && input
                    .iter()
                    .zip(typed)
                    .all(|(a, b)| closed_provided_fields(a, b))
        }
        (Value::Number(input), Value::Number(typed)) if typed.is_f64() => {
            input.as_f64() == typed.as_f64()
        }
        _ => input == typed,
    }
}
fn source_credential_hash<H: AuthenticationHeaders + ?Sized>(
    headers: &H,
) -> Result<String, ApiError> {
    if let Some(hash) = headers.authenticated_hash() {
        return Ok(hash.to_owned());
    }
    let credential = super::sharing::credential(headers.raw_headers())?;
    Ok(plurx_core::sharing::secret_hash(
        plurx_core::sharing::SecretDomain::Grant,
        &credential,
    ))
}
pub(in crate::http) fn viewer_hash<H: AuthenticationHeaders + ?Sized>(
    headers: &H,
) -> Result<String, ApiError> {
    if let Some(plurx_core::playback_principal::PlaybackPrincipal::Sharing { viewer_key, .. }) =
        headers.authenticated_principal()
    {
        return Ok(viewer_key.as_str().to_owned());
    }
    let headers = headers.raw_headers();
    let mut values = headers.get_all("cinemashare-viewer").iter();
    let value = values
        .next()
        .and_then(|v| v.to_str().ok())
        .ok_or_else(invalid)?;
    if values.next().is_some()
        || value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid());
    }
    Ok(value.to_owned())
}

// Test diagnostics only: these retained observations never authorize admission
// or infer a durable/physical outcome from an absent registry entry.
#[cfg(test)]
fn fixture_task_diagnostic(entry: &SourceStartEntry) -> Value {
    let observed_at_ms = crate::state::clock_ms();
    let (stage, incarnation, factory_refusal, retained_assignment_freshness) = {
        let stage = entry.task.stage.lock().expect("diagnostic Source stage");
        let name = match &*stage {
            SourceStartTaskStage::Registered => "registered",
            SourceStartTaskStage::ReadingIntent { .. } => "reading_intent",
            SourceStartTaskStage::IntentReady { .. } => "intent_ready",
            SourceStartTaskStage::Claiming { .. } => "claiming",
            SourceStartTaskStage::Unclaimed { .. } => "unclaimed",
            SourceStartTaskStage::Acquired(_) => "acquired",
            SourceStartTaskStage::Assigning(_) => "assigning",
            SourceStartTaskStage::Assigned(_) => "assigned",
            SourceStartTaskStage::Activating(_) => "activating",
            SourceStartTaskStage::InvokingFactory(_) => "invoking_factory",
            SourceStartTaskStage::FactoryRefused(_) => "factory_refused",
        };
        let refusal = match &*stage {
            SourceStartTaskStage::FactoryRefused(receipt) => {
                Some(format!("{:?}", receipt.reason()))
            }
            _ => None,
        };
        let assignment = match &*stage {
            SourceStartTaskStage::Assigned(assignment)
            | SourceStartTaskStage::Activating(assignment)
            | SourceStartTaskStage::InvokingFactory(assignment) => Some(assignment),
            SourceStartTaskStage::FactoryRefused(receipt) => Some(receipt.assignment()),
            _ => None,
        };
        let freshness = assignment.map(|assignment| {
            format!(
                "{:?}",
                assignment.validate_observation_freshness(observed_at_ms)
            )
        });
        (name, stage.incarnation(), refusal, freshness)
    };
    let joined = match &*entry.task.joined.lock().expect("diagnostic Source join") {
        None => "pending",
        Some(SourceStartTaskJoined::Returned) => "returned",
        Some(SourceStartTaskJoined::PanickedOrCancelled) => "panicked_or_cancelled",
    };
    let result = entry
        .result
        .lock()
        .expect("diagnostic Source result")
        .clone();
    let (result, actor_settlement) = match result {
        None => ("pending".to_owned(), None),
        Some(Err(error)) => (format!("{error:?}"), None),
        Some(Ok(owned)) => (
            "ready".to_owned(),
            Some(format!("{:?}", owned.actor.settlement_status())),
        ),
    };
    let cleanup = match &*entry
        .task
        .cleanup
        .lock()
        .expect("diagnostic Source cleanup")
    {
        None => "none",
        Some(SourceUninvokedCleanup::UncertainG0 { .. }) => "uncertain_g0",
        Some(SourceUninvokedCleanup::Unclaimed { .. }) => "unclaimed",
        Some(SourceUninvokedCleanup::G0(_)) => "g0",
        Some(SourceUninvokedCleanup::G1(_)) => "g1",
    };
    serde_json::json!({
        "request_id":entry.identity.request_id,
        "stage":stage,
        "incarnation_id":incarnation,
        "joined":joined,
        "result":result,
        "factory_refusal":factory_refusal,
        "diagnostic_observed_at_ms":observed_at_ms,
        "retained_assignment_freshness_at_diagnostic":retained_assignment_freshness,
        // Claiming retains an opaque intent, not the original members proof.
        // Its absence cannot establish freshness at the earlier claim write.
        "claim_members_observation_retained":false,
        "actor_settlement":actor_settlement,
        "cleanup":cleanup,
        "cleanup_confirmed":entry.task.cleanup_confirmation.lock().expect("diagnostic cleanup confirmation").is_some(),
    })
}
#[cfg(test)]
fn fixture_start_diagnostic(
    state: &crate::state::AppState,
    headers: &HeaderMap,
    bytes: &[u8],
    item: &str,
    file: &str,
) -> Value {
    use sha2::Digest;
    let Ok(input) = parse_start_request(bytes, item, file) else {
        return serde_json::json!({"request":"unparsed","entries":[]});
    };
    let headers: SourceHeaders = headers.clone().into();
    let (Ok(viewer), Ok(hash)) = (viewer_hash(&headers), source_credential_hash(&headers)) else {
        return serde_json::json!({"request_id":input.request_id,"identity":"unparsed","entries":[]});
    };
    let recipe_hash: [u8; 32] = sha2::Sha256::digest(&input.canonical_recipe).into();
    let registry = &state.source_http_starts;
    // Separate, non-coherent diagnostic snapshots: no registry lock remains
    // held while inspecting an entry or its authentication/task observations.
    let active = registry
        .entries
        .lock()
        .expect("diagnostic active Source tasks")
        .iter()
        .map(std::sync::Arc::clone)
        .collect::<Vec<_>>();
    let settled = registry
        .settled
        .lock()
        .expect("diagnostic settled Source tasks")
        .iter()
        .map(std::sync::Arc::clone)
        .collect::<Vec<_>>();
    let matching = active
        .into_iter()
        .map(|entry| ("active", entry))
        .chain(settled.into_iter().map(|entry| ("settled", entry)))
        .filter(|(_, entry)| {
            entry.identity.request_id == input.request_id
                && entry.identity.reference == input.reference
                && entry.identity.recipe_hash == recipe_hash
                && entry.viewer == viewer
                && entry
                    .authenticated_hashes
                    .lock()
                    .expect("diagnostic task authentication")
                    .contains(&hash)
        })
        .take(2)
        .collect::<Vec<_>>();
    let entries = matching.into_iter().map(|(registry, entry)| {
        serde_json::json!({"registry":registry,"task":fixture_task_diagnostic(&entry)})
    }).collect::<Vec<_>>();
    serde_json::json!({"request_id":input.request_id,"entries":entries})
}
#[cfg(test)]
async fn fixture_start(
    axum::extract::State(state): axum::extract::State<crate::state::AppState>,
    headers: HeaderMap,
    axum::extract::Path((item, file)): axum::extract::Path<(String, String)>,
    body: axum::body::Body,
) -> Result<axum::response::Response, ApiError> {
    let started = std::time::Instant::now();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("actual Source fixture listener");
    let address = listener
        .local_addr()
        .expect("actual Source fixture address");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(crate::serve_http(
        listener,
        super::sharing::peer_router(state.clone()),
        async move {
            let _ = stopped.await;
        },
        crate::HTTP_TIMEOUTS,
    ));
    let request_bytes = axum::body::to_bytes(body, 128 * 1024)
        .await
        .map_err(|_| invalid())?;
    let url = format!("http://{address}/sharing/v1/items/{item}/files/{file}/sessions");
    let response = tests::actual_resource_request(
        address,
        false,
        &url,
        headers.clone(),
        request_bytes.to_vec(),
    )
    .await;
    let _ = stop.send(());
    server
        .await
        .expect("actual fixture accept owner joined")
        .expect("actual fixture server drain");
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 128 * 1024)
        .await
        .map_err(|_| invalid())?;
    eprintln!(
        "Source fixture Start failure: status={status} elapsed_ms={} body={} retained={}",
        started.elapsed().as_millis(),
        String::from_utf8_lossy(&bytes),
        fixture_start_diagnostic(&state, &headers, &request_bytes, &item, &file),
    );
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let code = [
        "sharing_start_conflict",
        "sharing_start_relocate_unassigned",
        "sharing_start_capacity",
        "sharing_start_unsupported",
        SHARING_START_DOLBY_VISION_UNSUPPORTED,
        "sharing_start_unresolved",
        "sharing_start_unavailable",
        "sharing_start_deadline",
        "sharing_invalid_request",
        "sharing_playback_authority_unavailable",
        "sharing_body_authority_unavailable",
    ]
    .into_iter()
    .find(|code| Some(*code) == value.get("code").and_then(Value::as_str))
    .unwrap_or("sharing_source_fixture_refusal");
    Err(ApiError::typed(
        status,
        code,
        value
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Source refused actual fixture HTTP request"),
    ))
}
#[cfg(test)]
pub(super) struct SourceFixtureMembershipOwner(Option<tokio::task::JoinHandle<()>>);
#[cfg(test)]
impl SourceFixtureMembershipOwner {
    pub(super) fn start(membership: plurx_core::cluster::membership::MembershipManager) -> Self {
        Self(Some(tokio::spawn(membership.heartbeat_loop())))
    }
    pub(super) fn start_replication(
        replication: plurx_core::cluster::migration::status::ReplicationMonitor,
    ) -> Self {
        // Main owns this sampler alongside heartbeat. Peer placement requires
        // its actual local/quorum watermark, not heartbeat rows alone.
        Self(Some(tokio::spawn(
            replication.passive_metrics_loop(std::future::pending()),
        )))
    }
    /// The heartbeat of a member that peers must keep routing to. A beat
    /// sampled while the node is catching up publishes it as not ready, and
    /// placement leaves it out until the next one, so a runner that stalls for
    /// a second would refuse a request that is not about placement. This one
    /// beats at the daemon's interval, but only while the node is ready.
    pub(super) fn start_placed(member: SourceFixturePlacedMember) -> Self {
        Self(Some(tokio::spawn(async move {
            loop {
                member.beat().await;
                tokio::time::sleep(plurx_core::cluster::timing::membership::HEARTBEAT_INTERVAL)
                    .await;
            }
        })))
    }
    pub(super) async fn finish(&mut self) {
        let Some(mut task) = self.0.take() else {
            return;
        };
        task.abort();
        let stopped = tokio::time::timeout(std::time::Duration::from_secs(15), &mut task)
            .await
            .expect("finite production membership owner join");
        assert!(stopped.is_err_and(|error| error.is_cancelled()));
    }
}
#[cfg(test)]
impl Drop for SourceFixtureMembershipOwner {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.abort();
        }
    }
}
/// Publishes real heartbeats of a member, repeating one that a stall or an
/// entry still applying made it publish as not ready.
#[cfg(test)]
#[derive(Clone)]
pub(super) struct SourceFixturePlacedMember {
    membership: plurx_core::cluster::membership::MembershipManager,
    replication: plurx_core::cluster::migration::status::ReplicationMonitor,
    client: hiqlite::Client,
    node_id: String,
}
#[cfg(test)]
impl SourceFixturePlacedMember {
    pub(super) async fn beat(&self) {
        use plurx_core::cluster::timing::membership::HEARTBEAT_INTERVAL;
        let mut started = std::time::Instant::now();
        loop {
            // A young watermark leaves most of its one-second lease for the
            // heartbeat to sample it in. Its age counts from the request, so a
            // runner whose quorum answers are slow never has one that young:
            // the longer the wait, the older the one that will do.
            let waited = started.elapsed();
            let passive = self.replication.metrics_handle().snapshot();
            let ready = passive.watermark_valid
                && passive
                    .watermark_age_millis
                    .is_some_and(|age| u128::from(age) <= waited.as_millis().max(100))
                && passive
                    .watermark
                    .and_then(|sample| sample.apply_lag_entries)
                    == Some(0);
            // Never silent for long: a member that stays unready beats too, as
            // the daemon does, well inside the window its peers allow it.
            if !ready && waited < HEARTBEAT_INTERVAL {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                continue;
            }
            // Always commits, and in order with every other heartbeat. Like the
            // daemon's, one that fails is simply followed by another.
            if self
                .membership
                .publish_ingress_custody_boot()
                .await
                .is_err()
            {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            }
            let rows = self
                .client
                .query_consistent(
                    "SELECT CAST(COUNT(*) AS TEXT) AS payload FROM cluster_node_progress WHERE node_id=$1 AND bounded_read_ready=1",
                    hiqlite::params!(self.node_id.as_str()),
                )
                .await;
            let ready = rows.is_ok_and(|mut rows| {
                let ready: String = rows.remove(0).get("payload");
                ready == "1"
            });
            if ready {
                return;
            }
            started = std::time::Instant::now();
        }
    }
}
#[cfg(test)]
pub(crate) struct RealSourceStartFixture {
    pub state: std::sync::Arc<crate::state::AppState>,
    pub reference: SourcePlaybackTarget,
    pub headers: HeaderMap,
    pub request: Vec<u8>,
    pub grant: Uuid,
    invitation: SourceFixtureInvitation,
    selected: plurx_core::cluster::migration::SelectedStore,
    startup_clock: Option<std::sync::Arc<crate::StartupObservationHttp>>,
    membership_owner: SourceFixtureMembershipOwner,
    replication_owner: SourceFixtureMembershipOwner,
    _directory: tempfile::TempDir,
    _fixture_body_budget: tokio::sync::OwnedSemaphorePermit,
}
#[cfg(test)]
impl RealSourceStartFixture {
    /// The receiver's affirmation header lines, for a hand-written request.
    pub(crate) fn receiver_lines(&self) -> String {
        self.headers
            .iter()
            .filter(|(name, _)| {
                !matches!(
                    name.as_str(),
                    "authorization" | "cinemashare-viewer" | "content-type"
                )
            })
            .map(|(name, value)| {
                format!(
                    "{name}: {}\r\n",
                    value.to_str().expect("fixture header text")
                )
            })
            .collect()
    }
    /// `bytes` as the ingress reads them from this fixture's receiver, which
    /// is the recipe the Source registers the Start under.
    pub(crate) fn received(&self, bytes: &[u8]) -> Vec<u8> {
        let headers: SourceHeaders = self.headers.clone().into();
        receiver_presentation::normalize_wire_for_receiver(
            bytes,
            receiver_presentation::authenticated_receiver_ready(&headers),
            receiver_presentation::authenticated_receiver_dolby_vision(&self.headers),
            receiver_presentation::authenticated_receiver_processed_upgrade(&self.headers),
            receiver_presentation::authenticated_receiver_split(&self.headers),
        )
        .expect("the ingress reads the fixture recipe")
    }
    /// Diagnostic count of Source media sessions still holding a slot. Row
    /// presence is not physical evidence; the B End receipt is.
    pub(crate) async fn active_source_sessions(&self) -> i64 {
        let client = self
            .selected
            .local_client()
            .expect("actual Source selected voter client");
        let rows = client
            .query_consistent(
                "SELECT CAST(COUNT(*) AS TEXT) AS payload FROM media_sessions WHERE state=$1",
                hiqlite::params!("active"),
            )
            .await
            .expect("actual Source read-only session count");
        assert_eq!(rows.len(), 1);
        let mut rows = rows;
        let count: String = rows[0].get("payload");
        count.parse().expect("decimal count")
    }
}
#[cfg(test)]
struct SourceFixtureInvitation {
    identity: plurx_core::sharing::SharingIdentity,
    id: Uuid,
    secret: plurx_core::secrets::Secret,
    expires_at_ms: i64,
}
#[cfg(test)]
impl RealSourceStartFixture {
    /// Encode the actual invitation that produced this grant with the caller's
    /// real runtime TLS endpoint. This grants no alternate approval or readiness.
    pub fn invitation_for(
        &self,
        endpoint: plurx_core::sharing::Endpoint,
    ) -> Result<plurx_core::sharing::Invitation, plurx_core::error::StoreError> {
        endpoint.validate()?;
        Ok(plurx_core::sharing::Invitation {
            identity: self.invitation.identity.clone(),
            name: self.state.server_name.clone(),
            endpoints: vec![endpoint],
            id: self.invitation.id,
            secret: plurx_core::secrets::Secret::from_cleartext(self.invitation.secret.expose()),
            expires_at_ms: self.invitation.expires_at_ms,
        })
    }
    /// Stops the roster heartbeat for a test that asserts nothing else writes.
    /// Sharing refuses a member silent for `PROTOCOL_CHANGE_ABSENCE_WINDOW_MS`,
    /// and placement one silent for `NODE_REACHABLE_WINDOW_MS`, so a test that
    /// serves a shared session leaves it running, as the daemon does.
    pub(crate) async fn pause_membership_heartbeat(&mut self) {
        self.membership_owner.finish().await;
        // The stopped loop may have left a proposal in flight. This write
        // follows it, so nothing is still to be appended.
        self.state
            .cluster
            .test_membership()
            .publish_ingress_custody_boot()
            .await
            .expect("the last heartbeat");
    }
    /// From here on this member's heartbeats keep it placed for its peers.
    pub(super) async fn keep_placed(&mut self) -> SourceFixturePlacedMember {
        self.membership_owner.finish().await;
        let member = SourceFixturePlacedMember {
            membership: self.state.cluster.test_membership().clone(),
            replication: self.state.cluster.test_replication().clone(),
            client: self
                .selected
                .local_client()
                .expect("actual Source selected voter client"),
            node_id: self.state.node_id.clone(),
        };
        member.beat().await;
        self.membership_owner = SourceFixtureMembershipOwner::start_placed(member.clone());
        member
    }
    /// The State a restarted owner process builds over this fixture's store
    /// and node: an empty Source registry and a new accepted-driver registry
    /// boot, published to membership as the restart publishes it.
    pub(crate) async fn restarted_state(&self) -> std::sync::Arc<crate::state::AppState> {
        let mut state = std::sync::Arc::new(super::tests::test_state_with_store(
            std::sync::Arc::clone(&self.selected.store),
            self.selected.identity.node_id.clone(),
        ));
        let restarted = std::sync::Arc::get_mut(&mut state).expect("sole restarted State");
        restarted.applied = self.selected.applied_view();
        restarted.replace_membership(self.selected.membership_manager());
        restarted.clock_observer =
            crate::clock_offset::ClockObserver::new(restarted.cluster.operations().clock());
        restarted.node_id = self.selected.identity.node_id.clone();
        restarted.catalogue = self.selected.catalogue_reader();
        restarted.replace_replication(self.selected.replication_monitor());
        restarted.media_sessions = crate::media_sessions::MediaSessionCoordinator::new(
            restarted.cluster.test_membership().clone(),
            std::sync::Arc::clone(&restarted.store),
        );
        restarted.sharing = std::sync::Arc::new(crate::sharing::SharingManager::new(
            std::sync::Arc::clone(&self.selected.credential_key),
            self._directory.path().join("database"),
            plurx_core::config::Config::default().sharing,
        ));
        assert_ne!(
            restarted.sharing.accepted_drivers.boot_id(),
            self.state.sharing.accepted_drivers.boot_id()
        );
        let membership = restarted.cluster.test_membership();
        membership.set_ingress_custody_boot(Some(restarted.sharing.accepted_drivers.boot_id()));
        membership
            .publish_ingress_custody_boot()
            .await
            .expect("restarted registry boot publication");
        membership.heartbeat().await.expect("restarted roster");
        state
    }
    /// The last entry of the voter's replicated log. Every replicated write
    /// appends one, whatever table it touches.
    pub(crate) async fn replicated_log_index(&self) -> u64 {
        self.selected
            .local_client()
            .expect("actual Source selected voter client")
            .metrics_db()
            .await
            .expect("actual Source voter metrics")
            .last_log_index
            .expect("the fixture has written")
    }
    /// Source bindings still holding a grant's occupancy.
    pub(crate) async fn held_source_bindings(&self) -> i64 {
        let client = self
            .selected
            .local_client()
            .expect("actual Source selected voter client");
        let mut rows = client
            .query_consistent(
                "SELECT CAST(COUNT(*) AS TEXT) AS payload FROM sharing_source_session_bindings WHERE reservation_state=$1",
                hiqlite::params!("held"),
            )
            .await
            .expect("actual Source read-only binding count");
        assert_eq!(rows.len(), 1);
        let count: String = rows.remove(0).get("payload");
        count.parse().expect("decimal count")
    }
    pub async fn shutdown(self) {
        drop(self.shutdown_retaining_fixture_budget().await);
    }
    pub(crate) async fn shutdown_retaining_fixture_budget(
        mut self,
    ) -> tokio::sync::OwnedSemaphorePermit {
        self.membership_owner.finish().await;
        self.replication_owner.finish().await;
        if let Some(clock) = &self.startup_clock {
            clock.stop_and_drain().await;
        }
        self.selected
            .shutdown()
            .await
            .expect("actual voter shutdown");
        self._fixture_body_budget
    }
}
/// PGS display sets from the fuzz corpus's real `mkpgs` capture, retimed to
/// show one bitmap from `start_ms` to `end_ms`.
#[cfg(test)]
fn source_fixture_pgs(start_ms: u32, end_ms: u32) -> Vec<u8> {
    let fixture = include_bytes!("../../../../fuzz/corpus/inspect_sup/mkpgs-1920x1080.sup");
    let mut sup = Vec::new();
    let mut cursor = 0;
    while cursor + 13 <= fixture.len() {
        assert_eq!(&fixture[cursor..cursor + 2], b"PG");
        let pts = u32::from_be_bytes(fixture[cursor + 2..cursor + 6].try_into().expect("PTS"));
        let len = usize::from(u16::from_be_bytes(
            fixture[cursor + 11..cursor + 13]
                .try_into()
                .expect("PGS length"),
        )) + 13;
        if pts == 90_000 || pts == 630_000 {
            let mut segment = fixture[cursor..cursor + len].to_vec();
            let at = if pts == 90_000 { start_ms } else { end_ms };
            segment[2..6].copy_from_slice(&(at * 90).to_be_bytes());
            sup.extend(segment);
        }
        cursor += len;
    }
    sup
}
#[cfg(test)]
pub(crate) fn real_source_start_fixture(
) -> std::pin::Pin<Box<dyn std::future::Future<Output = RealSourceStartFixture> + Send>> {
    real_source_start_fixture_with(SourceFixtureMode::RangeCopy, None)
}
#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum SourceFixtureMode {
    Encoded,
    SplitEncoded,
    NativeEncoded,
    /// The Encoded fixture's MP4 started as direct play.
    Direct,
    /// A Matroska with one embedded SubRip track, started as a copy that
    /// burns it (a burn always encodes).
    BurnText,
    /// A Matroska with one embedded PGS track, started as a 144-row encode
    /// that burns it.
    BurnBitmap,
    /// A PQ-tagged HEVC Main10 source started by an SDR-only player: the
    /// Source tone-maps.
    Hdr10Sdr,
    /// A 1080p PQ-tagged HEVC Main10 source started by a player that presents
    /// PQ on HEVC Main10 and asks HDR10, on a node with the HDR10 passthrough
    /// proof: the Source encodes Main10 PQ.
    Hdr10,
    /// The committed Profile 5 control (`strict_p5_fresh.mp4`, real P5 RPUs,
    /// no compatible base) started as an encode by an SDR-only player on a
    /// node with the boot-proved RPU renderer: the Source runs the per-source
    /// pixel proof as its own work and tone-maps through the RPU renderer.
    DolbyVisionProfile5Encoded,
    /// A Dolby Vision Profile 8.1 source (see [`dolby_vision_fixture_source`])
    /// started as a copy by a player that enumerates Profile 8: preserved.
    DolbyVisionPreserved,
    /// A Dolby Vision Profile 7 source with an HDR10 base started as a copy
    /// by a player that enumerates 8 but not 7: converted to 8.1.
    DolbyVisionConverted,
    /// The PQ-tagged HEVC Main10 source with two embedded SubRip tracks,
    /// started as a copy with native subtitles by an HDR10 player.
    NativeHdr10Copy,
    /// A Dolby Vision Profile 8.1 source started as a 144-row encode by an
    /// SDR player: the Source encodes the compatible base and tone-maps it.
    DolbyVisionCompatibleEncoded,
    /// The Profile 8.1 source asked as Dolby Vision by a Dolby Vision player
    /// through a receiver that does not affirm Dolby Vision relay: the Source
    /// plans the HDR10 base.
    DolbyVisionUnaffirmed,
    /// The Profile 8.1 source started as a copy by an HDR10 player with no
    /// Dolby Vision decoder (every shipped client's shared path): the base
    /// strip, on a node whose FFmpeg has `dovi_rpu`.
    DolbyVisionStripped,
    /// The production web shape: a BT.709-tagged H.264 High source whose row
    /// carries the scan's profile, started through a receiver that affirms
    /// bounded ranges, so the Source runs its growing copy owner.
    RangeCopy,
    RangeSilentViewer,
    RangeSplitCopy,
    /// [`Self::RangeCopy`] in Matroska with two embedded SubRip tracks,
    /// started with native subtitles and the first track selected.
    RangeNativeCopy,
    /// [`Self::RangeCopy`] as a scanned remux carries it: Matroska with an
    /// E-AC-3 5.1 track, started with that track by caps that decode it, so
    /// it passes through.
    RangeAudioCopy,
    /// A scanned Dolby Vision Profile 7 remux through a range-affirming
    /// receiver: Matroska with the Profile 7 source of
    /// [`Self::DolbyVisionConverted`] and a TrueHD 5.1 track, converted to
    /// Profile 8.1 by the growing copy owner.
    RangeDolbyVisionConverted,
    /// [`Self::RangeDolbyVisionConverted`] whose scan records a 3840x2160
    /// remux, as M6 file 6751's does. For preparation only: the generated
    /// source itself stays small, so no copy of it is started.
    RangeDolbyVisionScanned4k,
    /// File 3122's shape through the web player: Matroska H.264 SDR with an
    /// E-AC-3 5.1 track and two SubRip tracks (the first "English (SDH)"),
    /// started by Chrome's caps document and audio sinks with `aac` asked and
    /// native subtitles on the first track.
    RangeWebNativeAudioCopy,
}

#[cfg(test)]
impl SourceFixtureMode {
    /// Direct play and encoded recipes run through resource custody.
    fn needs_custody(self) -> bool {
        matches!(self, Self::Direct) || self.encoded()
    }

    /// The modes whose Start copies its video: the Source's growing copy
    /// owner, through a receiver that affirms bounded ranges.
    pub(crate) fn copies(self) -> bool {
        !self.encoded() && !matches!(self, Self::Direct)
    }

    /// The modes whose Start resolves an encoded recipe.
    fn encoded(self) -> bool {
        matches!(
            self,
            Self::Encoded
                | Self::SplitEncoded
                | Self::NativeEncoded
                | Self::BurnText
                | Self::BurnBitmap
                | Self::Hdr10Sdr
                | Self::Hdr10
                | Self::DolbyVisionProfile5Encoded
                | Self::DolbyVisionCompatibleEncoded
        )
    }
}

/// A Dolby Vision HEVC Main10 MP4 built from the fixture's generated PQ
/// source: the real Profile 7 RPU from `plurx_core::testfixtures` appended to
/// every sample (rewritten to Profile 8.1 for `profile == 8`) under a
/// configuration record for `profile` and `compatibility`, then remuxed to an
/// ordinary MP4 so the scan and the Source read it like any library file.
///
/// No fixture encoder writes Dolby Vision, so this is the closest honest
/// source; the delivered init and samples are inspected by the tests that
/// use it, which is what makes it evidence of the wiring, not of a disc's
/// picture.
#[cfg(test)]
fn dolby_vision_fixture_source(
    hdr10: &std::path::Path,
    target: &std::path::Path,
    profile: u8,
    compatibility: u8,
) {
    use plurx_core::fmp4::{self, FragmentReader, Unit};
    // Built with the FFmpeg under test. FFmpeg 8 reads back and remuxes the
    // record inserted here once the base is really PQ-tagged (see the base's
    // probe in `build_real_source_start_fixture`); an untagged base was what
    // made its muxer drop the record.
    let fixture_ffmpeg = crate::ffmpeg::ffmpeg_bin();
    let mut fragmented = std::process::Command::new(&fixture_ffmpeg);
    fragmented
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(hdr10)
        .args([
            "-map",
            "0:v:0",
            "-an",
            "-sn",
            "-c:v",
            "copy",
            "-tag:v",
            "hvc1",
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof+delay_moov",
            "-f",
            "mp4",
            "pipe:1",
        ]);
    let feed = plurx_core::testfixtures::with_dolby_vision_rpus(&plurx_core::testfixtures::run(
        &mut fragmented,
    ));
    let mut reader = FragmentReader::new();
    reader.push(&feed);
    let Some(Unit::Init(mut init)) = reader.next_unit().expect("Dolby Vision fixture init") else {
        panic!("the fixture stream begins with an init");
    };
    let video = init.video().expect("fixture video track");
    let (video_id, nal_length_size) = (video.id, video.nal_length_size);
    let record = fmp4::DolbyVisionRecord::new(profile, 6, false, true, true, compatibility)
        .expect("fixture Dolby Vision record");
    fmp4::set_dolby_vision_record(&mut init, &record).expect("write fixture Dolby Vision record");
    let mut bytes = init.bytes.clone();
    while let Some(unit) = reader.next_unit().expect("fixture media") {
        if let Unit::Fragment(mut fragment) = unit {
            if profile == 8 {
                fmp4::rewrite_video_samples(&mut fragment, &init.tracks, video_id, |sample| {
                    let mut converted = Vec::new();
                    plurx_core::transcode::dvconvert::convert_length_prefixed(
                        sample,
                        nal_length_size,
                        None,
                        &mut converted,
                    )
                    .expect("Profile 8.1 fixture RPUs");
                    Ok(converted)
                })
                .expect("rewrite fixture samples");
            }
            bytes.extend_from_slice(&fragment.bytes);
        }
    }
    let staged = target.with_extension("dv-fragmented.mp4");
    std::fs::write(&staged, bytes).expect("stage the Dolby Vision fixture");
    let mut remux = std::process::Command::new(&fixture_ffmpeg);
    remux
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(&staged)
        .args([
            "-map",
            "0:v:0",
            "-c:v",
            "copy",
            "-tag:v",
            "hvc1",
            "-strict",
            "unofficial",
            "-y",
        ])
        .arg(target);
    plurx_core::testfixtures::run(&mut remux);
    std::fs::remove_file(staged).expect("staged fixture removed");
}
#[cfg(test)]
pub(crate) fn real_source_start_fixture_with(
    mode: SourceFixtureMode,
    recipient_server_id: Option<Uuid>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = RealSourceStartFixture> + Send>> {
    Box::pin(async move {
        let fixture_body_budget =
            crate::transcode::TranscodeManager::source_fixture_body_budget().await;
        // Keep this forwarding fixture frame small without changing the
        // original current-thread Direct test's scheduling or runtime.
        Box::pin(build_real_source_start_fixture(
            mode,
            recipient_server_id,
            None,
            fixture_body_budget,
        ))
        .await
    })
}
#[cfg(test)]
pub(crate) fn real_source_start_fixture_with_budget(
    mode: SourceFixtureMode,
    recipient_server_id: Option<Uuid>,
    fixture_body_budget: tokio::sync::OwnedSemaphorePermit,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = RealSourceStartFixture> + Send>> {
    Box::pin(build_real_source_start_fixture(
        mode,
        recipient_server_id,
        None,
        fixture_body_budget,
    ))
}
#[cfg(test)]
pub(crate) fn real_source_start_fixture_with_custody(
    mode: SourceFixtureMode,
    recipient_server_id: Option<Uuid>,
    fixture_body_budget: tokio::sync::OwnedSemaphorePermit,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = RealSourceStartFixture> + Send>> {
    Box::pin(build_real_source_start_fixture_with_custody(
        mode,
        recipient_server_id,
        None,
        fixture_body_budget,
        true,
    ))
}
#[cfg(test)]
fn real_source_start_fixture_at(
    mode: SourceFixtureMode,
    listener: tokio::net::TcpListener,
    fixture_body_budget: tokio::sync::OwnedSemaphorePermit,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = RealSourceStartFixture> + Send>> {
    Box::pin(build_real_source_start_fixture(
        mode,
        None,
        Some(listener),
        fixture_body_budget,
    ))
}
#[cfg(test)]
pub(crate) use crate::vodserve::source_store::source_http_fixture_store;

#[cfg(test)]
async fn build_real_source_start_fixture(
    mode: SourceFixtureMode,
    recipient_server_id: Option<Uuid>,
    advertised_http: Option<tokio::net::TcpListener>,
    fixture_body_budget: tokio::sync::OwnedSemaphorePermit,
) -> RealSourceStartFixture {
    let custody = mode.needs_custody();
    build_real_source_start_fixture_with_custody(
        mode,
        recipient_server_id,
        advertised_http,
        fixture_body_budget,
        custody,
    )
    .await
}

/// `custody` opens authoritative resource custody before serving, as the
/// daemon does. A fixture whose session later reopens into an encoded recipe
/// needs it even when its first Start is a copy.
#[cfg(test)]
async fn build_real_source_start_fixture_with_custody(
    mode: SourceFixtureMode,
    recipient_server_id: Option<Uuid>,
    advertised_http: Option<tokio::net::TcpListener>,
    fixture_body_budget: tokio::sync::OwnedSemaphorePermit,
    custody: bool,
) -> RealSourceStartFixture {
    // Every refusal names its step in a warning; a fixture test that fails
    // must show them, or a refusal under load is a code with no cause.
    let _ = tracing_subscriber::fmt()
        .with_test_writer()
        .with_env_filter("warn,hiqlite=error")
        .try_init();
    use plurx_core::{
        config::Config,
        domain::{ItemKind, LibraryKind, NewItem, NewLibrary},
        sharing::{new_secret, secret_hash, InvitationRecord, SecretDomain, ShareClaim, SourceId},
        sharing_catalogue_details::CatalogueRevisionKey,
        store::{keys, sharing_catalogue_details::SourceDetailsRead},
    };
    use std::sync::Arc;
    eprintln!("real Source HTTP fixture: entered original fixture body");
    let directory = crate::test_tempdir().expect("real Source fixture");
    let mut config = Config::default();
    config.storage.data_dir = directory.path().join("database");
    if let Some(listener) = advertised_http.as_ref() {
        let address = listener
            .local_addr()
            .expect("reserved HTTP observation address");
        config.server.bind = address;
        config.cluster.artwork_url = format!("http://{address}");
    }
    let raft = std::net::TcpListener::bind("127.0.0.1:0").expect("owned Raft listener");
    let api = std::net::TcpListener::bind("127.0.0.1:0").expect("owned API listener");
    config.cluster.raft_bind = raft.local_addr().expect("Raft address");
    config.cluster.api_bind = api.local_addr().expect("API address");
    config.cluster.advertise_host = "localhost".into();
    // Keep the bound sockets: the voter serves on them, so no other socket
    // can take either port before it starts.
    config.cluster.listeners = plurx_core::config::ClusterListeners::owned(raft, api);
    crate::canonicalize_storage_roots(&mut config)
        .expect("production non-destructive storage preflight before Store ownership");
    let startup_clock = advertised_http.map(|listener| {
        Arc::new(
            crate::StartupObservationHttp::from_listener(listener)
                .expect("owned HTTP observation listener"),
        )
    });
    eprintln!("real Source HTTP fixture: before original Store selector");
    let mut selected = source_http_fixture_store(config.clone(), startup_clock.clone())
        .await
        .expect("actual one voter");
    eprintln!("real Source HTTP fixture: original Store selector returned");
    selected
        .store
        .put_setting(keys::SHARING_ENABLED, "true")
        .await
        .expect("saved choice");
    // Run the real pre-serving factory before constructing State/listeners.
    // No manual candidate DDL or synthetic capability rows admit this fixture.
    eprintln!("real Source HTTP fixture: before original Source schema factory");
    assert!(Box::pin(selected.prepare_source_schema_before_serving())
        .await
        .expect("actual startup factory"));
    eprintln!("real Source HTTP fixture: original Source schema factory returned");
    // The daemon opens custody before it serves; on Linux a direct play and
    // an encoded Source recipe both run through it.
    #[cfg(not(target_os = "linux"))]
    let _ = custody;
    #[cfg(target_os = "linux")]
    let direct_runtime = if custody {
        eprintln!("real Source HTTP fixture: before original custody startup");
        Some(
            crate::resource_runtime::open_cluster_fixture_before_cleanup(&mut selected, &config)
                .await
                .expect("production direct custody startup")
                .expect("Linux direct custody runtime"),
        )
    } else {
        None
    };
    eprintln!("real Source HTTP fixture: original custody startup returned or not selected");
    let client = selected.local_client().expect("local voter client");
    let mut state = Arc::new(super::tests::test_state_with_store(
        Arc::clone(&selected.store),
        selected.identity.node_id.clone(),
    ));
    let state_mut = Arc::get_mut(&mut state).expect("sole initial State");
    state_mut.replace_membership(selected.membership_manager());
    #[cfg(target_os = "linux")]
    if let Some(runtime) = direct_runtime {
        state_mut.resource_runtime = Some(runtime);
    }
    state_mut.clock_observer = if let Some(clock) = &startup_clock {
        clock
            .observer()
            .await
            .expect("actual startup clock observer")
    } else {
        crate::clock_offset::ClockObserver::new(state_mut.cluster.operations().clock())
    };
    state_mut.node_id = selected.identity.node_id.clone();
    state_mut.catalogue = selected.catalogue_reader();
    state_mut.replace_replication(selected.replication_monitor());
    state_mut.media_sessions = crate::media_sessions::MediaSessionCoordinator::new(
        state_mut.cluster.test_membership().clone(),
        Arc::clone(&state_mut.store),
    );
    state_mut.sharing = Arc::new(crate::sharing::SharingManager::new(
        Arc::clone(&selected.credential_key),
        config.storage.data_dir.clone(),
        config.sharing.clone(),
    ));
    state_mut.node_id = selected.identity.node_id.clone();
    state_mut
        .cluster
        .test_membership()
        .set_ingress_custody_boot(Some(state_mut.sharing.accepted_drivers.boot_id()));
    state_mut
        .cluster
        .test_membership()
        .publish_ingress_custody_boot()
        .await
        .expect("actual registry boot publication before admission");

    let replication_owner =
        SourceFixtureMembershipOwner::start_replication(state.cluster.test_replication().clone());
    let membership_owner =
        SourceFixtureMembershipOwner::start(state.cluster.test_membership().clone());
    let store = Arc::clone(&state.store);
    store
        .put_setting(keys::SW_POOL_THREADS, "4")
        .await
        .expect("actual software budget");
    let identity = store
        .sharing_identity(crate::state::clock_ms())
        .await
        .expect("identity");
    let library = store
        .create_library(&NewLibrary {
            name: "Actual HTTP Source".into(),
            kind: LibraryKind::Movies,
            paths: vec![directory.path().to_owned()],
            anime: false,
        })
        .await
        .expect("library")
        .id;
    let item = store
        .insert_item(&NewItem {
            library_id: library,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Actual HTTP Source".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let native = matches!(
        mode,
        SourceFixtureMode::RangeNativeCopy
            | SourceFixtureMode::NativeEncoded
            | SourceFixtureMode::NativeHdr10Copy
            | SourceFixtureMode::RangeWebNativeAudioCopy
    );
    let range_copy = mode.copies();
    // The scanned remux modes' audio: the codec FFmpeg encodes, its scanned
    // name and channel count.
    let split = matches!(
        mode,
        SourceFixtureMode::RangeSplitCopy | SourceFixtureMode::SplitEncoded
    );
    let audio = match mode {
        SourceFixtureMode::RangeSplitCopy | SourceFixtureMode::SplitEncoded => Some(("aac", 2)),
        SourceFixtureMode::RangeAudioCopy | SourceFixtureMode::RangeWebNativeAudioCopy => {
            Some(("eac3", 6))
        }
        SourceFixtureMode::RangeDolbyVisionConverted
        | SourceFixtureMode::RangeDolbyVisionScanned4k => Some(("truehd", 6)),
        _ => None,
    };
    let burn = matches!(
        mode,
        SourceFixtureMode::BurnText | SourceFixtureMode::BurnBitmap
    );
    let dolby_vision = match mode {
        SourceFixtureMode::DolbyVisionPreserved
        | SourceFixtureMode::DolbyVisionCompatibleEncoded
        | SourceFixtureMode::DolbyVisionUnaffirmed
        | SourceFixtureMode::DolbyVisionStripped => Some((8u8, 1u8)),
        SourceFixtureMode::DolbyVisionConverted
        | SourceFixtureMode::RangeDolbyVisionConverted
        | SourceFixtureMode::RangeDolbyVisionScanned4k => Some((7, 6)),
        SourceFixtureMode::DolbyVisionProfile5Encoded => Some((5, 0)),
        _ => None,
    };
    // The modes whose Dolby Vision copy is a growing HEVC copy.
    let dolby_vision_copy = matches!(
        mode,
        SourceFixtureMode::DolbyVisionPreserved
            | SourceFixtureMode::DolbyVisionConverted
            | SourceFixtureMode::DolbyVisionUnaffirmed
            | SourceFixtureMode::DolbyVisionStripped
            | SourceFixtureMode::RangeDolbyVisionConverted
            | SourceFixtureMode::RangeDolbyVisionScanned4k
    );
    let hdr = matches!(
        mode,
        SourceFixtureMode::Hdr10Sdr | SourceFixtureMode::Hdr10 | SourceFixtureMode::NativeHdr10Copy
    ) || dolby_vision.is_some();
    let encoded = mode.encoded();
    let (width, height) = if matches!(mode, SourceFixtureMode::Hdr10) {
        (1920, 1080)
    } else {
        (320, 180)
    };
    let mut file = directory.path().join(if native || burn {
        "source.mkv"
    } else {
        "source.mp4"
    });
    // 180 rows so both recipes stay inside the v1 control contract
    // (heights 144..=2160): Copy names 180 and Encoded a real 144 encode.
    // A client controls with the rung it started, so a sub-144 fixture
    // could start but never be controlled.
    let mut generate = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin());
    generate.args(["-v", "error", "-f", "lavfi", "-i"]);
    if hdr {
        // Real HEVC Main10 with PQ/BT.2020 signalled in the bitstream, so the
        // scan, the held probe and the Source's grade all read actual facts.
        generate
            .arg(format!("testsrc2=s={width}x{height}:r=24"))
            // Matroska's stream colour metadata follows the input frames.
            // The x265 VUI alone leaves these fields absent with FFmpeg 8.
            .args([
                "-vf",
                "setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc",
                "-t",
                "2",
                "-c:v",
                "libx265",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p10le",
                "-color_primaries",
                "bt2020",
                "-color_trc",
                "smpte2084",
                "-colorspace",
                "bt2020nc",
                "-x265-params",
                // Keep the bitstream VUI explicit too, matching the frame
                // metadata the container muxer receives.
                "log-level=error:hdr10=1:repeat-headers=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc",
            ]);
        if !native {
            // Matroska has no sample-entry tag to set.
            generate.args(["-tag:v", "hvc1"]);
        }
        generate.arg("-y");
    } else if split {
        generate.arg("testsrc2=s=320x180:r=24").args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
            "-t",
            if range_copy { "4" } else { "2" },
            "-vf",
            "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709",
            "-profile:v",
            "high",
            "-c:v",
            "libx264",
            "-g",
            "24",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-ac",
            "2",
            "-y",
        ]);
    } else if range_copy {
        // BT.709 signalled in the frames and the bitstream, as a scanned
        // library title carries it: the growing copy checks its head's
        // declared transfer against the player's caps.
        generate.arg("testsrc2=s=320x180:r=24").args([
            "-vf",
            "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709",
            "-t",
            if matches!(mode, SourceFixtureMode::RangeSilentViewer) {
                "600"
            } else {
                "4"
            },
            "-c:v",
            "libx264",
            "-profile:v",
            "high",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "24",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-colorspace",
            "bt709",
            "-y",
        ]);
    } else {
        generate
            .arg("color=s=320x180:r=24")
            .args(["-t", "2", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-y"]);
    }
    eprintln!("real Source HTTP fixture: before actual fixture FFmpeg");
    let generated = generate.arg(&file).output().await.expect("actual FFmpeg");
    eprintln!("real Source HTTP fixture: actual fixture FFmpeg returned");
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    if hdr {
        // The generated base must really be PQ/BT.2020, on every FFmpeg the
        // fixture runs under. FFmpeg 8 ignores `-color_*` for an untagged
        // lavfi encode; a base that is not PQ makes its compatibility-1 Dolby
        // Vision record a contradiction, which FFmpeg 8's muxer drops on copy,
        // and the failure then surfaces far away as a missing `dvvC`.
        let probe = tokio::process::Command::new(crate::ffmpeg::ffprobe_bin())
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=color_transfer,color_primaries",
                "-of",
                "json",
            ])
            .arg(&file)
            .output()
            .await
            .expect("actual FFprobe");
        assert!(
            probe.status.success(),
            "{}",
            String::from_utf8_lossy(&probe.stderr)
        );
        let document: serde_json::Value =
            serde_json::from_slice(&probe.stdout).expect("HDR fixture probe JSON");
        assert_eq!(document["streams"][0]["color_transfer"], "smpte2084");
        assert_eq!(document["streams"][0]["color_primaries"], "bt2020");
    }
    match dolby_vision {
        // A real Profile 5 stream: the committed CC0 control and its RPUs.
        Some((5, _)) => {
            std::fs::copy(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../plurxd/fixtures/macos-processing/strict_p5_fresh.mp4"),
                &file,
            )
            .expect("Profile 5 control");
        }
        Some((profile, compatibility)) => {
            let base = file.with_extension("base.mp4");
            std::fs::rename(&file, &base).expect("HDR10 base for the Dolby Vision fixture");
            dolby_vision_fixture_source(&base, &file, profile, compatibility);
            std::fs::remove_file(base).expect("HDR10 base removed");
        }
        None => {}
    }
    if let Some((codec, channels)) = audio.filter(|_| !split) {
        // A remux's audio beside the video built above, in Matroska.
        let muxed = directory.path().join("remux.mkv");
        let result = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin())
            .args(["-v", "error", "-i"])
            .arg(&file)
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000",
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-shortest",
                "-c:v",
                "copy",
                "-c:a",
                codec,
                "-strict",
                "experimental",
                "-ac",
            ])
            .arg(channels.to_string())
            .arg("-y")
            .arg(&muxed)
            .output()
            .await
            .expect("actual audio mux");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        std::fs::remove_file(&file).expect("video-only fixture removed");
        file = muxed;
    }
    if native {
        let caption = directory.path().join("actual.srt");
        std::fs::write(
            &caption,
            "1\n00:00:00,200 --> 00:00:01,800\nActual HTTP Source caption\n\n",
        )
        .expect("actual subtitle input");
        let alternative = directory.path().join("alternative.srt");
        std::fs::write(
            &alternative,
            "1\n00:00:00,200 --> 00:00:01,800\nAlternative HTTP Source caption\n\n",
        )
        .expect("actual alternative subtitle input");
        let muxed = directory.path().join("captioned.mkv");
        let result = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin())
            .arg("-i")
            .arg(&file)
            .arg("-i")
            .arg(&caption)
            .arg("-i")
            .arg(&alternative)
            .args(
                if matches!(mode, SourceFixtureMode::RangeWebNativeAudioCopy) {
                    // File 3122's shape: its audio beside two English SubRip
                    // tracks, the first titled "English (SDH)".
                    &[
                        "-map",
                        "0:v:0",
                        "-map",
                        "0:a",
                        "-map",
                        "1:s:0",
                        "-map",
                        "2:s:0",
                        "-c:v",
                        "copy",
                        "-c:a",
                        "copy",
                        "-c:s",
                        "subrip",
                        "-metadata:s:s:0",
                        "language=eng",
                        "-metadata:s:s:0",
                        "title=English (SDH)",
                        "-metadata:s:s:1",
                        "language=eng",
                        "-y",
                    ][..]
                } else {
                    // The other native modes keep their original video-only,
                    // untagged two-track shape.
                    &[
                        "-map", "0:v:0", "-map", "1:s:0", "-map", "2:s:0", "-c:v", "copy", "-c:s",
                        "subrip", "-y",
                    ][..]
                },
            )
            .arg(&muxed)
            .output()
            .await
            .expect("actual subtitle mux");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        std::fs::rename(muxed, &file).expect("actual captioned Source");
    }
    if burn {
        let muxed = directory.path().join("burnable.mkv");
        let mut mux = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin());
        mux.args(["-v", "error", "-i"]).arg(&file);
        if matches!(mode, SourceFixtureMode::BurnText) {
            let caption = directory.path().join("burn.srt");
            std::fs::write(
                &caption,
                "1\n00:00:00,000 --> 00:00:02,000\nBURNED SHARED CAPTION\n\n",
            )
            .expect("actual burn subtitle");
            mux.arg("-i").arg(&caption).args(["-c:s", "subrip"]);
        } else {
            let sup = directory.path().join("burn.sup");
            std::fs::write(&sup, source_fixture_pgs(100, 1900)).expect("actual PGS display sets");
            mux.args(["-f", "sup", "-i"])
                .arg(&sup)
                .args(["-c:s", "copy"]);
        }
        let result = mux
            .args(["-map", "0:v:0", "-map", "1:s:0", "-c:v", "copy", "-y"])
            .arg(&muxed)
            .output()
            .await
            .expect("actual burn mux");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        std::fs::rename(muxed, &file).expect("actual burnable Source");
    }
    let metadata = std::fs::metadata(&file).expect("actual file");
    let mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    let probe = tokio::process::Command::new(crate::ffmpeg::ffprobe_bin())
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-show_chapters",
            "-of",
            "json",
        ])
        .arg(&file)
        .output()
        .await
        .expect("actual probe");
    assert!(probe.status.success());
    let native_tracks = if native || burn {
        let observed: serde_json::Value =
            serde_json::from_slice(&probe.stdout).expect("actual native scan JSON");
        let tracks: Vec<_> = observed["streams"]
            .as_array()
            .expect("actual streams")
            .iter()
            .filter(|stream| stream["codec_type"] == "subtitle")
            .collect();
        let (count, codec) = match mode {
            SourceFixtureMode::BurnText => (1, "subrip"),
            SourceFixtureMode::BurnBitmap => (1, "hdmv_pgs_subtitle"),
            _ => (2, "subrip"),
        };
        assert_eq!(tracks.len(), count, "actual generated embedded track count");
        assert!(
            tracks.iter().all(|track| track["codec_name"] == codec),
            "facts must match actual ffprobe"
        );
        Some(
            tracks
                .iter()
                .enumerate()
                .map(|(index, track)| plurx_core::domain::SubtitleStream {
                    index: index as i64,
                    codec: track["codec_name"]
                        .as_str()
                        .expect("actual codec")
                        .to_owned(),
                    language: track["tags"]["language"].as_str().map(str::to_owned),
                    title: track["tags"]["title"].as_str().map(str::to_owned),
                    default: track["disposition"]["default"].as_i64() == Some(1),
                    forced: track["disposition"]["forced"].as_i64() == Some(1),
                    hearing_impaired: track["disposition"]["hearing_impaired"].as_i64() == Some(1),
                })
                .collect::<Vec<_>>(),
        )
    } else {
        None
    };
    client.execute("INSERT INTO files(id,item_id,path,size,mtime,duration_ms,container,video_codec,width,height,bit_depth,bitrate,probe_json,scanned_at) VALUES(1,$1,$2,$3,$4,2000,'mp4','h264',320,180,8,100000,$5,$6)",hiqlite::params!(item,file.to_string_lossy().to_string(),metadata.len() as i64,mtime,String::from_utf8(probe.stdout).expect("scan JSON"),crate::state::clock_ms()/1000)).await.expect("actual scanned file facts");
    if let Some(native_tracks) = native_tracks {
        let tracks = serde_json::to_string(&native_tracks).expect("actual embedded subtitle facts");
        client
            .execute(
                "UPDATE files SET container='matroska',subtitle_streams=$1 WHERE id=1",
                hiqlite::params!(tracks),
            )
            .await
            .expect("actual scanned Source subtitle");
    }
    if hdr {
        // The scan's facts for the generated HEVC Main10 PQ source.
        client
            .execute(
                "UPDATE files SET video_codec='hevc',width=$1,height=$2,bit_depth=10,hdr='hdr10' WHERE id=1",
                hiqlite::params!(width, height),
            )
            .await
            .expect("actual scanned HDR10 facts");
    }
    if let Some((profile, compatibility)) = dolby_vision {
        // The generated file is what the scan would have recorded: inspect
        // the record ffprobe reads back before trusting the row.
        let observed: serde_json::Value = serde_json::from_str(
            &store
                .get_file_probe_json(1)
                .await
                .expect("stored scan")
                .expect("scan JSON"),
        )
        .expect("Dolby Vision scan JSON");
        let video = observed["streams"]
            .as_array()
            .and_then(|streams| {
                streams
                    .iter()
                    .find(|stream| stream["codec_type"] == "video")
            })
            .unwrap_or_else(|| panic!("the fixture has a video stream: {observed}"));
        let record = video["side_data_list"]
            .as_array()
            .and_then(|list| list.iter().find(|entry| entry["dv_profile"].is_number()))
            .unwrap_or_else(|| panic!("the fixture carries a Dolby Vision record: {observed}"));
        assert_eq!(record["dv_profile"], i64::from(profile));
        assert_eq!(
            record["dv_bl_signal_compatibility_id"],
            i64::from(compatibility)
        );
        let level = record["dv_level"].as_i64().expect("Dolby Vision level");
        let label = match profile {
            8 => "Dolby Vision · Profile 8.1 (HDR10-compatible)",
            7 => "Dolby Vision · Profile 7 (HDR10-compatible)",
            _ => "Dolby Vision · Profile 5",
        };
        let (scanned_width, scanned_height) =
            if matches!(mode, SourceFixtureMode::RangeDolbyVisionScanned4k) {
                (3840, 2160)
            } else {
                (
                    video["width"].as_i64().expect("width"),
                    video["height"].as_i64().expect("height"),
                )
            };
        client
            .execute(
                "UPDATE files SET hdr='dolby_vision',hdr_format=$1,dv_profile=$2,dv_level=$3,dv_bl_compat_id=$4,dv_el_present=0,dv_rpu_present=1,width=$5,height=$6 WHERE id=1",
                hiqlite::params!(label, i64::from(profile), level, i64::from(compatibility), scanned_width, scanned_height),
            )
            .await
            .expect("Dolby Vision scan facts");
    }
    if range_copy && !hdr {
        // The scan's profile for the generated H.264 source.
        client
            .execute(
                "UPDATE files SET video_profile='High',duration_ms=$1 WHERE id=1",
                hiqlite::params!(if matches!(mode, SourceFixtureMode::RangeSilentViewer) {
                    600000_i64
                } else {
                    4000_i64
                }),
            )
            .await
            .expect("scanned H.264 profile");
    }
    if let Some((codec, channels)) = audio {
        // The scan's container and audio facts for the generated remux.
        let streams = serde_json::json!([{"index":0,"codec":codec,"channels":channels,"sample_rate":48000,"language":"eng","title":null,"default":true}]);
        client
            .execute(
                "UPDATE files SET container=$1,audio_streams=$2 WHERE id=1",
                hiqlite::params!(if split { "mp4" } else { "mkv" }, streams.to_string()),
            )
            .await
            .expect("scanned audio facts");
    }
    if matches!(mode, SourceFixtureMode::NativeHdr10Copy) || dolby_vision_copy {
        // A copy's head is checked against the scan's profile.
        client
            .execute(
                "UPDATE files SET video_profile='Main 10' WHERE id=1",
                hiqlite::params!(),
            )
            .await
            .expect("scanned HEVC profile");
    }
    let now = crate::state::clock_ms();
    let grant = Uuid::new_v4();
    let invitation = Uuid::new_v4();
    let invitation_secret = new_secret().expect("actual invitation secret");
    let invitation_hash = secret_hash(SecretDomain::Invitation, &invitation_secret);
    let secret = new_secret().expect("credential");
    let hash = secret_hash(SecretDomain::Grant, &secret);
    store
        .create_share_invitation(InvitationRecord {
            id: invitation,
            token_hash: invitation_hash.clone(),
            library_ids: vec![library],
            created_at_ms: now,
            expires_at_ms: now + 60000,
        })
        .await
        .expect("invite");
    store
        .claim_share(ShareClaim {
            invitation_id: invitation,
            invitation_hash,
            claim_id: Uuid::new_v4(),
            grant_id: grant,
            recipient_server_id: recipient_server_id.unwrap_or_else(Uuid::new_v4),
            recipient_name: "Actual B".into(),
            credential_hash: hash.clone(),
            now_ms: now + 1,
        })
        .await
        .expect("claim");
    store
        .approve_share(grant, 1, now + 2)
        .await
        .expect("explicit approval");
    let SourceDetailsRead::Authorized(witness) = store
        .source_item_file_witness(
            &hash,
            grant,
            SourceId::parse(&item.to_string()).expect("item"),
            SourceId::parse("1").expect("file"),
        )
        .await
        .expect("actual witness")
    else {
        panic!("authorized Source witness")
    };
    let envelope = store
        .source_catalogue_revision_key(identity.server_id, identity.catalogue_epoch)
        .await
        .expect("stored key")
        .expect("factory key");
    let key = CatalogueRevisionKey::open(&state.sharing.key, identity.clone(), &envelope)
        .expect("actual factory key");
    let reference = SourcePlaybackTarget {
        server_id: identity.server_id,
        catalogue_epoch: identity.catalogue_epoch,
        library_id: SourceId::parse(&library.to_string()).expect("library"),
        item_id: SourceId::parse(&item.to_string()).expect("item"),
        file_id: SourceId::parse("1").expect("file"),
        revision: key.file_revision(&witness).expect("actual revision"),
    };
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&store),
        directory.path().join("workers"),
        plurx_core::transcode::EncoderCaps::default(),
        plurx_core::transcode::Pipeline::Cpu,
    );
    // The base strip needs this node's measured `dovi_rpu`, as a real
    // node's boot probe would report it.
    let strips = matches!(mode, SourceFixtureMode::DolbyVisionStripped);
    if strips {
        let state = Arc::get_mut(&mut state).expect("sole State before listeners");
        state.system = Arc::new(crate::state::SystemInfo {
            dovi_rpu: true,
            ..(*state.system).clone()
        });
    }
    if range_copy {
        // A growing copy records its range under the node's data directory,
        // as `AppState::new_configured` does for a daemon.
        Arc::get_mut(&mut state)
            .expect("sole State before listeners")
            .copy_observation_dir = Some(directory.path().join("copy-ranges").join("observations"));
    }
    let manager = manager.with_dv_strippable(strips);
    // An encoded successor can follow an initially copied rendition. Carry
    // the fixture's custody into the manager before either rendition starts.
    #[cfg(target_os = "linux")]
    let has_resource_runtime = state.resource_runtime.is_some();
    #[cfg(target_os = "linux")]
    let manager = match state.resource_runtime.as_ref() {
        Some(runtime) => manager.with_cache_layout(
            directory.path().join("cache"),
            directory.path().join("runtime"),
            directory.path().join("subs"),
            directory.path().join("renditions"),
            "fixture".into(),
            state.node_id.clone(),
            Some(state.cluster.calls()),
            Some(state.cluster.directory()),
            Some(Arc::clone(runtime)),
        ),
        None => manager,
    };
    let needs_copy_cache = range_copy;
    #[cfg(target_os = "linux")]
    let needs_copy_cache = needs_copy_cache && !has_resource_runtime;
    let manager = if needs_copy_cache {
        manager.with_cache(
            directory.path().join("cache"),
            "fixture".into(),
            state.node_id.clone(),
        )
    } else {
        manager
    };
    let manager = Arc::new(
        manager
            .with_source_identity(
                state.node_id.clone(),
                state.sharing.accepted_drivers.boot_id(),
            )
            .with_subtitle_jobs(state.jobs.clone())
            // The boot proof the HDR10 rung needs; the planner still decides the
            // grade from the player's caps.
            .with_hdr10_passthrough(matches!(mode, SourceFixtureMode::Hdr10))
            // The boot proof a Profile 5 encode needs; the per-source pixel
            // proof is still the Source's own work.
            .with_dovi_reshape(matches!(
                mode,
                SourceFixtureMode::DolbyVisionProfile5Encoded
            )),
    );
    Arc::get_mut(&mut state)
        .expect("sole State before listeners")
        .replace_transcode_for_test(manager);
    // The global playback budget the daemon's state registers over every
    // regenerable namespace, with this manager as an owner; finite encoded
    // output reserves its operator quota from it.
    #[cfg(target_os = "linux")]
    if has_resource_runtime {
        let budget = crate::playback_cache::authority_budget_fixture(
            Arc::clone(&state.store),
            ["cache", "runtime", "subs", "renditions", "workers"]
                .into_iter()
                .map(|namespace| directory.path().join(namespace))
                .collect(),
        );
        state.transcode.register_playback_cache(&budget);
        Arc::get_mut(&mut state)
            .expect("sole State before listeners")
            .playback_cache = budget;
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        "authorization",
        format!("CinemaShare {}", secret.expose())
            .parse()
            .expect("auth"),
    );
    headers.insert(
        "cinemashare-viewer",
        "c".repeat(64).parse().expect("viewer"),
    );
    if dolby_vision.is_some() && !matches!(mode, SourceFixtureMode::DolbyVisionUnaffirmed) {
        // A receiver that relays a Dolby Vision Start says so; the Source
        // plans every other receiver's session without Dolby Vision.
        headers.insert(
            receiver_presentation::DOLBY_VISION_RECEIVER_HEADER,
            receiver_presentation::DOLBY_VISION_RECEIVER_HEADER_VALUE
                .parse()
                .expect("Dolby Vision affirmation"),
        );
    }
    let request=serde_json::to_vec(&serde_json::json!({"reference":reference,"session":{"playback_id":"actual-http-client","request_id":Uuid::new_v4(),"copy":true,"height":180,"quality_auto":false,"presentation":"vod","caps":{"v":2,"video":[{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"]}}})).expect("canonical complete recipe");
    let mut recipe: serde_json::Value =
        serde_json::from_slice(&request).expect("full fixture recipe");
    if encoded {
        recipe["session"]["copy"] = serde_json::json!(false);
        recipe["session"]["height"] = serde_json::json!(144);
    }
    if native {
        recipe["session"]["native_subtitles"] = serde_json::json!(true);
        recipe["session"]["subtitle"] = serde_json::json!(0);
    }
    match mode {
        SourceFixtureMode::BurnText => {
            // A copy ask that burns: the Source encodes at source height.
            recipe["session"]["copy"] = serde_json::json!(true);
            recipe["session"]["height"] = serde_json::json!(180);
            recipe["session"]["subtitle_burn"] = serde_json::json!(0);
        }
        SourceFixtureMode::BurnBitmap => {
            recipe["session"]["subtitle_burn"] = serde_json::json!(0);
        }
        SourceFixtureMode::Hdr10 => {
            recipe["session"]["height"] = serde_json::json!(1080);
            recipe["session"]["hdr10"] = serde_json::json!(true);
            recipe["session"]["caps"] = serde_json::json!({"v":2,"video":[{"codec":"hevc","profiles":["main","main10"],"max_height":2160,"present":["sdr","pq"]},{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"],"display":{"hdr":true}});
        }
        SourceFixtureMode::NativeHdr10Copy => {
            recipe["session"]["caps"] = serde_json::json!({"v":2,"video":[{"codec":"hevc","profiles":["main","main10"],"max_height":2160,"present":["sdr","pq"]},{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"],"hls_hevc_sample_entries":["hvc1"],"display":{"hdr":true}});
        }
        SourceFixtureMode::DolbyVisionStripped => {
            recipe["session"]["caps"] = serde_json::json!({"v":2,"video":[{"codec":"hevc","profiles":["main","main10"],"max_height":2160,"present":["sdr","pq"]},{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"],"hls_hevc_sample_entries":["hvc1"],"display":{"hdr":true}});
        }
        SourceFixtureMode::DolbyVisionPreserved
        | SourceFixtureMode::DolbyVisionConverted
        | SourceFixtureMode::DolbyVisionUnaffirmed
        | SourceFixtureMode::RangeDolbyVisionConverted
        | SourceFixtureMode::RangeDolbyVisionScanned4k => {
            // The ask only clamps: a player that does not ask for Dolby
            // Vision is given the compatible base whatever its caps say.
            recipe["session"]["preserve_dolby_vision"] = serde_json::json!(true);
            recipe["session"]["caps"] = serde_json::json!({"v":2,"video":[{"codec":"hevc","profiles":["main","main10"],"max_height":2160,"present":["sdr","pq"],"dv_profiles":[8]},{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"],"hls_hevc_sample_entries":["hvc1"],"dv_transport":"hls","display":{"hdr":true}});
        }
        _ => {}
    }
    let own_caps = matches!(
        mode,
        SourceFixtureMode::NativeHdr10Copy
            | SourceFixtureMode::DolbyVisionStripped
            | SourceFixtureMode::DolbyVisionPreserved
            | SourceFixtureMode::DolbyVisionConverted
            | SourceFixtureMode::DolbyVisionUnaffirmed
    );
    if own_caps {
        // The player's caps above, with the public range transport.
        recipe["session"]["caps"]["transports"]
            .as_array_mut()
            .expect("fixture transports")
            .push(serde_json::json!("hls-bounded-range-v1"));
        headers.insert(
            receiver_presentation::RECEIVER_HEADER,
            receiver_presentation::RECEIVER_HEADER_VALUE
                .parse()
                .expect("receiver affirmation"),
        );
    } else if range_copy {
        // What the web player and a current receiver send: the public range
        // transport beside HLS, Dolby Vision claims on HEVC, and all three
        // receiver affirmations on every operation.
        recipe["session"]["caps"] = serde_json::json!({"v":2,"video":[{"codec":"hevc","profiles":["main","main10"],"max_height":2160,"present":["sdr","pq"],"dv_profiles":[5,8]},{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["progressive","hls","hls-bounded-range-v1"],"dv_transport":"progressive"});
        for (name, value) in [
            (
                receiver_presentation::RECEIVER_HEADER,
                receiver_presentation::RECEIVER_HEADER_VALUE,
            ),
            (
                receiver_presentation::DOLBY_VISION_RECEIVER_HEADER,
                receiver_presentation::DOLBY_VISION_RECEIVER_HEADER_VALUE,
            ),
            (
                receiver_presentation::PROCESSED_UPGRADE_RECEIVER_HEADER,
                receiver_presentation::PROCESSED_UPGRADE_RECEIVER_HEADER_VALUE,
            ),
        ] {
            headers.insert(name, value.parse().expect("receiver affirmation"));
        }
    }
    if matches!(mode, SourceFixtureMode::RangeDolbyVisionConverted) {
        // A rung below the source, as production's 4K Profile 7 plan resolved
        // under the node's Dolby Vision transcode ceiling: the copy still
        // carries, and reports, the source's own geometry.
        recipe["session"]["height"] = serde_json::json!(144);
    }
    if audio.is_some() {
        // Selected by index and with no `aac` ask, as a client whose caps name
        // no audio sinks sends it. E-AC-3 is in its decoder list and passes
        // through, so its Dolby brand reaches the AV output; TrueHD is in
        // neither that list nor a copy MP4, so the Source converts it to AAC.
        recipe["session"]["audio"] = serde_json::json!(0);
        if matches!(mode, SourceFixtureMode::RangeAudioCopy) {
            recipe["session"]["caps"]["audio"] = serde_json::json!(["aac", "eac3"]);
        }
        if matches!(mode, SourceFixtureMode::RangeWebNativeAudioCopy) {
            // Chrome on macOS as decode-tiers.js builds it: no AC-3/E-AC-3
            // decoder, stereo output, a sink for each decodable codec, and the
            // `aac` ask copyAudioNeedsTranscode makes for E-AC-3.
            recipe["session"]["caps"] = serde_json::json!({"v":2,
                "client":{"kind":"web","build":"fixture","ua":"Mozilla/5.0 (Macintosh) Chrome"},
                "video":[{"codec":"h264","max_height":2160,"present":["sdr"]},{"codec":"hevc","profiles":["main","main10"],"max_height":2160,"present":["sdr"],"dv_profiles":[]}],
                "audio":["aac","mp3","opus","flac"],
                "containers":["mp4","webm","mov","m4a","m4b","mp3","aac","flac","ogg","opus","wav"],
                "transports":["progressive","hls","hls-bounded-range-v1"],
                "hls_hevc_sample_entries":["hvc1"],"progressive_hevc_sample_entries":[],
                "display":{"hdr":false,"dolby_vision":false},
                "audio_sinks":[
                    {"codec":"aac","max_channels":2,"passthrough":false,"sample_rates_hz":[44100,48000]},
                    {"codec":"mp3","max_channels":2,"passthrough":false,"sample_rates_hz":[44100,48000]},
                    {"codec":"flac","max_channels":2,"passthrough":false,"sample_rates_hz":[44100,48000]}],
                "learned_limits":[]});
            recipe["session"]["aac"] = serde_json::json!(true);
        }
    }
    if split {
        headers.insert(
            receiver_presentation::SPLIT_RECEIVER_HEADER,
            receiver_presentation::SPLIT_RECEIVER_HEADER_VALUE
                .parse()
                .expect("split receiver affirmation"),
        );
        recipe["session"]["caps"]["transports"]
            .as_array_mut()
            .expect("fixture transports")
            .push(serde_json::json!("hls-split-av-v1"));
    }
    if matches!(mode, SourceFixtureMode::Direct) {
        let session = recipe["session"].as_object_mut().expect("session");
        session.insert("presentation".into(), serde_json::json!("direct"));
        for field in ["copy", "height", "quality_auto"] {
            session.remove(field);
        }
    }
    let request = serde_json::to_vec(&recipe).expect("canonical full fixture recipe");
    RealSourceStartFixture {
        state,
        reference,
        headers,
        request,
        grant,
        invitation: SourceFixtureInvitation {
            identity,
            id: invitation,
            secret: invitation_secret,
            expires_at_ms: now + 60000,
        },
        selected,
        startup_clock,
        membership_owner,
        replication_owner,
        _directory: directory,
        _fixture_body_budget: fixture_body_budget,
    }
}

#[cfg(test)]
#[path = "shared_source_activity_tests.rs"]
mod activity_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "sharing_source_adapter_tests.rs"]
mod actor_adapter_tests;

#[cfg(test)]
#[path = "shared_source_forwarding_tests.rs"]
mod actual_forwarding_tests;

#[cfg(test)]
#[path = "source_voter_fixture.rs"]
pub(crate) mod source_voter_fixture;
