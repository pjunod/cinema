//! Original P task registration. Every native future is installed in the
//! charged bundle behind a start latch before it can first poll.
use super::super::planning_probe::{FixedPlanningProbeRequest, FixedPlanningSourceRequest};
use super::*;
use crate::adaptive_resources::physical_graph::{
    fixed_engine::{FixedEngineKnownClosed, FixedEngineNativeClosure, FixedEngineReportData},
    fixed_probe::{FixedProbeKnownClosed, FixedProbeNativeClosure, FixedProbeReportData},
};
use crate::process::fixed_planning_engine::{
    package::FixedEnginePackage, FixedEngineNativeCompletion, FixedEngineNativeFailure,
    FixedEnginePrelaunchClose,
};
use crate::process::fixed_probe::{
    AdmittedProbeCompletion, AdmittedProbeNativeFailure, DecodeFactError,
};
#[cfg(target_arch = "x86_64")]
use crate::{
    adaptive_resources::runtime::finite_native::NativeFactoryRef,
    process::fixed_planning_engine::native::{RawProbePlanner, SealedPlannerWorker},
};

#[cfg(target_arch = "x86_64")]
pub(in crate::adaptive_resources::runtime) struct PlannedPlannerWorker {
    factory: NativeFactoryRef,
    deadline: Instant,
    pipe_ids: [(Uuid, Uuid); 2],
    requires_recipe: bool,
    attempted: bool,
    original: Option<Box<SealedPlannerWorker>>,
}

#[cfg(target_arch = "x86_64")]
impl PlannedPlannerWorker {
    pub(in crate::adaptive_resources::runtime) fn new(
        factory: NativeFactoryRef,
        deadline: Instant,
        requires_recipe: bool,
    ) -> Self {
        Self {
            factory,
            deadline,
            pipe_ids: std::array::from_fn(|_| (Uuid::new_v4(), Uuid::new_v4())),
            requires_recipe,
            attempted: false,
            original: None,
        }
    }
}

#[cfg(target_arch = "x86_64")]
enum PostProbeReply {
    Comparison([u8; super::super::planning_probe::PLANNER_WORKER_REPLY_BYTES]),
    Recipe(Vec<u8>),
}

pub(super) struct PlanningTasks {
    sealed_engine_package: Option<Arc<FixedEnginePackage>>,
    #[cfg(target_arch = "x86_64")]
    native_version: Option<crate::process::fixed_probe::VersionNativeLaunch>,
    #[cfg(target_arch = "x86_64")]
    planner_worker: Option<PlannedPlannerWorker>,
    #[cfg(target_arch = "x86_64")]
    raw_probe_planner: Option<RawProbePlanner>,
    continuous_entry_deadline: Option<crate::cluster::clock::ContinuousDeadline>,
    pub(super) probe_plan: v2::FixedProbeDiscoverTaskV1,
    pub(super) refinement_arm: Option<v2::FixedProbeRefinementArmV2>,
    pub(super) engine_plan: v2::FixedPlanningEngineTaskV1,
    pub(super) source_member: Uuid,
    source_spec: Option<source_files::SourceOpenSpec>,
    inputs: Option<FixedPlanningProbeRequest>,
    source: Option<FixedPlanningSourceRequest>,
    observed_source: Option<String>,
    probe: Option<tokio::task::JoinHandle<ProbeTaskOutcome>>,
    engine: Option<tokio::task::JoinHandle<EngineTaskOutcome>>,
    // A failed native task may still own its original child, job, pidfd or
    // pipe. Keep that owner in the charged P book rather than reducing it to
    // an error string and implicitly dropping the only cleanup authority.
    engine_failure: Option<FixedEngineNativeFailure>,
    probe_failure: Option<AdmittedProbeNativeFailure>,
    probe_report: Option<FixedProbeReportData>,
    engine_report: Option<FixedEngineReportData>,
    pub(super) probe_closed: Option<FixedProbeNativeClosure>,
    pub(super) engine_closed: Option<FixedEngineNativeClosure>,
    pub(super) engine_prelaunch_close: Option<FixedEnginePrelaunchClose>,
    /// Bounded audit observations captured at join, before report data
    /// moves to M. They stay charged under P until its settlement.
    pub(super) probe_observed: Option<v2::FixedProbeDiscoverTaskObservedV1>,
    pub(super) engine_observed: Option<v2::FixedPlanningEngineTaskObservedV2>,
    /// Pre-minted, resumable enrichment operations. Order: probe version,
    /// probe document, engine version, engine dependency roots; then the
    /// probe and engine task observations.
    pub(super) root_observations: [PlanningObservation; 4],
    pub(super) refinement_root_observation: Option<PlanningObservation>,
    pub(super) probe_task_observation: PlanningObservation,
    pub(super) engine_task_observation: PlanningObservation,
    /// One durable settlement operation ID for the whole P role.
    pub(super) settlement_operation_id: Uuid,
    pub(super) unknown: bool,
    pub(super) entered: bool,
    pub(super) probe_join_operation: Option<Uuid>,
    pub(super) engine_join_operation: Option<Uuid>,
    pub(super) probe_never_entered: Option<JoinedPlanningTaskNeverEntered>,
    pub(super) engine_never_entered: Option<JoinedPlanningTaskNeverEntered>,
    pub(super) registered_unentered_graph:
        Option<crate::adaptive_resources::physical_graph::fixed_probe::FixedPlanningNoTaskGraph>,
    pub(super) never_entered:
        Option<crate::adaptive_resources::physical_graph::fixed_probe::FixedPlanningNoTaskGraph>,
}

/// Settlement-relevant summary of the original P tasks. Joined native owners
/// or strict retained never-entered inputs may close; uncertainty stays held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlanningNativeState {
    NotEntered,
    /// Both ORIGINAL registered tasks positively joined after receiver error.
    RegisteredNeverEntered,
    /// A handle or unconsumed report remains; joining may still finish it.
    Pending,
    /// An unknown sibling or failed native owner; P stays charged.
    Uncertain,
    /// Both original closures and their audit observations are retained.
    Joined,
    /// The probe joined and the original engine closed after preflight refused.
    EnginePrelaunchRefused,
    /// Entered and nothing pending, but a closure is missing (bookkeeping
    /// defect). Refused without a durable hold.
    Incomplete,
}
impl PlanningTasks {
    #[cfg(target_arch = "x86_64")]
    fn planner_worker_pending(&self) -> bool {
        self.planner_worker
            .as_ref()
            .is_some_and(|worker| worker.original.is_some())
            || self
                .raw_probe_planner
                .as_ref()
                .is_some_and(RawProbePlanner::native_pending)
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) async fn retry_planner_worker_cleanup(
        &mut self,
        deadline: Instant,
    ) -> Result<(), OperationError> {
        // The shell can become ready only after its input is transferred to
        // the original probe task. A join error must leave these same slots
        // in the book even when there is no AdmittedProbeNativeFailure.
        if let Some(raw) = self
            .raw_probe_planner
            .as_ref()
            .filter(|_| self.probe.is_none())
        {
            raw.retry_cleanup(deadline).await?;
        }
        let Some(worker) = self.planner_worker.as_mut() else {
            return Ok(());
        };
        let Some(original) = worker.original.as_mut() else {
            return Ok(());
        };
        original.retry_cleanup(deadline).await?;
        worker.original = None;
        Ok(())
    }

