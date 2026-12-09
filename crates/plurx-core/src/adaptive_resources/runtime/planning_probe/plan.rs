//! Pure, pre-entry P/M admission for the selected fixed Linux probe. The
//! configured program strings and scanner facts are plans, not open handles
//! or executable identity. Every native original owner is named before the
//! first per-start source or program lookup.
use super::super::NodeResourceRuntime;
use super::*;
use crate::adaptive_resources::runtime::operations::planning_collector::fixed_planning_native_profile;
use crate::adaptive_resources::runtime::operations::planning_settlement::planning_retained_structural_bytes;
use crate::adaptive_resources::runtime::operations::planning_tasks::planning_task_frame_bytes;
use crate::adaptive_resources::runtime::operations::plans::{
    FixedProbeDiscoverPlan, SourceCopyOwner, SourceCopyPlan, TypedGraphPlan, TypedMemberPlan,
};
use crate::adaptive_resources::runtime::operations::source_files::SourceOpenSpec;
use crate::adaptive_resources::{
    FamilyDemand, FamilyRole, FamilyRoleDemand, MemoryClaim, ResourceVector, WorkloadDemand,
};
use crate::process::fixed_planning_engine::package::FixedEnginePackage;
use crate::process::observation::Metric;
use crate::resource_custody::{codec_v2 as v2, Adapter, MemberKind, PlannedMember, RecoveryMethod};
#[cfg(target_arch = "x86_64")]
use crate::{
    adaptive_resources::ContainedProducerBound,
    process::{
        containment::NativeDomainLimits,
        fixed_planning_engine::native::{
            planner_worker_projection, RawProbePlanner, ENGINE_LEAF_MEMORY, ENGINE_LEAF_TASKS,
            PLANNER_WORKER_LIMITS,
        },
    },
};
use std::time::Instant;

// Report admission quota, enforced against actual report capacities at
// install. Not an assertion of native peak RSS; P records UnknownPeak.
const REPORT_STORAGE_ALLOWANCE_BYTES: u64 = 256 * 1024 * 1024;

pub(in crate::adaptive_resources::runtime) struct PlanningTaskPlan {
    pub(in crate::adaptive_resources::runtime) source_member: Uuid,
    pub(in crate::adaptive_resources::runtime) source_spec: SourceOpenSpec,
    pub(in crate::adaptive_resources::runtime) probe_plan: v2::FixedProbeDiscoverTaskV1,
    pub(in crate::adaptive_resources::runtime) refinement_arm:
        Option<v2::FixedProbeRefinementArmV2>,
    pub(in crate::adaptive_resources::runtime) engine_plan: v2::FixedPlanningEngineTaskV1,
    pub(in crate::adaptive_resources::runtime) sealed_engine_package:
        Option<Arc<FixedEnginePackage>>,
    #[cfg(target_arch = "x86_64")]
    pub(in crate::adaptive_resources::runtime) native_version:
        Option<crate::process::fixed_probe::VersionNativeLaunch>,
    #[cfg(target_arch = "x86_64")]
    pub(in crate::adaptive_resources::runtime) planner_worker:
        Option<super::super::operations::planning_tasks::PlannedPlannerWorker>,
    #[cfg(target_arch = "x86_64")]
    pub(in crate::adaptive_resources::runtime) raw_probe_planner:
        Option<crate::process::fixed_planning_engine::native::RawProbePlanner>,
}