    /// The retained pure inputs, rather than a task status flag, prove that
    /// neither original collector was handed its source/image/native work.
    pub(super) fn never_entered_members(&self) -> Result<[Uuid; 6], OperationError> {
        if self.entered
            || self.unknown
            || self.probe.is_some()
            || self.engine.is_some()
            || self.probe_join_operation.is_some()
            || self.engine_join_operation.is_some()
            || self.probe_never_entered.is_some()
            || self.engine_never_entered.is_some()
            || self.registered_unentered_graph.is_some()
            || self.probe_failure.is_some()
            || self.engine_failure.is_some()
            || self.probe_report.is_some()
            || self.engine_report.is_some()
            || self.probe_closed.is_some()
            || self.engine_closed.is_some()
            || self.engine_prelaunch_close.is_some()
            || self.probe_observed.is_some()
            || self.engine_observed.is_some()
            || self.source.is_some()
            || self.observed_source.is_some()
            || self
                .root_observations
                .iter()
                .any(|observation| observation.committed)
            || self.probe_task_observation.committed
            || self.engine_task_observation.committed
            || (self.never_entered.is_none() != self.inputs.is_some())
        {
            return Err(OperationError::State);
        }
        Ok([
            self.probe_plan.version_root_member_id.uuid(),
            self.probe_plan.document_root_member_id.uuid(),
            self.probe_plan.member_id.uuid(),
            self.engine_plan.version_root_member_id.uuid(),
            self.engine_plan.dependency_root_member_id.uuid(),
            self.engine_plan.member_id.uuid(),
        ])
    }
    pub(super) fn registered_unentered_members(
        &self,
        binding: ReservationBinding,
    ) -> Result<[Uuid; 6], OperationError> {
        if !self.entered
            || self.inputs.is_some()
            || self.never_entered.is_some()
            || self.probe.is_some()
            || self.engine.is_some()
            || self.probe_failure.is_some()
            || self.engine_failure.is_some()
            || self.probe_report.is_some()
            || self.engine_report.is_some()
            || self.probe_closed.is_some()
            || self.engine_closed.is_some()
            || self.engine_prelaunch_close.is_some()
            || self.probe_observed.is_some()
            || self.engine_observed.is_some()
            || self.root_observations.iter().any(|o| o.committed)
            || self.probe_task_observation.committed
            || self.engine_task_observation.committed
            || !self.probe_never_entered.as_ref().is_some_and(|proof| {
                proof.matches(
                    binding,
                    self.probe_plan.member_id.uuid(),
                    self.probe_join_operation,
                )
            })
            || !self.engine_never_entered.as_ref().is_some_and(|proof| {
                proof.matches(
                    binding,
                    self.engine_plan.member_id.uuid(),
                    self.engine_join_operation,
                )
            })
        {
            return Err(OperationError::State);
        }
        Ok([
            self.probe_plan.version_root_member_id.uuid(),
            self.probe_plan.document_root_member_id.uuid(),
            self.probe_plan.member_id.uuid(),
            self.engine_plan.version_root_member_id.uuid(),
            self.engine_plan.dependency_root_member_id.uuid(),
            self.engine_plan.member_id.uuid(),
        ])
    }
    pub(super) fn consume_never_entered_inputs(&mut self) {
        // The graph witness is already retained; this pure request cannot be
        // moved to an original task after its acquisition entry was sealed.
        self.inputs = None;
    }
    pub(super) fn source_spec_retained(&self) -> bool {
        self.source_spec.is_some()
    }
    pub(super) fn native_state(&self) -> PlanningNativeState {
        #[cfg(target_arch = "x86_64")]
        if self.planner_worker_pending() {
            return PlanningNativeState::Pending;
        }
        if let Some(proof) = &self.probe_never_entered {
            if self.registered_unentered_members(proof.0.binding).is_ok() {
                return PlanningNativeState::RegisteredNeverEntered;
            }
        }
        if self.unknown || self.probe_failure.is_some() || self.engine_failure.is_some() {
            PlanningNativeState::Uncertain
        } else if !self.entered {
            PlanningNativeState::NotEntered
        } else if self.probe.is_some()
            || self.engine.is_some()
            || self.probe_report.is_some()
            || self.engine_report.is_some()
            || self.source.is_some()
        {
            PlanningNativeState::Pending
        } else if self.probe_closed.is_some()
            && self.probe_observed.is_some()
            && self.engine_prelaunch_close.is_some()
            && self.engine_closed.is_none()
            && self.engine_observed.is_none()
        {
            PlanningNativeState::EnginePrelaunchRefused
        } else if self.probe_closed.is_some()
            && self.engine_closed.is_some()
            && self.probe_observed.is_some()
            && self.engine_observed.is_some()
        {
            PlanningNativeState::Joined
        } else {
            PlanningNativeState::Incomplete
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct PlanningObservation {
    pub(super) member: Uuid,
    pub(super) operation_id: Uuid,
    pub(super) committed: bool,
}
impl PlanningObservation {
    fn new(member: Uuid) -> Self {
        Self {
            member,
            operation_id: Uuid::new_v4(),
            committed: false,
        }
    }
}

// Only the original private worker can construct this signal, after its
// one-shot receive failed and its SAME input payload has been destroyed.
struct PlanningTaskNeverEntered {
    binding: ReservationBinding,
    member: Uuid,
    join_operation: Uuid,
}
pub(super) struct JoinedPlanningTaskNeverEntered(PlanningTaskNeverEntered);
impl JoinedPlanningTaskNeverEntered {
    pub(super) fn matches(
        &self,
        binding: ReservationBinding,
        member: Uuid,
        join: Option<Uuid>,
    ) -> bool {
        self.0.binding == binding
            && self.0.member == member
            && join == Some(self.0.join_operation)
            && !self.0.join_operation.is_nil()
    }
    pub(super) fn member(&self) -> Uuid {
        self.0.member
    }
    pub(super) fn join_operation(&self) -> Uuid {
        self.0.join_operation
    }
}
// Keep the SAME original native owner inline; boxing would add an uncharged
// allocation. planning_task_frame_bytes accounts the complete actual futures.
#[allow(clippy::large_enum_variant)]
enum ProbeTaskOutcome {
    Native(Result<AdmittedProbeCompletion, AdmittedProbeNativeFailure>),
    NeverEntered(PlanningTaskNeverEntered),
}
#[allow(clippy::large_enum_variant)]
enum EngineTaskOutcome {
    Native(Result<FixedEngineNativeCompletion, FixedEngineNativeFailure>),
    NeverEntered(PlanningTaskNeverEntered),
}
struct EngineTaskInput {
    package: Option<Arc<FixedEnginePackage>>,
    native_factory: Option<super::super::finite_native::NativeFactoryRef>,
    continuous_entry_deadline: Option<crate::cluster::clock::ContinuousDeadline>,
    plan: v2::FixedPlanningEngineTaskV1,
    boot: Option<Uuid>,
    deadline: Instant,
    binding: ReservationBinding,
    join_operation: Uuid,
}

struct ProbeTaskInput {
    #[cfg(target_arch = "x86_64")]
    native_version: Option<crate::process::fixed_probe::VersionNativeLaunch>,
    #[cfg(target_arch = "x86_64")]
    raw_probe_planner: Option<RawProbePlanner>,
    continuous_entry_deadline: Option<crate::cluster::clock::ContinuousDeadline>,
    binding: ReservationBinding,
    member: Uuid,
    join_operation: Uuid,
    source: source_files::RetainedSourceLease,
    observed: String,
    request: FixedPlanningProbeRequest,
    version_close: Uuid,
    document_close: Uuid,
    refinement_close: Option<Uuid>,
    deadline: Instant,
}
async fn original_probe_task(
    input: Option<ProbeTaskInput>,
    start: Option<tokio::sync::oneshot::Receiver<()>>,
) -> ProbeTaskOutcome {
    let Some(start) = start else {
        return ProbeTaskOutcome::Native(Err(AdmittedProbeNativeFailure::before_entry(
            DecodeFactError::CacheInvariant,
        )));
    };
    // First await, before discovery, File work or any blocking/native prefix.
    if start.await.is_err() {
        let Some(input) = input else {
            return ProbeTaskOutcome::Native(Err(AdmittedProbeNativeFailure::before_entry(
                DecodeFactError::CacheInvariant,
            )));
        };
        let absent = PlanningTaskNeverEntered {
            binding: input.binding,
            member: input.member,
            join_operation: input.join_operation,
        };
        drop(input); // including the original held-source alias and request
        return ProbeTaskOutcome::NeverEntered(absent);
    }
    let result = async move {
        let input = input.ok_or_else(|| {
            AdmittedProbeNativeFailure::before_entry(DecodeFactError::CacheInvariant)
        })?;
        // Consuming the start latch entered this wrapper. A continuous
        // deadline refusal is NOT the receiver-error NeverEntered witness.
        // Keep the actual failure owner and charge unless ordinary native
        // closure can prove its disposition.
        if input
            .continuous_entry_deadline
            .as_ref()
            .is_some_and(|limit| limit.entry_remaining().is_err())
        {
            return Err(AdmittedProbeNativeFailure::before_entry(
                DecodeFactError::Deadline,
            ));
        }
        let FixedPlanningProbeRequest {
            probe_program_locator,
            cache,
            catalog,
            selected_stream,
            purpose,
            work,
            ..
        } = input.request;
        planning_collector::run_fixed_probe(
            input.source,
            input.observed,
            probe_program_locator,
            cache,
            catalog,
            selected_stream,
            purpose,
            work,
            input.deadline,
            input.version_close,
            input.document_close,
            input.refinement_close,
            input.continuous_entry_deadline,
            #[cfg(target_arch = "x86_64")]
            input.native_version,
            #[cfg(target_arch = "x86_64")]
            input.raw_probe_planner,
        )
        .await
    }
    .await;
    ProbeTaskOutcome::Native(result)
}
async fn original_engine_task(
    input: Option<EngineTaskInput>,
    start: Option<tokio::sync::oneshot::Receiver<()>>,
) -> EngineTaskOutcome {
    let Some(start) = start else {
        return EngineTaskOutcome::Native(Err(std::io::Error::other(
            "missing original engine receiver",
        )
        .into()));
    };
    // The consumed sender is the sole way into the actual collector.
    if start.await.is_err() {
        let Some(input) = input else {
            return EngineTaskOutcome::Native(Err(std::io::Error::other(
                "missing original engine input",
            )
            .into()));
        };
        let absent = PlanningTaskNeverEntered {
            binding: input.binding,
            member: input.plan.member_id.uuid(),
            join_operation: input.join_operation,
        };
        drop(input);
        return EngineTaskOutcome::NeverEntered(absent);
    }
    let result = async move {
        let input = input.ok_or_else(|| std::io::Error::other("missing original engine input"))?;
        // This wrapper consumed the original start. Do not mint the distinct
        // receiver-error NeverEntered signal from a later clock refusal.
        if input
            .continuous_entry_deadline
            .as_ref()
            .is_some_and(|limit| limit.entry_remaining().is_err())
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "original continuous planning deadline is unavailable or expired",
            )
            .into());
        }
        let EngineTaskInput {
            package,
            native_factory,
            plan,
            boot,
            deadline,
            continuous_entry_deadline,
            ..
        } = input;
        #[cfg(test)]
        tests::stages::before_engine_native(plan.member_id.uuid()).await;
        #[cfg(any(test, feature = "fixtures"))]
        let original_version_close = plan.version_close_operation_id.uuid();
        let result = planning_collector::run_fixed_engine(
            plan,
            boot,
            deadline,
            continuous_entry_deadline,
            package.as_deref(),
            native_factory.as_ref(),
        )
        .await;
        // A genuine JoinError/lost result AFTER the actual collector returns.
        // This does not inject a kernel wait failure or construct any close proof.
        #[cfg(any(test, feature = "fixtures"))]
        if result.is_ok() {
            crate::process::fixed_planning_engine::fixtures::panic_after_native_return(
                original_version_close,
            );
        }
        result
    }
    .await;
    EngineTaskOutcome::Native(result)
}

pub(in crate::adaptive_resources::runtime) fn planning_task_frame_bytes() -> Option<usize> {
    // Tokio's task storage contains either the actual future or its returned
    // original outcome. None constructs the SAME future layout without work.
    let probe = std::mem::size_of_val(&original_probe_task(None, None))
        .max(std::mem::size_of::<ProbeTaskOutcome>());
    let engine = std::mem::size_of_val(&original_engine_task(None, None))
        .max(std::mem::size_of::<EngineTaskOutcome>());
    std::mem::size_of::<PlanningTasks>()
        .checked_add(probe)?
        .checked_add(engine)
}

pub(in crate::adaptive_resources::runtime) type PlanningOwnerFences = (
    Arc<super::super::planning_probe::MetadataReleaseState>,
    Arc<std::sync::atomic::AtomicBool>,
    Arc<std::sync::atomic::AtomicBool>,
);

impl NodeResourceRuntime {
    /// Attach only before any original P source/task acquisition. The real
    /// owner was already charged and installed. This condition can only deny
    /// future native entry; it cannot release or replace that owner.
    pub(in crate::adaptive_resources::runtime) fn retain_planning_continuous_deadline(
        &self,
        owner: &OwnedPreparation,
        limit: crate::cluster::clock::ContinuousDeadline,
    ) -> Result<(), OperationError> {
        self.validate_preparation(owner)?;
        limit
            .entry_remaining()
            .map_err(|_| OperationError::Deadline)?;
        let mut bundle = owner.state.try_lock().map_err(|_| OperationError::State)?;
        let role = bundle.roles.get_mut(0).ok_or(OperationError::State)?;
        if !role.sources.is_empty() || !role.roots.is_empty() || !role.armed.is_empty() {
            return Err(OperationError::State);
        }
        let tasks = role.planning_tasks.as_mut().ok_or(OperationError::State)?;
        tasks.never_entered_members()?;
        if tasks.continuous_entry_deadline.is_some() || !tasks.source_spec_retained() {
            return Err(OperationError::State);
        }
        tasks.continuous_entry_deadline = Some(limit);
        Ok(())
    }
    pub(super) fn retain_planning_uncertainty(
        &self,
        binding: ReservationBinding,
    ) -> Result<(), OperationError> {
        let mut ledger = self
            .ledger
            .inner
            .lock()
            .map_err(|_| OperationError::State)?;
        let entry = ledger
            .entries
            .get_mut(&binding.reservation)
            .filter(|entry| entry.binding == binding)
            .ok_or(OperationError::State)?;
        // Preserve the full original charge and fence new graph acquisition.
        // Registered sibling tasks still retain their own prearmed custody.
        entry.state = ReservationState::UnknownHeld;
        Ok(())
    }