// All callers in this module precede the single initialized preparation
// below. Its returned errors must retain their own post-reservation meaning.
fn invalid() -> OperationError {
    OperationError::BeforeReservation(super::super::operations::PreReservationRefusal::Admission(
        crate::adaptive_resources::AdmissionRefusal::InvalidBundle,
    ))
}
fn before_reservation_error(error: OperationError) -> OperationError {
    match error {
        OperationError::BeforeReservation(_) => error,
        _ => invalid(),
    }
}
fn id() -> Result<v2::Id, OperationError> {
    v2::Id::new(Uuid::new_v4()).map_err(|_| invalid())
}
fn add(values: impl IntoIterator<Item = u64>) -> Result<u64, OperationError> {
    values.into_iter().try_fold(0u64, |sum, value| {
        sum.checked_add(value).ok_or_else(invalid)
    })
}
fn multiply(value: u64, count: u64) -> Result<u64, OperationError> {
    value.checked_mul(count).ok_or_else(invalid)
}
fn allocation(owner_id: v2::Id, memory_bytes: u64, handles: u64) -> v2::OwnerAllocation {
    v2::OwnerAllocation {
        owner_id,
        memory_bytes,
        handles,
    }
}
fn slot(member_id: v2::Id, owned_by: Option<v2::Id>, depends_on: Vec<v2::Id>) -> v2::MemberSlot {
    v2::MemberSlot {
        member_id,
        owned_by,
        depends_on,
        protected_paths: vec![],
    }
}

#[cfg(target_arch = "x86_64")]
fn contained_engine_bound(
    runtime: &NodeResourceRuntime,
    version: NativeDomainLimits,
    document: NativeDomainLimits,
    arm_hevc_configuration: bool,
) -> Option<ContainedProducerBound> {
    let source_roots = 1 + u32::from(arm_hevc_configuration);
    let memory = document
        .memory_bytes()
        .checked_mul(u64::from(source_roots))?
        .checked_add(version.memory_bytes())?
        .checked_add(ENGINE_LEAF_MEMORY.checked_mul(2)?)?;
    let tasks = document
        .tasks()
        .checked_mul(source_roots)?
        .checked_add(version.tasks())?
        .checked_add(ENGINE_LEAF_TASKS.checked_mul(2)?)?;
    runtime.fixed_planning_native_bound(NativeDomainLimits::new(memory, tasks).ok()?)
}

#[cfg(target_arch = "x86_64")]
fn extend_planning_bound(
    runtime: &NodeResourceRuntime,
    contained: ContainedProducerBound,
    memory: u64,
    tasks: u32,
) -> Option<ContainedProducerBound> {
    runtime.fixed_planning_native_bound(
        NativeDomainLimits::new(
            contained.memory_bytes().checked_add(memory)?,
            u32::try_from(contained.tasks()).ok()?.max(tasks),
        )
        .ok()?,
    )
}

#[cfg(target_arch = "x86_64")]
impl NodeResourceRuntime {
    /// Whether startup supplied the native roots and installed engine inventory
    /// needed by an ordinary whole-planner offer. The original worker still
    /// checks live capacity and verifies the exact executables before entry.
    pub fn whole_planner_capable(&self, arm_hevc_configuration: bool) -> bool {
        let project = || {
            self.mount_namespace_inode?;
            self.fixed_planning_engine_package()?;
            let contained = contained_engine_bound(
                self,
                self.adaptive_planning_version_limits()?,
                self.adaptive_planning_document_limits()?,
                arm_hevc_configuration,
            )?;
            planner_worker_projection(true)?;
            let (memory, tasks) = PLANNER_WORKER_LIMITS;
            self.fixed_planning_native_bound(NativeDomainLimits::new(memory, tasks).ok()?)?;
            let contained = extend_planning_bound(self, contained, memory, tasks)?;
            let (memory, _, _) = RawProbePlanner::projection(arm_hevc_configuration)?;
            self.fixed_planning_native_bound(NativeDomainLimits::new(memory, 1).ok()?)?;
            extend_planning_bound(self, contained, memory, 1)
        };
        project().is_some()
    }
}

pub(in crate::adaptive_resources::runtime) fn prepare(
    runtime: &Arc<NodeResourceRuntime>,
    request: FixedPlanningProbeRequest,
    deadline: Instant,
) -> Result<FixedPlanningProbeOwner, OperationError> {
    prepare_selected(
        runtime,
        request,
        deadline,
        #[cfg(target_arch = "x86_64")]
        None,
        #[cfg(target_arch = "x86_64")]
        PlannerWorkerSelection::Disabled,
    )
}