    #[cfg(all(test, target_arch = "x86_64"))]
    pub(in crate::adaptive_resources::runtime) async fn fixture_joined_probe_identities(
        &self,
        original: &OwnedPreparation,
    ) -> Option<[crate::process::observation::ProcessIdentity; 3]> {
        self.validate_preparation(original).ok()?;
        let bundle = original.state.lock().await;
        let closure = bundle
            .roles
            .first()?
            .planning_tasks
            .as_ref()?
            .probe_closed
            .as_ref()?;
        Some([
            closure.version_identity(),
            closure.document_identity(),
            closure.refinement_identity()?.1,
        ])
    }

    pub(in crate::adaptive_resources::runtime) fn read_planning_ownership_diagnostics(
        &self,
    ) -> Option<super::super::PlanningOwnershipDiagnostics> {
        let book = self.operations.try_lock().ok()?;
        // Bound an operator HTTP read independently of playback. A partial
        // scan must never look like a complete inventory with zero owners.
        if book.bundles.len() > 256 {
            return None;
        }
        let mut counts = super::super::PlanningOwnershipDiagnostics::default();
        for state in book.bundles.values() {
            let bundle = state.try_lock().ok()?;
            let Some(metadata) = bundle
                .roles
                .get(1)
                .and_then(|role| role.planning_metadata.as_ref())
            else {
                continue;
            };
            counts.metadata_owners = counts.metadata_owners.checked_add(1)?;
            counts.cleanup_requested = counts.cleanup_requested.checked_add(usize::from(
                metadata
                    .release
                    .cleanup_requested
                    .load(std::sync::atomic::Ordering::Acquire),
            ))?;
            let native = bundle.roles.first()?;
            counts.native_roles_held = counts
                .native_roles_held
                .checked_add(usize::from(!native.refunded))?;
            if let Some(tasks) = native.planning_tasks.as_ref() {
                counts.original_tasks_pending = counts
                    .original_tasks_pending
                    .checked_add(usize::from(tasks.probe.is_some()))?
                    .checked_add(usize::from(tasks.engine.is_some()))?;
                #[cfg(target_arch = "x86_64")]
                {
                    counts.original_tasks_pending = counts
                        .original_tasks_pending
                        .checked_add(usize::from(tasks.planner_worker_pending()))?;
                }
                counts.uncertain_native_owners =
                    counts.uncertain_native_owners.checked_add(usize::from(
                        native.phase == Phase::UnknownHeld
                            || tasks.unknown
                            || tasks.probe_failure.is_some()
                            || tasks.engine_failure.is_some(),
                    ))?;
            }
        }
        Some(counts)
    }
}

/// The same pure original inputs and pre-minted operations, moved into P
/// before exposure. This is not a task, native receipt or entry permission.
#[repr(transparent)]
pub(in crate::adaptive_resources::runtime) struct PreparedPlanningTasks(PlanningTasks);
impl PreparedPlanningTasks {
    pub(in crate::adaptive_resources::runtime) fn new(
        planned: super::super::planning_probe::plan::PlanningTaskPlan,
        request: FixedPlanningProbeRequest,
    ) -> Self {
        let probe = &planned.probe_plan;
        let engine = &planned.engine_plan;
        let root_observations = [
            PlanningObservation::new(probe.version_root_member_id.uuid()),
            PlanningObservation::new(probe.document_root_member_id.uuid()),
            PlanningObservation::new(engine.version_root_member_id.uuid()),
            PlanningObservation::new(engine.dependency_root_member_id.uuid()),
        ];
        let probe_task_observation = PlanningObservation::new(probe.member_id.uuid());
        let engine_task_observation = PlanningObservation::new(engine.member_id.uuid());
        let refinement_root_observation = planned
            .refinement_arm
            .as_ref()
            .map(|arm| PlanningObservation::new(arm.root_member_id.uuid()));
        Self(PlanningTasks {
            sealed_engine_package: planned.sealed_engine_package,
            #[cfg(target_arch = "x86_64")]
            native_version: planned.native_version,
            #[cfg(target_arch = "x86_64")]
            planner_worker: planned.planner_worker,
            #[cfg(target_arch = "x86_64")]
            raw_probe_planner: planned.raw_probe_planner,
            continuous_entry_deadline: None,
            probe_observed: None,
            engine_observed: None,
            root_observations,
            refinement_root_observation,
            probe_task_observation,
            engine_task_observation,
            settlement_operation_id: Uuid::new_v4(),
            probe_plan: planned.probe_plan,
            refinement_arm: planned.refinement_arm,
            engine_plan: planned.engine_plan,
            source_member: planned.source_member,
            source_spec: Some(planned.source_spec),
            inputs: Some(request),
            source: None,
            observed_source: None,
            probe: None,
            engine: None,
            engine_failure: None,
            probe_failure: None,
            probe_report: None,
            engine_report: None,
            probe_closed: None,
            engine_closed: None,
            engine_prelaunch_close: None,
            unknown: false,
            entered: false,
            probe_join_operation: None,
            engine_join_operation: None,
            probe_never_entered: None,
            engine_never_entered: None,
            registered_unentered_graph: None,
            never_entered: None,
        })
    }
    pub(super) fn install(self, role: &mut OwnedRole) {
        assert!(
            !role.refunded && role.planning_tasks.is_none(),
            "fresh private P slot"
        );
        role.planning_tasks = Some(self.0);
    }
}

impl NodeResourceRuntime {
    #[cfg(test)]
    pub(in crate::adaptive_resources::runtime) fn planning_constructor_checkpoint(
        &self,
        owner: &OwnedPreparation,
    ) {
        tests::construction::after_private_install(owner);
    }

    pub(in crate::adaptive_resources::runtime) async fn prepare_planning_inputs(
        &self,
        owner: &OwnedPreparation,
        deadline: Instant,
    ) -> Result<(), OperationError> {
        self.resolve_preparation(owner, deadline).await?;
        let (member, mut spec) = {
            let mut bundle = owner.state.lock().await;
            let task = bundle
                .roles
                .get_mut(0)
                .and_then(|role| role.planning_tasks.as_mut())
                .ok_or(OperationError::State)?;
            if task.never_entered.is_some() {
                return Err(OperationError::State);
            }
            (task.source_member, task.source_spec.take())
        };
        // There is no cancellation point between removing the pending spec,
        // registering its original SourceCell, and restoring a rejected spec.
        if spec.is_some() {
            let result = self.queue_source_open(owner, 0, member, &mut spec);
            let mut bundle = owner.state.try_lock().map_err(|_| OperationError::State)?;
            bundle.roles[0]
                .planning_tasks
                .as_mut()
                .ok_or(OperationError::State)?
                .source_spec = spec;
            result?;
        }
        {
            let mut bundle = owner.state.lock().await;
            let role = bundle.roles.get_mut(0).ok_or(OperationError::State)?;
            let limit = role
                .planning_tasks
                .as_ref()
                .ok_or(OperationError::State)?
                .continuous_entry_deadline
                .clone();
            if let Some(limit) = limit {
                role.sources
                    .get_mut(&member)
                    .ok_or(OperationError::State)?
                    .retain_continuous_entry_deadline(limit)?;
            }
        }
        self.acquire_prepared_source(owner, 0, member, deadline)
            .await
    }

    #[cfg(any(test, feature = "fixtures"))]
    pub(in crate::adaptive_resources::runtime) async fn fixture_planning_native_gate(
        &self,
        owner: &OwnedPreparation,
        panic_after_native_return: bool,
    ) -> Result<
        crate::process::fixed_planning_engine::fixtures::FixedPlanningNativeGate,
        OperationError,
    > {
        self.validate_preparation(owner)?;
        let bundle = owner.state.lock().await;
        // Registration alone is sufficient for this diagnostic hook. Durable
        // preparation/source entry still occurs through the original APIs.
        if bundle.roles.len() != 2 || bundle.roles[0].refunded {
            return Err(OperationError::State);
        }
        let task = bundle.roles[0]
            .planning_tasks
            .as_ref()
            .ok_or(OperationError::State)?;
        if task.entered || task.unknown || task.never_entered.is_some() {
            return Err(OperationError::State);
        }
        crate::process::fixed_planning_engine::fixtures::FixedPlanningNativeGate::install(
            task.engine_plan.version_close_operation_id.uuid(),
            task.engine_plan.member_id.uuid(),
            panic_after_native_return,
        )
        .ok_or(OperationError::State)
    }