pub(in crate::adaptive_resources::runtime) fn prepare_selected(
    runtime: &Arc<NodeResourceRuntime>,
    request: FixedPlanningProbeRequest,
    deadline: Instant,
    #[cfg(target_arch = "x86_64")] native_version: Option<
        crate::process::fixed_probe::VersionNativeLaunch,
    >,
    #[cfg(target_arch = "x86_64")] worker_selection: PlannerWorkerSelection,
) -> Result<FixedPlanningProbeOwner, OperationError> {
    let arm_hevc_configuration = request.prearm_hevc_configuration;
    prepare_with_refinement(
        runtime,
        request,
        deadline,
        arm_hevc_configuration,
        #[cfg(target_arch = "x86_64")]
        native_version,
        #[cfg(target_arch = "x86_64")]
        worker_selection,
    )
}

fn prepare_with_refinement(
    runtime: &Arc<NodeResourceRuntime>,
    request: FixedPlanningProbeRequest,
    deadline: Instant,
    arm_hevc_configuration: bool,
    #[cfg(target_arch = "x86_64")] native_version: Option<
        crate::process::fixed_probe::VersionNativeLaunch,
    >,
    #[cfg(target_arch = "x86_64")] worker_selection: PlannerWorkerSelection,
) -> Result<FixedPlanningProbeOwner, OperationError> {
    if !cfg!(target_os = "linux")
        || Instant::now() >= deadline
        || !request.source.path.is_absolute()
        || request.source.scanner_size < 0
        || request.source.media_file_id.is_empty()
        || request.recipe_source_binding.is_empty()
        || request.probe_program_locator.is_empty()
        || request.ffmpeg_program.is_empty()
        || request.application_metadata_bytes == 0
        || request.source.media_file_id.len() > 4096
        || request.recipe_source_binding.len() > 4096
        || request.probe_program_locator.len() > 4096
        || request.ffmpeg_program.len() > 4096
        || request.probe_program_locator.contains('\0')
        || request.ffmpeg_program.contains('\0')
    {
        return Err(invalid());
    }
    let path = request.source.path.to_str().ok_or_else(invalid)?;
    if path.len() > 4096 {
        return Err(invalid());
    }
    // This observation was captured at NodeResourceRuntime startup. A
    // per-request /proc stat here would itself be uncharged native planning.
    let mount_namespace = runtime.mount_namespace_inode.ok_or_else(invalid)?;
    let profile = fixed_planning_native_profile(arm_hevc_configuration);
    #[cfg(target_arch = "x86_64")]
    let select_sealed_engine = native_version.is_some();
    #[cfg(not(target_arch = "x86_64"))]
    let select_sealed_engine = false;
    let sealed_engine_package = select_sealed_engine
        .then(|| runtime.fixed_planning_engine_package())
        .flatten();
    let source_member = id()?;
    let probe_version_root = id()?;
    let probe_document_root = id()?;
    let engine_version_root = id()?;
    let engine_dependency_root = id()?;
    let source_parent_copy = id()?;
    let source_child_copy = id()?;
    let source_acquisition = id()?;
    let document_root_acquisition = id()?;
    let refinement_arm = if arm_hevc_configuration {
        Some(v2::FixedProbeRefinementArmV2 {
            root_member_id: id()?,
            root_close_operation_id: id()?,
            source_child_owner_id: id()?,
            source_child_close_operation_id: id()?,
            stdout_owner_id: id()?,
            stdout_close_operation_id: id()?,
            diagnostic_owner_id: id()?,
            diagnostic_close_operation_id: id()?,
        })
    } else {
        None
    };
    let mut source = FixedProbeDiscoverPlan {
        hevc_configuration: arm_hevc_configuration,
        holder_id: id()?,
        media_file_id: request.source.media_file_id.clone(),
        recipe_source_binding: request.recipe_source_binding.clone(),
        absolute_path: path.to_owned(),
        scanner_size: request.source.scanner_size,
        scanner_mtime: request.source.scanner_mtime,
        filesystem_domain: v2::FilesystemDomain {
            platform: v2::FilesystemPlatform::Linux,
            domain_id: id()?,
            daemon_owner_id: v2::Id::new(runtime.owner.owner_id).map_err(|_| invalid())?,
            os_boot: runtime.owner.os_boot.clone(),
            mount_namespace: v2::NativeValue::Known {
                value: mount_namespace,
            },
        },
        copies: vec![
            SourceCopyPlan {
                copy_id: source_parent_copy,
                owner: SourceCopyOwner::LocalSourceCell,
                acquisition_operation_id: source_acquisition,
                parent_copy_id: None,
            },
            SourceCopyPlan {
                copy_id: source_child_copy,
                owner: SourceCopyOwner::LocalRoot {
                    root_member_id: probe_document_root,
                },
                acquisition_operation_id: document_root_acquisition,
                parent_copy_id: Some(source_parent_copy),
            },
        ],
    };
    if let Some(refinement) = &refinement_arm {
        source.copies.push(SourceCopyPlan {
            copy_id: id()?,
            owner: SourceCopyOwner::LocalRoot {
                root_member_id: refinement.root_member_id,
            },
            acquisition_operation_id: id()?,
            parent_copy_id: Some(source_parent_copy),
        });
    }
    let source_spec = SourceOpenSpec {
        path: request.source.path.clone(),
        scanner_size: request.source.scanner_size,
        scanner_mtime: request.source.scanner_mtime,
        expected_sha256: None,
    };
    let probe_task_member = id()?;
    let image_owner = id()?;
    let snapshot_owner = id()?;
    let source_child_owner = id()?;
    let version_stdout_owner = id()?;
    let document_stdout_owner = id()?;
    let document_stderr_owner = id()?;
    let mut probe_plan = v2::FixedProbeDiscoverTaskV1 {
        version: 1,
        member_id: probe_task_member,
        source_member_id: source_member,
        version_root_member_id: probe_version_root,
        document_root_member_id: probe_document_root,
        version_close_operation_id: id()?,
        document_close_operation_id: id()?,
        media_file_id: request.source.media_file_id.clone(),
        recipe_source_binding: request.recipe_source_binding.clone(),
        configured_locator: request.probe_program_locator.clone(),
        image_owner_id: image_owner,
        image_close_operation_id: id()?,
        snapshot_owner_id: snapshot_owner,
        snapshot_close_operation_id: id()?,
        source_child_owner_id: source_child_owner,
        source_child_close_operation_id: id()?,
        version_stdout_owner_id: version_stdout_owner,
        version_stdout_close_operation_id: id()?,
        stdout_owner_id: document_stdout_owner,
        stdout_close_operation_id: id()?,
        diagnostic_owner_id: document_stderr_owner,
        diagnostic_close_operation_id: id()?,
        inventory: v2::IoInventory {
            pending_io: vec![
                allocation(image_owner, 0, 1),
                allocation(snapshot_owner, profile.max_probe_image_bytes, 1),
                allocation(source_child_owner, 0, 1),
            ],
            buffers: vec![],
            readers: vec![
                allocation(version_stdout_owner, 0, 1),
                allocation(document_stdout_owner, 0, 1),
                allocation(document_stderr_owner, 0, 1),
            ],
        },
    };
    if let Some(refinement) = &refinement_arm {
        probe_plan
            .inventory
            .pending_io
            .push(allocation(refinement.source_child_owner_id, 0, 1));
        probe_plan.inventory.readers.extend([
            allocation(refinement.stdout_owner_id, 0, 1),
            allocation(refinement.diagnostic_owner_id, 0, 1),
        ]);
    }
    let engine_task_member = id()?;
    let engine_version_stdout = id()?;
    let engine_version_stderr = id()?;
    let engine_dependency_stdout = id()?;
    let engine_dependency_stderr = id()?;
    let hash_buffer = id()?;
    let file_slots = (0..v2::FIXED_PLANNING_ENGINE_MAX_OBJECTS)
        .map(|_| {
            Ok(v2::FixedPlanningEngineFileSlotV1 {
                owner_id: id()?,
                close_operation_id: id()?,
            })
        })
        .collect::<Result<Vec<_>, OperationError>>()?;
    let engine_plan = v2::FixedPlanningEngineTaskV1 {
        version: 1,
        member_id: engine_task_member,
        version_root_member_id: engine_version_root,
        dependency_root_member_id: engine_dependency_root,
        version_close_operation_id: id()?,
        dependency_close_operation_id: id()?,
        configured_ffmpeg_locator: request.ffmpeg_program.clone(),
        dependency_tool_locator: sealed_engine_package
            .as_ref()
            .map(|package| package.interpreter().to_str().ok_or_else(invalid))
            .transpose()?
            .unwrap_or("ldd")
            .to_owned(),
        file_slots,
        version_stdout_owner_id: engine_version_stdout,
        version_stdout_close_operation_id: id()?,
        version_diagnostic_owner_id: engine_version_stderr,
        version_diagnostic_close_operation_id: id()?,
        dependency_stdout_owner_id: engine_dependency_stdout,
        dependency_stdout_close_operation_id: id()?,
        dependency_diagnostic_owner_id: engine_dependency_stderr,
        dependency_diagnostic_close_operation_id: id()?,
        hash_buffer_owner_id: hash_buffer,
        hash_buffer_close_operation_id: id()?,
        inventory: v2::IoInventory {
            pending_io: Vec::new(),
            buffers: vec![allocation(hash_buffer, profile.engine_hash_buffer_bytes, 0)],
            readers: vec![
                allocation(engine_version_stdout, 0, 1),
                allocation(engine_version_stderr, 0, 1),
                allocation(engine_dependency_stdout, 0, 1),
                allocation(engine_dependency_stderr, 0, 1),
            ],
        },
    };
    let mut engine_plan = engine_plan;
    engine_plan.inventory.pending_io = engine_plan
        .file_slots
        .iter()
        .map(|file| allocation(file.owner_id, 0, 1))
        .collect();

    // M charges the report quota (checked against actual capacities at
    // install), the application partition, and the structural bound of the
    // bookkeeping that survives P's refund (asserted before P settles). None
    // of these pretends to bound native parser or process RSS.
    let application_bytes =
        u64::try_from(request.application_metadata_bytes).map_err(|_| invalid())?;
    let book_structural_bytes = planning_retained_structural_bytes().ok_or_else(invalid)?;
    let metadata_bytes = add([
        REPORT_STORAGE_ALLOWANCE_BYTES,
        book_structural_bytes,
        application_bytes,
    ])?;
    usize::try_from(metadata_bytes).map_err(|_| invalid())?;
    let metadata_member = id()?;
    let metadata = v2::FixedProbeMetadataV1 {
        version: 1,
        member_id: metadata_member,
        metadata_id: id()?,
        retained_memory_bytes: metadata_bytes,
    };

    #[cfg(target_arch = "x86_64")]
    let (native_version_bytes, native_version_handles, native_version_extra_tasks) =
        match native_version.as_ref() {
            Some(version) => {
                let (bytes, handles) =
                    crate::process::fixed_probe::version_containment_projection(version.limits)
                        .ok_or_else(invalid)?;
                let tasks = u64::from(version.limits.tasks() - 1);
                if let Some(document) = version.document_limits {
                    let (source_bytes, source_handles) =
                        crate::process::fixed_probe::document_containment_projection(document)
                            .ok_or_else(invalid)?;
                    let source_roots = 1 + u64::from(arm_hevc_configuration);
                    (
                        add([bytes, multiply(source_bytes, source_roots)?])?,
                        add([handles, multiply(source_handles, source_roots)?])?,
                        add([
                            tasks,
                            multiply(u64::from(document.tasks() - 1), source_roots)?,
                        ])?,
                    )
                } else {
                    (bytes, handles, tasks)
                }
            }
            None => (0, 0, 0),
        };
    #[cfg(not(target_arch = "x86_64"))]
    let (native_version_bytes, native_version_handles, native_version_extra_tasks) = (0, 0, 0);
    #[cfg(target_arch = "x86_64")]
    let (sealed_engine_bytes, sealed_engine_handles, sealed_engine_extra_tasks) =
        if sealed_engine_package.is_some() {
            crate::process::fixed_planning_engine::native::planning_projection()
        } else {
            (0, 0, 0)
        };
    #[cfg(not(target_arch = "x86_64"))]
    let (sealed_engine_bytes, sealed_engine_handles, sealed_engine_extra_tasks) = (0, 0, 0);
    #[cfg(target_arch = "x86_64")]
    let contained_planning = if sealed_engine_package.is_some() {
        native_version.as_ref().and_then(|selected| {
            contained_engine_bound(
                runtime,
                selected.limits,
                selected.document_limits?,
                arm_hevc_configuration,
            )
        })
    } else {
        None
    };
    #[cfg(not(target_arch = "x86_64"))]
    let contained_planning = None;
    #[cfg(target_arch = "x86_64")]
    let (planner_worker, contained_planning, (worker_bytes, worker_handles, worker_tasks)) = {
        let select = || {
            if matches!(worker_selection, PlannerWorkerSelection::Disabled) {
                return None;
            }
            let factory = &native_version.as_ref()?.factory;
            let (profile_bytes, handles) = planner_worker_projection(worker_selection.required())?;
            let (memory, tasks) = PLANNER_WORKER_LIMITS;
            runtime.fixed_planning_native_bound(NativeDomainLimits::new(memory, tasks).ok()?)?;
            // Worker entry follows exact collector exit. Task peaks are
            // disjoint, but deleted cgroups can retain their memory charges.
            // Keep both native ceilings and charge parent-side IPC separately.
            let (aggregate, newly_charged_memory) = match contained_planning {
                Some(known) => {
                    let aggregate = extend_planning_bound(runtime, known, memory, tasks)?;
                    (Some(aggregate), memory)
                }
                // Preserve the unknown whole claim where the original
                // source or FFmpeg did not meet the contained aggregate.
                None => (None, memory),
            };
            let worker = super::super::operations::planning_tasks::PlannedPlannerWorker::new(
                factory.clone(),
                deadline,
                worker_selection.required(),
            );
            Some((
                Some(worker),
                aggregate,
                (
                    profile_bytes.checked_add(newly_charged_memory)?,
                    handles,
                    u64::from(tasks),
                ),
            ))
        };
        select().unwrap_or((None, contained_planning, (0, 0, 0)))
    };
    #[cfg(target_arch = "x86_64")]
    let (raw_probe_planner, contained_planning, raw_worker_bytes, raw_worker_handles) = {
        let select = || {
            if matches!(worker_selection, PlannerWorkerSelection::Disabled) {
                return None;
            }
            let selected = native_version.as_ref()?;
            // Only the exact contained FFprobe output route can feed these
            // parsers. Its original source-reading root has checked closure
            // and offset restoration before the parser can enter.
            selected.document_limits?;
            let (memory, profile_bytes, handles) =
                RawProbePlanner::projection(arm_hevc_configuration)?;
            runtime.fixed_planning_native_bound(NativeDomainLimits::new(memory, 1).ok()?)?;
            let aggregate = if let Some(known) = contained_planning {
                // Raw workers can overlap the engine sibling. Their one
                // task replaces a closed document/configuration task in the
                // probe lineage, while memory stays additive across removal.
                Some(extend_planning_bound(runtime, known, memory, 1)?)
            } else {
                // The parser cap cannot make unknown whole-P work bounded.
                None
            };
            Some((
                Some(RawProbePlanner::new(
                    selected.factory.clone(),
                    arm_hevc_configuration,
                    deadline,
                )),
                aggregate,
                memory.checked_add(profile_bytes)?,
                handles,
            ))
        };
        select().unwrap_or((None, contained_planning, 0, 0))
    };
    #[cfg(target_arch = "x86_64")]
    let planner_worker_selected = planner_worker.is_some();
    #[cfg(target_arch = "x86_64")]
    let planner_recipe_selected = worker_selection.required();
    #[cfg(target_arch = "x86_64")]
    if planner_recipe_selected
        && (!planner_worker_selected || raw_probe_planner.is_none() || contained_planning.is_none())
    {
        return Err(required_planner_unavailable());
    }
    #[cfg(not(target_arch = "x86_64"))]
    let (planner_worker_selected, (worker_bytes, worker_handles, worker_tasks)) =
        (false, (0, 0, 0));
    #[cfg(not(target_arch = "x86_64"))]
    let (raw_worker_bytes, raw_worker_handles) = (0, 0);
    #[cfg(not(target_arch = "x86_64"))]
    let planner_recipe_selected = false;
    // File handles are charged for all prearmed slots, including dependency
    // slots that will later prove never entered. Only the projected aggregate
    // permits admission outside the unknown-peak serialized claim.
    let p_handles = add([
        profile.retained_parent_file_slots,
        profile.sealed_image_file_slots,
        profile.inherited_source_file_slots,
        profile.engine_file_slots,
        profile.engine_inherited_child_file_slots,
        profile.pipe_reader_slots,
        multiply(profile.original_root_slots, 2)?,
        native_version_handles,
        sealed_engine_handles,
        worker_handles,
        raw_worker_handles,
    ])?;
    let p_memory = add([
        profile.max_probe_image_bytes,
        profile.max_probe_version_stdout_bytes,
        profile.max_probe_document_stdout_bytes,
        profile.max_probe_document_stderr_bytes,
        profile.max_probe_refinement_output_bytes,
        multiply(profile.max_engine_command_output_bytes, 4)?,
        profile.engine_hash_buffer_bytes,
        profile.retained_custody_bytes,
        native_version_bytes,
        sealed_engine_bytes,
        worker_bytes,
        raw_worker_bytes,
        super::super::operations::planning_settlement::registered_planning_preflight_bytes()
            .ok_or_else(invalid)?,
        u64::try_from(request.requested_heap_bytes().ok_or_else(invalid)?)
            .map_err(|_| invalid())?,
        u64::try_from(std::mem::size_of::<FixedPlanningProbeRequest>()).map_err(|_| invalid())?,
        u64::try_from(planning_task_frame_bytes().ok_or_else(invalid)?).map_err(|_| invalid())?,
        u64::try_from(request.source.path.capacity()).map_err(|_| invalid())?,
        u64::try_from(request.source.media_file_id.capacity()).map_err(|_| invalid())?,
    ])?;
    let epoch = runtime
        .ledger
        .snapshot()
        .map_err(|_| invalid())?
        .limit_epoch;
    let roles = [
        FamilyRoleDemand {
            role: FamilyRole::Video,
            demand: WorkloadDemand {
                resources: Metric::Known(ResourceVector {
                    cpu_ns_per_second: 2_000_000_000,
                    peak_memory_bytes: p_memory,
                    handles: p_handles,
                    processes: add([
                        profile.original_root_slots,
                        native_version_extra_tasks,
                        sealed_engine_extra_tasks,
                    ])?
                    .max(worker_tasks),
                    ..ResourceVector::default()
                }),
                limit_epoch: epoch,
                trial: false,
            },
            retained: None,
        },
        FamilyRoleDemand {
            role: FamilyRole::Companion,
            demand: WorkloadDemand {
                resources: Metric::Known(ResourceVector {
                    peak_memory_bytes: metadata_bytes,
                    ..ResourceVector::default()
                }),
                limit_epoch: epoch,
                trial: false,
            },
            retained: None,
        },
    ];
    let root = |member_id: v2::Id, locator: &str| {
        TypedMemberPlan::Legacy(PlannedMember {
            member_id: member_id.uuid(),
            kind: MemberKind::Root,
            adapter: Adapter::ProcessRoot,
            adapter_version: 1,
            domain: runtime.owner.daemon_process.domain.clone(),
            locator: locator.to_owned(),
            recovery: RecoveryMethod::LiveOnly {
                reason: "original fixed planning root requires live task custody".to_owned(),
            },
            owned_by: None,
            depends_on: vec![],
            maximum_cardinality: 1,
            protected_paths: vec![],
        })
    };
    let probe_slot = slot(
        probe_task_member,
        Some(
            refinement_arm
                .as_ref()
                .map_or(probe_document_root, |arm| arm.root_member_id),
        ),
        vec![source_member, probe_version_root, probe_document_root],
    );
    let typed_probe_task = match &refinement_arm {
        Some(arm) => TypedMemberPlan::FixedProbeDiscoverTaskV2 {
            slot: probe_slot,
            task: v2::FixedProbeDiscoverTaskV2 {
                original: probe_plan.clone(),
                hevc_configuration: arm.clone(),
            },
        },
        None => TypedMemberPlan::FixedProbeDiscoverTask {
            slot: probe_slot,
            task: probe_plan.clone(),
        },
    };
    let mut plans = vec![
        TypedGraphPlan {
            attempt_id: None,
            members: vec![
                root(probe_version_root, &request.probe_program_locator),
                root(probe_document_root, &request.probe_program_locator),
                root(engine_version_root, &request.ffmpeg_program),
                root(engine_dependency_root, &engine_plan.dependency_tool_locator),
                TypedMemberPlan::FixedProbeDiscoverSource {
                    slot: v2::MemberSlot {
                        member_id: source_member,
                        owned_by: None,
                        depends_on: vec![],
                        protected_paths: vec![path.to_owned()],
                    },
                    source,
                },
                typed_probe_task,
                TypedMemberPlan::FixedPlanningEngineTask {
                    slot: slot(
                        engine_task_member,
                        Some(engine_dependency_root),
                        vec![engine_version_root, engine_dependency_root],
                    ),
                    task: engine_plan.clone(),
                },
            ],
        },
        TypedGraphPlan {
            attempt_id: None,
            members: vec![TypedMemberPlan::FixedProbeMetadata {
                slot: slot(metadata_member, None, vec![]),
                metadata,
            }],
        },
    ];
    if let Some(arm) = &refinement_arm {
        plans[0]
            .members
            .push(root(arm.root_member_id, &request.probe_program_locator));
    }
    // Build the ORIGINAL registration exactly once, before reservation. It
    // owns the existing request/catalog/spec, plans and observation IDs; no
    // native task, source/program lookup or replacement ID is created here.
    let application_bytes = request.application_metadata_bytes;
    let tasks = super::super::operations::planning_tasks::PreparedPlanningTasks::new(
        PlanningTaskPlan {
            source_member: source_member.uuid(),
            source_spec,
            probe_plan,
            refinement_arm,
            engine_plan,
            sealed_engine_package,
            #[cfg(target_arch = "x86_64")]
            native_version,
            #[cfg(target_arch = "x86_64")]
            planner_worker,
            #[cfg(target_arch = "x86_64")]
            raw_probe_planner,
        },
        request,
    );
    let family = runtime.new_family().map_err(before_reservation_error)?;
    match runtime.prepare_typed_families_claiming_initialized_collected(
        &[FamilyDemand {
            identity: family,
            roles: &roles,
        }],
        plans,
        Some(&[
            MemoryClaim::UnknownProducerPeak,
            MemoryClaim::PlanningMetadata,
        ]),
        // P retains its own continuous condition after registration.
        None,
        deadline,
        None,
        false,
        // Collector-only modes still parse or refine outside the complete
        // worker boundary. Keep their whole peak on the unknown claim.
        contained_planning.filter(|_| planner_recipe_selected),
        None,
        |preparation| {
            let (release, cleanup_requested, known_closed) = runtime.initialize_private_planning(
                preparation,
                application_bytes,
                book_structural_bytes,
                metadata_bytes,
                tasks,
            );
            // Complete the existing Drop-armed selector before publication.
            // Later unwinding signals this SAME original maintenance owner.
            FixedPlanningProbeOwner {
                runtime: Arc::clone(runtime),
                preparation: Some(preparation.clone()),
                release,
                cleanup_requested,
                known_closed,
                planner_worker_selected,
                planner_recipe_selected,
            }
        },
    ) {
        Ok((_preparation, owner)) => Ok(owner),
        Err(error) => {
            let _ = runtime.remove_unused_family(family);
            Err(error)
        }
    }
}

#[cfg(test)]
pub(in crate::adaptive_resources::runtime) fn original_preparation_for_test(
    owner: &FixedPlanningProbeOwner,
) -> OwnedPreparation {
    owner
        .preparation
        .as_ref()
        .expect("original constructor selector")
        .clone()
}

#[cfg(all(test, target_os = "linux"))]
#[path = "plan/tests.rs"]
mod tests;