    pub(in crate::adaptive_resources::runtime) async fn collect_planning_tasks(
        &self,
        owner: &OwnedPreparation,
        deadline: Instant,
    ) -> Result<super::super::planning_probe::FixedProbeMetadataLease, OperationError> {
        self.validate_preparation(owner)?;
        let mut bundle = tokio::time::timeout_at(deadline.into(), owner.state.lock())
            .await
            .map_err(|_| OperationError::Deadline)?;
        if !bundle.installed || bundle.roles.len() != 2 {
            return Err(OperationError::State);
        }
        tracing::debug!("original planning joined its installed reservation");
        // Epoch/drain/overage gates new entry, never the join of tasks that
        // this SAME original P already registered and may have released.
        let registered = bundle.roles[0]
            .planning_tasks
            .as_ref()
            .ok_or(OperationError::State)?
            .entered;
        if !registered {
            self.eligible(&bundle)?;
        }
        let mut hold_error = None;
        let bundle_id = bundle.id;
        let cleanup_requested = bundle.roles[1]
            .planning_metadata
            .as_ref()
            .ok_or(OperationError::State)?
            .release
            .cleanup_requested
            .load(std::sync::atomic::Ordering::Acquire);
        let role = &mut bundle.roles[0];
        let task = role.planning_tasks.as_ref().ok_or(OperationError::State)?;
        if task.never_entered.is_some() || (task.unknown || cleanup_requested) && !task.entered {
            return Err(OperationError::State);
        }
        let members = [
            task.probe_plan.version_root_member_id.uuid(),
            task.probe_plan.document_root_member_id.uuid(),
            task.probe_plan.member_id.uuid(),
            task.engine_plan.version_root_member_id.uuid(),
            task.engine_plan.dependency_root_member_id.uuid(),
            task.engine_plan.member_id.uuid(),
        ];
        let refinement_member = task
            .refinement_arm
            .as_ref()
            .map(|arm| arm.root_member_id.uuid());
        for member in members.into_iter().chain(refinement_member) {
            if !role.armed.contains(&member) {
                if role.transition.is_none() {
                    start_transition(
                        &self.journal,
                        role,
                        Mutation::Arm {
                            members: vec![member],
                        },
                        Effect::Arm(member),
                        deadline,
                    )?;
                } else if role
                    .transition
                    .as_ref()
                    .is_none_or(|t| t.effect != Effect::Arm(member))
                {
                    return Err(OperationError::State);
                }
                self.finish_transition(bundle_id, role)
                    .await
                    .inspect_err(|_| {
                        tracing::debug!(
                            armed_members = role.armed.len(),
                            "original planning root arm did not settle"
                        );
                    })?;
            }
        }
        let binding = role.binding;
        let task = role.planning_tasks.as_mut().ok_or(OperationError::State)?;
        // The same original continuous cutoff closes P entry here, before
        // either latch, so a closed window settles RegisteredNeverEntered
        // instead of reaching the tasks and becoming retained uncertainty.
        if super::entry_window_closed(task.continuous_entry_deadline.as_ref(), deadline) {
            tracing::debug!("original planning cutoff closed before native entry");
            return Err(OperationError::Deadline);
        }
        if !task.entered {
            #[cfg(target_arch = "x86_64")]
            if let Some(worker) = task.planner_worker.as_mut() {
                worker.deadline = worker.deadline.min(deadline);
            }
            #[cfg(target_arch = "x86_64")]
            if let Some(raw) = task.raw_probe_planner.as_ref() {
                raw.retain_cutoff(deadline, task.continuous_entry_deadline.clone())?;
            }
            let source = role
                .sources
                .get_mut(&task.source_member)
                .ok_or(OperationError::State)?;
            let (source_lease, _, observed) = source.take_probe_lease()?;
            let request = task.inputs.take().ok_or(OperationError::State)?;
            task.source = Some(FixedPlanningSourceRequest {
                path: request.source.path.clone(),
                media_file_id: request.source.media_file_id.clone(),
                scanner_size: request.source.scanner_size,
                scanner_mtime: request.source.scanner_mtime,
            });
            task.observed_source = Some(observed.clone());
            let (probe_start, probe_wait) = tokio::sync::oneshot::channel();
            let probe_join = Uuid::new_v4();
            let engine_join = Uuid::new_v4();
            task.probe_join_operation = Some(probe_join);
            task.engine_join_operation = Some(engine_join);
            let package = task.sealed_engine_package.take();
            #[cfg(target_arch = "x86_64")]
            let native_factory = task
                .native_version
                .as_ref()
                .and_then(|selected| package.as_ref().map(|_| selected.factory.clone()));
            #[cfg(not(target_arch = "x86_64"))]
            let native_factory = None;
            let input = ProbeTaskInput {
                #[cfg(target_arch = "x86_64")]
                native_version: task.native_version.take(),
                #[cfg(target_arch = "x86_64")]
                raw_probe_planner: task.raw_probe_planner.clone(),
                continuous_entry_deadline: task.continuous_entry_deadline.clone(),
                binding,
                member: task.probe_plan.member_id.uuid(),
                join_operation: probe_join,
                source: source_lease,
                observed,
                request,
                version_close: task.probe_plan.version_close_operation_id.uuid(),
                document_close: task.probe_plan.document_close_operation_id.uuid(),
                refinement_close: task
                    .refinement_arm
                    .as_ref()
                    .map(|arm| arm.root_close_operation_id.uuid()),
                deadline,
            };
            task.probe = Some(tokio::spawn(original_probe_task(
                Some(input),
                Some(probe_wait),
            )));
            let boot = match &self.owner.os_boot {
                crate::resource_custody::BootIdentity::Known { value, .. } => Some(*value),
                _ => None,
            };
            let (engine_start, engine_wait) = tokio::sync::oneshot::channel();
            task.engine = Some(tokio::spawn(original_engine_task(
                Some(EngineTaskInput {
                    package,
                    native_factory,
                    continuous_entry_deadline: task.continuous_entry_deadline.clone(),
                    plan: task.engine_plan.clone(),
                    boot,
                    deadline,
                    binding,
                    join_operation: engine_join,
                }),
                Some(engine_wait),
            )));
            task.entered = true;
            // Both handles are now original retained book members. Neither
            // source, process, image nor parser can enter before this point.
            #[cfg(test)]
            tests::stages::before_registered_entry(task.engine_plan.member_id.uuid()).await;
            let probe_released = self
                .release_native_entry(
                    binding,
                    task.continuous_entry_deadline.as_ref(),
                    probe_start,
                )
                .is_ok();
            #[cfg(test)]
            tests::stages::between_registered_entries(task.engine_plan.member_id.uuid()).await;
            let engine_released = self
                .release_native_entry(
                    binding,
                    task.continuous_entry_deadline.as_ref(),
                    engine_start,
                )
                .is_ok();
            tracing::debug!(
                probe_released,
                engine_released,
                "original planning native latches resolved"
            );
            if !probe_released || !engine_released {
                // Each failed release drops only its own unopened sender.
                // An earlier sibling may already own native work: retain and
                // join BOTH original handles below before reporting refusal.
                task.unknown = true;
                hold_error = self
                    .retain_planning_uncertainty(binding)
                    .err()
                    .or(hold_error);
            }
        }
        if let Some(original) = task.probe.as_mut() {
            let joined = tokio::time::timeout_at(deadline.into(), original)
                .await
                .map_err(|_| {
                    tracing::debug!("original planning probe join timed out");
                    OperationError::Deadline
                })?;
            task.probe = None;
            let native = match joined {
                Ok(ProbeTaskOutcome::Native(Ok(native))) => Some(native),
                Ok(ProbeTaskOutcome::NeverEntered(absent))
                    if absent.binding == binding
                        && absent.member == task.probe_plan.member_id.uuid()
                        && Some(absent.join_operation) == task.probe_join_operation =>
                {
                    task.probe_never_entered = Some(JoinedPlanningTaskNeverEntered(absent));
                    None
                }
                Ok(ProbeTaskOutcome::Native(Err(failure))) => {
                    #[cfg(all(test, feature = "fixtures"))]
                    eprintln!(
                        "original planning probe native failure: {:?}",
                        failure.error
                    );
                    tracing::warn!(reason = ?failure.error.fallback_reason(), "original planning probe failed; retaining native owners for cleanup");
                    task.probe_failure = Some(failure);
                    task.unknown = true;
                    hold_error = self
                        .retain_planning_uncertainty(binding)
                        .err()
                        .or(hold_error);
                    None
                }
                _ => {
                    task.unknown = true;
                    hold_error = self
                        .retain_planning_uncertainty(binding)
                        .err()
                        .or(hold_error);
                    None
                }
            };
            if let Some(native) = native {
                if task.probe_plan.source_member_id.uuid() != task.source_member {
                    return Err(OperationError::State);
                }
                let known = FixedProbeKnownClosed::from_joined_original(
                    native,
                    &task.probe_plan,
                    task.refinement_arm.as_ref(),
                    task.observed_source
                        .as_deref()
                        .ok_or(OperationError::State)?,
                )
                .inspect_err(|error| {
                    tracing::debug!("original planning probe closure did not verify");
                    #[cfg(all(test, feature = "fixtures"))]
                    eprintln!("original planning probe completion proof refused: {error:?}");
                    #[cfg(not(all(test, feature = "fixtures")))]
                    let _ = error;
                })?;
                let (report, closure) = known.split();
                task.probe_observed = Some(v2::FixedProbeDiscoverTaskObservedV1 {
                    task: task.probe_plan.clone(),
                    executable_object_version: report.executable_object_version.clone(),
                    executable_sha256: report.executable_sha256.clone(),
                    build_digest: report.build_digest.clone(),
                });
                task.probe_report = Some(report);
                task.probe_closed = Some(closure);
                tracing::debug!("original planning probe closed");
                #[cfg(test)]
                tests::stages::probe_joined(task.engine_plan.member_id.uuid());
            }
        }
        if let Some(original) = task.engine.as_mut() {
            // Refuse an unencodable audit plan before awaiting/taking the
            // SAME original task. Even an impossible admitted-plan defect
            // must leave its JoinHandle and native custody installed.
            let plan_sha256 = v2::engine_task_plan_sha256(&task.engine_plan)?;
            let joined = tokio::time::timeout_at(deadline.into(), original)
                .await
                .map_err(|_| {
                    tracing::debug!("original planning engine join timed out");
                    OperationError::Deadline
                })?;
            task.engine = None;
            let native = match joined {
                Ok(EngineTaskOutcome::Native(Ok(native))) => Some(native),
                Ok(EngineTaskOutcome::NeverEntered(absent))
                    if absent.binding == binding
                        && absent.member == task.engine_plan.member_id.uuid()
                        && Some(absent.join_operation) == task.engine_join_operation =>
                {
                    task.engine_never_entered = Some(JoinedPlanningTaskNeverEntered(absent));
                    None
                }
                Ok(EngineTaskOutcome::Native(Err(mut failure))) => {
                    tracing::debug!(
                        phase = ?failure.phase,
                        kind = ?failure.error.kind(),
                        "original planning engine failed; retaining native owners for cleanup"
                    );
                    #[cfg(all(test, feature = "fixtures"))]
                    eprintln!(
                        "original planning engine native failure: phase={:?}, error={:?}",
                        failure.phase, failure.error
                    );
                    if let Some(close) = failure
                        .take_prelaunch_close()
                        .filter(|_| task.probe_closed.is_some() && task.probe_observed.is_some())
                    {
                        task.engine_prelaunch_close = Some(close);
                    } else {
                        task.engine_failure = Some(failure);
                        task.unknown = true;
                        hold_error = self
                            .retain_planning_uncertainty(binding)
                            .err()
                            .or(hold_error);
                    }
                    None
                }
                _ => {
                    task.unknown = true;
                    hold_error = self
                        .retain_planning_uncertainty(binding)
                        .err()
                        .or(hold_error);
                    None
                }
            };
            if let Some(native) = native {
                let known =
                    FixedEngineKnownClosed::from_joined_original(native, task.engine_plan.clone())
                        .inspect_err(|_| {
                            tracing::debug!("original planning engine closure did not verify");
                        })?;
                let (report, closure) = known.split();
                task.engine_observed = Some(v2::FixedPlanningEngineTaskObservedV2 {
                    member_id: task.engine_plan.member_id,
                    plan_sha256,
                    used_file_slots: u16::try_from(closure.used_file_slots())
                        .map_err(|_| OperationError::State)?,
                    media_digest: closure.media_digest().to_owned(),
                });
                task.engine_report = Some(report);
                task.engine_closed = Some(closure);
                tracing::debug!("original planning engine closed");
            }
        }
        // An uncertain sibling cannot justify discarding or replacing the
        // other original task. Join any retained handles above, but never
        // turn partial completion into a successful planning report.
        if task.unknown {
            // A probe whose image was refused (a dynamically linked FFprobe,
            // say) is this node's media tools refusing the plan, not an unknown
            // runtime state. Only that refusal is typed: an I/O fault while
            // identifying the probe may be transient and stays `State`. The
            // native owners above stay retained for cleanup either way.
            return Err(hold_error.unwrap_or_else(|| {
                match task.probe_failure.as_ref().map(|failure| &failure.error) {
                    Some(error @ crate::process::fixed_probe::DecodeFactError::ProbeImage(_)) => {
                        OperationError::Planning(error.clone())
                    }
                    _ => OperationError::State,
                }
            }));
        }
        if task.engine_prelaunch_close.is_some() {
            // A positively closed probe alone cannot publish a planning report.
            task.probe_report = None;
            task.source = None;
            return Err(OperationError::State);
        }
        let probe = task.probe_report.take().ok_or(OperationError::State)?;
        let engine = task.engine_report.take().ok_or(OperationError::State)?;
        let source = task.source.take().ok_or(OperationError::State)?;
        let metadata = bundle.roles[1]
            .planning_metadata
            .as_mut()
            .ok_or(OperationError::State)?;
        metadata.install(probe, engine, source)
    }

    #[cfg(target_arch = "x86_64")]
    pub(in crate::adaptive_resources::runtime) async fn run_planning_worker(
        &self,
        owner: &OwnedPreparation,
        input: std::fs::File,
        deadline: Instant,
    ) -> Result<[u8; super::super::planning_probe::PLANNER_WORKER_REPLY_BYTES], OperationError>
    {
        type NoRecipeWriter = fn(&mut dyn std::io::Write) -> std::io::Result<()>;
        match self
            .run_post_probe_planner(owner, deadline, Some(input), None::<NoRecipeWriter>)
            .await?
        {
            PostProbeReply::Comparison(reply) => Ok(reply),
            PostProbeReply::Recipe(_) => Err(OperationError::State),
        }
    }

    #[cfg(target_arch = "x86_64")]
    pub(in crate::adaptive_resources::runtime) async fn run_planning_recipe(
        &self,
        owner: &OwnedPreparation,
        deadline: Instant,
        write_recipe: impl FnOnce(&mut dyn std::io::Write) -> std::io::Result<()> + Send,
    ) -> Result<Vec<u8>, OperationError> {
        match self
            .run_post_probe_planner(owner, deadline, None, Some(write_recipe))
            .await?
        {
            PostProbeReply::Recipe(reply) => Ok(reply),
            PostProbeReply::Comparison(_) => Err(OperationError::State),
        }
    }

    #[cfg(target_arch = "x86_64")]
    async fn run_post_probe_planner<W>(
        &self,
        owner: &OwnedPreparation,
        deadline: Instant,
        input: Option<std::fs::File>,
        write_recipe: Option<W>,
    ) -> Result<PostProbeReply, OperationError>
    where
        W: FnOnce(&mut dyn std::io::Write) -> std::io::Result<()> + Send,
    {
        self.validate_preparation(owner)?;
        let mut bundle = tokio::time::timeout_at(deadline.into(), owner.state.lock())
            .await
            .map_err(|_| OperationError::Deadline)?;
        if !bundle.installed || bundle.roles.len() != 2 {
            return Err(OperationError::State);
        }
        let metadata = bundle.roles[1]
            .planning_metadata
            .as_ref()
            .ok_or(OperationError::State)?;
        if !metadata.has_live_payload()
            || metadata
                .release
                .cleanup_requested
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(OperationError::State);
        }
        let role = &mut bundle.roles[0];
        if role.refunded || role.phase != Phase::AcquisitionPossible || role.transition.is_some() {
            return Err(OperationError::State);
        }
        let tasks = role.planning_tasks.as_mut().ok_or(OperationError::State)?;
        // In the existing journal the original native roots are already
        // durably armed and LiveOnly. Keep their observations uncommitted
        // until this additional live-only custody has positively closed.
        if tasks.native_state() != PlanningNativeState::Joined
            || tasks
                .root_observations
                .iter()
                .any(|observation| observation.committed)
            || tasks
                .refinement_root_observation
                .is_some_and(|observation| observation.committed)
            || tasks.probe_task_observation.committed
            || tasks.engine_task_observation.committed
        {
            return Err(OperationError::State);
        }
        if write_recipe.is_some()
            && !tasks
                .raw_probe_planner
                .as_ref()
                .is_some_and(RawProbePlanner::document_replied)
        {
            return Err(OperationError::State);
        }
        let worker = tasks.planner_worker.as_mut().ok_or(OperationError::State)?;
        if worker.attempted || worker.requires_recipe != write_recipe.is_some() {
            return Err(OperationError::State);
        }
        let continuous = tasks.continuous_entry_deadline.as_ref();
        let mut deadline = deadline.min(worker.deadline);
        if let Some(continuous) = continuous {
            deadline = deadline.min(
                continuous
                    .monotonic_cutoff()
                    .map_err(|_| OperationError::Deadline)?,
            );
        }
        if super::entry_window_closed(continuous, deadline) {
            return Err(OperationError::Deadline);
        }

        // Registration and gate are synchronous under the original P lock.
        // Everything after that borrows the original slot; a dropped waiter
        // cannot take a live child or inherited file out of the supervisor.
        worker.attempted = true;
        worker.original = Some(Box::new(SealedPlannerWorker::new(input, worker.pipe_ids)));
        let (enter, mut entry) = tokio::sync::oneshot::channel();
        self.release_native_entry(role.binding, continuous, enter)?;
        entry.try_recv().map_err(|_| OperationError::State)?;
        let original = worker.original.as_mut().ok_or(OperationError::State)?;
        let result = if let Some(write_request) = write_recipe {
            original
                .run_recipe(&worker.factory, deadline, continuous, write_request)
                .await
                .map(PostProbeReply::Recipe)
        } else {
            original
                .run(&worker.factory, deadline, continuous)
                .await
                .map(PostProbeReply::Comparison)
        };
        match result {
            Ok(reply) => {
                worker.original = None;
                Ok(reply)
            }
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                Err(OperationError::Deadline)
            }
            Err(error) => Err(OperationError::Physical(error)),
        }
    }

    async fn retry_planning_native_failures(
        &self,
        owner: &OwnedPreparation,
        deadline: Instant,
    ) -> Result<(), OperationError> {
        self.validate_preparation(owner)?;
        let mut bundle = tokio::time::timeout_at(deadline.into(), owner.state.lock())
            .await
            .map_err(|_| OperationError::Deadline)?;
        let Some(tasks) = bundle
            .roles
            .first_mut()
            .and_then(|role| role.planning_tasks.as_mut())
        else {
            return Ok(());
        };
        // Both futures borrow the original stored owners. Joining them here
        // launches no new job and prevents one permanently uncertain sibling
        // from starving the other's actual cleanup on every maintenance pass.
        // Successful cleanup retains the charge and private close evidence.
        match (tasks.engine_failure.as_mut(), tasks.probe_failure.as_mut()) {
            (Some(engine), Some(probe)) => {
                let (engine, probe) = tokio::join!(
                    engine.retry_cleanup(deadline),
                    probe.retry_cleanup(deadline)
                );
                engine.and(probe)?;
            }
            (Some(engine), None) => engine.retry_cleanup(deadline).await?,
            (None, Some(probe)) => probe.retry_cleanup(deadline).await?,
            (None, None) => {}
        }
        Ok(())
    }

    /// Called from the existing transcode maintenance pass. This never enters
    /// new native work. The cursor avoids one unknown owner starving others.
    /// An uncertain prepare of ANY producer is resolved first: until then the
    /// journal refuses every new one.
    pub async fn maintain_planning_cleanup(&self, deadline: Instant) {
        self.resolve_uncertain_prepares(deadline).await;
        let mut first = None;
        for _ in 0..8 {
            if Instant::now() >= deadline {
                break;
            }
            let selected = (|| {
                let mut book = self.operations.lock().ok()?;
                let eligible = |(id, state): &(&Uuid, &Arc<AsyncMutex<Bundle>>)| {
                    if book.direct_only(id) {
                        return false;
                    }
                    state.try_lock().ok().is_some_and(|bundle| {
                        bundle
                            .roles
                            .get(1)
                            .and_then(|role| role.planning_metadata.as_ref())
                            .is_some_and(|metadata| {
                                metadata
                                    .release
                                    .cleanup_requested
                                    .load(std::sync::atomic::Ordering::Acquire)
                            })
                    })
                };
                let selected = book
                    .bundles
                    .iter()
                    .filter(|(id, _)| book.planning_cursor.is_none_or(|cursor| **id > cursor))
                    .find(eligible)
                    .or_else(|| book.bundles.iter().find(eligible))
                    .map(|(id, state)| (*id, Arc::clone(state)));
                if let Some((id, _)) = selected.as_ref() {
                    book.planning_cursor = Some(*id);
                }
                selected
            })();
            let Some((id, state)) = selected else {
                break;
            };
            if first == Some(id) {
                break;
            }
            first.get_or_insert(id);
            let mut selection = Some(OwnedPreparation {
                ledger: self.ledger.id,
                id,
                state,
            });
            let owner = selection.as_ref().expect("selected original preparation");
            let known_closed = {
                let Ok(bundle) = tokio::time::timeout_at(deadline.into(), owner.state.lock()).await
                else {
                    continue;
                };
                let Some(metadata) = bundle
                    .roles
                    .get(1)
                    .and_then(|role| role.planning_metadata.as_ref())
                else {
                    continue;
                };
                Arc::clone(&metadata.release.known_closed)
            };
            // Original tasks keep their own native deadline. Joining them
            // here does not launch, abort or replace a job after cancellation.
            let _ = self.collect_planning_tasks(owner, deadline).await;
            let _ = self.retry_planning_native_failures(owner, deadline).await;
            if self.finish_planning_native(owner, deadline).await.is_err()
                || self
                    .queue_planning_metadata_close(owner, deadline)
                    .await
                    .is_err()
            {
                continue;
            }
            if self
                .finish_planning_metadata_close(&mut selection, 1, deadline)
                .await
                .is_ok()
            {
                known_closed.store(true, std::sync::atomic::Ordering::Release);
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
