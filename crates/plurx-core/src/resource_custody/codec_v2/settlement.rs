//! Versioned close/transfer AUDIT records, never physical capabilities.
use super::*;

/// This exact typed finite launch cannot use an executable/PID-only
/// recovery proof once its retained native domain authority is gone.
pub(crate) const FINITE_NATIVE_LIVE_ONLY_REASON: &str =
    "original native domain authority is live-only";

fn finite_native_live_root(plan: &super::super::PlannedMember) -> bool {
    plan.kind == super::super::MemberKind::Root
        && plan.adapter == super::super::Adapter::ProcessRoot
        && matches!(&plan.recovery, super::super::RecoveryMethod::LiveOnly { reason }
            if reason == FINITE_NATIVE_LIVE_ONLY_REASON)
}

fn finite_native_source_arm<'a>(
    envelopes: impl Iterator<Item = EnvelopeRef<'a>>,
    root: Uuid,
    arm: Id,
) -> bool {
    let mut original = false;
    for envelope in envelopes {
        let MemberPlan::SourceV1 { source, .. } = envelope.planned else {
            continue;
        };
        for copy in &source.planned_copies {
            if matches!(copy.owner, CopyOwner::OwnedRoot { root_member_id, .. }
                if root_member_id.uuid() == root)
            {
                if copy.acquisition_operation_id != arm {
                    return false;
                }
                original = true;
            }
        }
    }
    original
}

/// Disjoint cancellation audit: never label an uninvoked source/task as an
/// actually joined/closed owner. No physical capability is serialized here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NeverArmed {
    pub version: u32,
    pub kind: NeverArmedKind,
    pub owner_id: Id,
    pub graph_id: Id,
    pub operation_id: Id,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NeverArmedKind {
    PreparedNeverArmed,
}
/// Audit of one daemon-only direct domain's extinction. The private native
/// exit capability is consumed by the dedicated journal command; this record
/// can never authorize a current-runtime close or accounting refund.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DirectDaemonExit {
    pub version: u32,
    pub kind: DirectDaemonExitKind,
    pub owner_id: Id,
    pub graph_id: Id,
    pub operation_id: Id,
    pub closing_owner_id: Id,
    pub prior_operation_id: Id,
    pub prior_sequence: i64,
    pub prior_phase: crate::resource_custody::Phase,
    pub member_id: Id,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DirectDaemonExitKind {
    DirectDaemonDomainExtinctV1,
}

/// Only these immutable plans own exclusively daemon-local descriptors and
/// threads. Other graphs can have surviving children and require their own
/// positive native closure, even when the old daemon exited.
pub(crate) fn direct_daemon_scope(manifest: &Manifest) -> Result<Option<Id>, CustodyError> {
    validate_manifest(manifest)?;
    match manifest.members.as_slice() {
        [MemberPlan::DirectSourceV1 { source, slot }]
            if slot.owned_by.is_none() && slot.depends_on.is_empty() =>
        {
            // validate_manifest checks the sole DaemonSourceCell copy, its
            // original owner/graph/member, and absence of inherited copies.
            Ok(Some(source.read_domain_obligation_id))
        }
        [MemberPlan::DirectReadDomainV1 { .. }] => Ok(None),
        _ => Err(codec::invalid()),
    }
}

pub(crate) fn validate_direct_daemon_exit(
    manifest: &Manifest,
    record: &DirectDaemonExit,
) -> Result<(), CustodyError> {
    direct_daemon_scope(manifest)?;
    if record.version != 2
        || record.owner_id != manifest.owner_id
        || record.graph_id != manifest.graph_id
        || record.closing_owner_id == record.owner_id
        || record.prior_sequence <= 0
        || manifest.members[0].member_id() != record.member_id.uuid()
    {
        return Err(codec::invalid());
    }
    Ok(())
}

/// The fixed planning constructor's root reason. Restart closure recognizes
/// only roots minted by that constructor, never another LiveOnly graph.
pub(crate) const FIXED_PLANNING_ROOT_LIVE_ONLY_REASON: &str =
    "original fixed planning root requires live task custody";

/// Audit of one fixed planning P or M obligation whose original daemon was
/// the init (PID 1) of a PID namespace that a later same-boot daemon recorded
/// as destroyed. The private native proof is consumed by the dedicated journal
/// command; this record never authorizes a current-runtime close or refund.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanningNamespaceExit {
    pub version: u32,
    pub kind: PlanningNamespaceExitKind,
    pub owner_id: Id,
    pub graph_id: Id,
    pub operation_id: Id,
    pub closing_owner_id: Id,
    /// The later-registered same-boot init whose namespace token equals the
    /// original owner's. It may be the closing owner itself.
    pub witness_owner_id: Id,
    pub prior_operation_id: Id,
    pub prior_sequence: i64,
    pub prior_phase: crate::resource_custody::Phase,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PlanningNamespaceExitKind {
    PlanningPidNamespaceExtinctV1,
    /// A rolling-copy graph whose original daemon exited after its scratch
    /// was durably retired and closed but before the graph's final
    /// settlement committed. See [`PlanningScope::RetiredRollingCopy`].
    RollingCopyPidNamespaceExtinctV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanningScope {
    /// The P graph: fixed planning roots, one discovered source, one probe
    /// task and one engine task. Every member is a process, descriptor,
    /// pipe, task or allocation of the original daemon's process graph.
    Probe,
    /// The companion M graph: daemon-resident metadata memory only.
    Metadata,
    /// A rolling-copy graph: one fixed process root, its output task, its
    /// source copies and one scratch member. The root, task and sources are
    /// processes, descriptors and tasks of the original daemon's process
    /// graph. The scratch is the only member that can outlive that graph, so
    /// it qualifies only after its own journal fold reached RetiredClosed
    /// with no directory, files, readers or jobs; the journal command checks
    /// that against history before settling.
    RetiredRollingCopy,
}

fn fixed_planning_root(plan: &super::super::PlannedMember) -> bool {
    plan.kind == super::super::MemberKind::Root
        && plan.adapter == super::super::Adapter::ProcessRoot
        && plan.adapter_version == 1
        && plan.domain == "local_process_observation_v1"
        && plan.owned_by.is_none()
        && plan.depends_on.is_empty()
        && plan.maximum_cardinality == 1
        && plan.protected_paths.is_empty()
        && matches!(&plan.recovery, super::super::RecoveryMethod::LiveOnly { reason }
            if reason == FIXED_PLANNING_ROOT_LIVE_ONLY_REASON)
}

/// Only the immutable fixed planning shapes qualify. A graph with scratch,
/// cgroup, tuner, remote, direct-source or any other external member, or any
/// root not minted by the planning constructor, is not in scope: its custody
/// can outlive the original process graph.
pub(crate) fn planning_namespace_scope(manifest: &Manifest) -> Result<PlanningScope, CustodyError> {
    validate_manifest(manifest)?;
    if let [MemberPlan::FixedProbeMetadataV1 { slot, .. }] = manifest.members.as_slice() {
        if slot.owned_by.is_none() && slot.depends_on.is_empty() {
            return Ok(PlanningScope::Metadata);
        }
        return Err(codec::invalid());
    }
    let (mut roots, mut sources, mut tasks_v1, mut tasks_v2, mut engines) = (0, 0, 0, 0, 0);
    for member in &manifest.members {
        match member {
            MemberPlan::LegacyV1 { planned } if fixed_planning_root(planned) => roots += 1,
            MemberPlan::FixedProbeDiscoverSourceV1 { .. }
            | MemberPlan::FixedProbeDiscoverSourceV2 { .. } => sources += 1,
            MemberPlan::FixedProbeDiscoverTaskV1 { .. } => tasks_v1 += 1,
            MemberPlan::FixedProbeDiscoverTaskV2 { .. } => tasks_v2 += 1,
            MemberPlan::FixedPlanningEngineTaskV1 { .. } => engines += 1,
            _ => return Err(codec::invalid()),
        }
    }
    let expected_roots = match (tasks_v1, tasks_v2) {
        (1, 0) => 4,
        (0, 1) => 5,
        _ => return Err(codec::invalid()),
    };
    if roots != expected_roots || sources != 1 || engines != 1 {
        return Err(codec::invalid());
    }
    Ok(PlanningScope::Probe)
}

pub(crate) fn validate_planning_namespace_exit(
    manifest: &Manifest,
    record: &PlanningNamespaceExit,
) -> Result<PlanningScope, CustodyError> {
    let scope = match record.kind {
        PlanningNamespaceExitKind::PlanningPidNamespaceExtinctV1 => {
            planning_namespace_scope(manifest)?
        }
        PlanningNamespaceExitKind::RollingCopyPidNamespaceExtinctV1 => {
            validate_manifest(manifest)?;
            super::scratch::bootstrap::rolling_copy_scratch(manifest).ok_or_else(codec::invalid)?;
            PlanningScope::RetiredRollingCopy
        }
    };
    if record.version != 1
        || record.owner_id != manifest.owner_id
        || record.graph_id != manifest.graph_id
        || record.closing_owner_id == record.owner_id
        || record.witness_owner_id == record.owner_id
        || record.prior_sequence <= 0
        || record.prior_phase == crate::resource_custody::Phase::Settled
    {
        return Err(codec::invalid());
    }
    Ok(scope)
}

/// Audit of one retained S obligation (encoded or indexed output) whose owner
/// ran on an earlier kernel boot of the same node. The reboot ended every
/// process that could hold it; the closing daemon removed the identity-checked
/// output before this record committed. Output from an earlier boot is only
/// ever disposed, never served; this never authorizes a current-runtime close.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RetainedBootEnded {
    pub version: u32,
    pub kind: RetainedBootEndedKind,
    pub owner_id: Id,
    pub graph_id: Id,
    pub member_id: Id,
    pub operation_id: Id,
    pub closing_owner_id: Id,
    pub prior_operation_id: Id,
    pub prior_sequence: i64,
    pub prior_phase: crate::resource_custody::Phase,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RetainedBootEndedKind {
    RetainedSBootEndedV1,
}

pub(crate) fn validate_retained_boot_ended(
    manifest: &Manifest,
    record: &RetainedBootEnded,
) -> Result<(), CustodyError> {
    validate_manifest(manifest)?;
    let [MemberPlan::ScratchAssetsV3 { slot, .. }] = manifest.members.as_slice() else {
        return Err(codec::invalid());
    };
    if record.version != 1
        || record.owner_id != manifest.owner_id
        || record.graph_id != manifest.graph_id
        || record.member_id != slot.member_id
        || record.closing_owner_id == record.owner_id
        || record.prior_sequence <= 0
        || !matches!(
            record.prior_phase,
            crate::resource_custody::Phase::Sealed | crate::resource_custody::Phase::UnknownHeld
        )
    {
        return Err(codec::invalid());
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SettlementDocument {
    Physical(Settlement),
    NeverArmed(NeverArmed),
    DirectDaemonExit(DirectDaemonExit),
    PlanningNamespaceExit(PlanningNamespaceExit),
    RetainedBootEnded(RetainedBootEnded),
}
pub(crate) fn decode_settlement(json: &str) -> Result<SettlementDocument, CustodyError> {
    #[derive(Deserialize)]
    struct Discriminator {
        kind: Option<String>,
    }
    match codec::decode::<Discriminator>(json)?.kind.as_deref() {
        None => Ok(SettlementDocument::Physical(codec::decode(json)?)),
        Some("direct_daemon_domain_extinct_v1") => {
            let value: DirectDaemonExit = codec::decode(json)?;
            if value.version != 2 {
                return Err(codec::invalid());
            }
            Ok(SettlementDocument::DirectDaemonExit(value))
        }
        Some("planning_pid_namespace_extinct_v1" | "rolling_copy_pid_namespace_extinct_v1") => {
            let value: PlanningNamespaceExit = codec::decode(json)?;
            if value.version != 1 {
                return Err(codec::invalid());
            }
            Ok(SettlementDocument::PlanningNamespaceExit(value))
        }
        Some("retained_s_boot_ended_v1") => {
            let value: RetainedBootEnded = codec::decode(json)?;
            if value.version != 1 {
                return Err(codec::invalid());
            }
            Ok(SettlementDocument::RetainedBootEnded(value))
        }
        Some("prepared_never_armed") => {
            let value: NeverArmed = codec::decode(json)?;
            if value.version != 2 {
                return Err(codec::invalid());
            }
            Ok(SettlementDocument::NeverArmed(value))
        }
        _ => Err(codec::invalid()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
pub(crate) enum CopyClosed {
    ActualOwnedClose {
        copy: SourceCopy,
        operation_id: Id,
    },
    ProvenNeverAcquired {
        copy: SourceCopy,
        operation_id: Id,
    },
    DomainExtinct {
        copy: SourceCopy,
        operation_id: Id,
        domain: FilesystemDomain,
    },
}
impl CopyClosed {
    fn copy(&self) -> &SourceCopy {
        match self {
            Self::ActualOwnedClose { copy, .. }
            | Self::ProvenNeverAcquired { copy, .. }
            | Self::DomainExtinct { copy, .. } => copy,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OwnerClosed {
    pub owner_id: Id,
    pub operation_id: Id,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
pub(crate) enum FixedEngineOwnerDispositionV1 {
    ActualOwnedClose { owner_id: Id, operation_id: Id },
    ProvenNeverAcquired { owner_id: Id, operation_id: Id },
}
impl FixedEngineOwnerDispositionV1 {
    fn owner_id(&self) -> Id {
        match self {
            Self::ActualOwnedClose { owner_id, .. }
            | Self::ProvenNeverAcquired { owner_id, .. } => *owner_id,
        }
    }
    fn operation_id(&self) -> Id {
        match self {
            Self::ActualOwnedClose { operation_id, .. }
            | Self::ProvenNeverAcquired { operation_id, .. } => *operation_id,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "state", rename_all = "snake_case")]
pub(crate) enum FixedProbeRefinementClosedV2 {
    OriginalJoined {
        root_close_operation_id: Id,
        owners: Vec<OwnerClosed>,
    },
    NeverEntered {
        operation_id: Id,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
pub(crate) enum ClosedFact {
    LegacyV1 {
        fact: super::super::ClosedMemberFact,
    },
    LegacyNeverAcquiredV1 {
        planned: super::super::PlannedMember,
        operation_id: Id,
    },
    /// Checked live closure of the original finite setup after its exact
    /// durable Arm. No child was cloned. This is not NeverAcquired.
    FiniteNativeSetupClosedV1 {
        planned: super::super::PlannedMember,
        arm_operation_id: Id,
        arm_prior_sequence: i64,
        operation_id: Id,
    },
    SourceV1 {
        holder_id: Id,
        copies: Vec<CopyClosed>,
    },
    DirectSourceV1 {
        holder_id: Id,
        copies: Vec<CopyClosed>,
    },
    FixedProbeDiscoverSourceV1 {
        holder_id: Id,
        copies: Vec<CopyClosed>,
    },
    FixedProbeDiscoverSourceV2 {
        holder_id: Id,
        copies: Vec<CopyClosed>,
    },
    DirectReadDomainV1 {
        domain_id: Id,
        close_operation_id: Id,
    },
    /// The original registered task's JoinHandle completed and every
    /// inventoried owner closed under join_operation_id. This asserts nothing
    /// about parser entry, output production or success.
    VodOutputTaskV1 {
        task: VodOutputTask,
        join_operation_id: Id,
        owners: Vec<OwnerClosed>,
    },
    FixedProbeTaskV1 {
        task: FixedProbeTaskV1,
        join_operation_id: Id,
        owners: Vec<OwnerClosed>,
    },
    FixedProbeTaskNeverAcquiredV1 {
        task: FixedProbeTaskV1,
        operation_id: Id,
    },
    FixedProbeDiscoverTaskV1 {
        task: FixedProbeDiscoverTaskV1,
        join_operation_id: Id,
        version_close_operation_id: Id,
        document_close_operation_id: Id,
        owners: Vec<OwnerClosed>,
    },
    /// Original registered task joined after its sole entry receiver failed.
    /// No native image/root owner was acquired; unlike NeverAcquired this
    /// records actual task-frame destruction under its stable join operation.
    FixedProbeDiscoverTaskNeverEnteredV1 {
        task: FixedProbeDiscoverTaskV1,
        join_operation_id: Id,
    },
    FixedProbeDiscoverTaskNeverAcquiredV1 {
        task: FixedProbeDiscoverTaskV1,
        operation_id: Id,
    },
    FixedProbeDiscoverTaskV2 {
        plan_sha256: String,
        join_operation_id: Id,
        owners: Vec<OwnerClosed>,
        hevc_configuration: FixedProbeRefinementClosedV2,
    },
    FixedProbeDiscoverTaskNeverEnteredV2 {
        plan_sha256: String,
        join_operation_id: Id,
    },
    FixedProbeDiscoverTaskNeverAcquiredV2 {
        plan_sha256: String,
        operation_id: Id,
    },
    FixedPlanningEngineTaskV1 {
        task: FixedPlanningEngineTaskV1,
        join_operation_id: Id,
        version_close_operation_id: Id,
        dependency_close_operation_id: Id,
        used_file_slots: u16,
        owners: Vec<FixedEngineOwnerDispositionV1>,
    },
    /// Compact binding to the unchanged manifest task and its observation.
    FixedPlanningEngineTaskV2 {
        member_id: Id,
        plan_sha256: String,
        join_operation_id: Id,
        version_close_operation_id: Id,
        dependency_close_operation_id: Id,
        used_file_slots: u16,
        owners: Vec<FixedEngineOwnerDispositionV1>,
    },
    /// Compact original-plan binding; no executable/media identity invented.
    FixedPlanningEngineTaskNeverEnteredV1 {
        member_id: Id,
        plan_sha256: String,
        join_operation_id: Id,
    },
    /// Preflight closed the original file-slot prefix and hash buffer before
    /// either native root or its pipes entered. The remaining slots were unused.
    FixedPlanningEnginePrelaunchRefusedV1 {
        member_id: Id,
        plan_sha256: String,
        join_operation_id: Id,
        closed_file_prefix: u16,
    },
    FixedPlanningEngineTaskNeverAcquiredV1 {
        task: FixedPlanningEngineTaskV1,
        operation_id: Id,
    },
    FixedProbeMetadataV1 {
        metadata: FixedProbeMetadataV1,
        release_operation_id: Id,
    },
    /// Same-boot fixed software root and daemon domains were positively
    /// extinct before import. This records old task-owner extinction, not a
    /// fabricated join or an assertion that no task effect occurred.
    VodOutputTaskDomainExtinctV1 {
        task: VodOutputTask,
        root_member_id: Id,
        root_pid: u32,
        root_creation_marker: u64,
        operation_id: Id,
    },
    /// The original graph proved that no writer was registered. This is
    /// disjoint from a joined VodOutputTaskV1 and closes no invented owner.
    VodOutputTaskNeverAcquiredV1 {
        task: VodOutputTask,
        operation_id: Id,
    },
    ScratchAssetsV1 {
        scratch: ScratchAssets,
        operation_id: Id,
        owners: Vec<OwnerClosed>,
        files: Vec<Id>,
    },
    ScratchAssetsV3 {
        plan: super::scratch::bootstrap::ScratchPlanV3,
        exact_head: super::scratch::AssetEventRefV1,
        operation_id: Id,
    },
    ScratchAssetsNeverAcquiredV3 {
        plan: super::scratch::bootstrap::ScratchPlanV3,
        operation_id: Id,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
#[expect(
    clippy::large_enum_variant,
    reason = "The bounded frozen inventory stays inline in MemberTransfer and its charged owner layout; do not introduce a new allocation during conserving transfer."
)]
pub(crate) enum TransferIdentity {
    SourceV1 {
        source: SourceObserved,
        retained_copy_ids: Vec<Id>,
        closed_copies: Vec<CopyClosed>,
    },
    ScratchAssetsV1 {
        scratch: ScratchAssets,
    },
    ScratchAssetsV3 {
        plan: scratch::bootstrap::ScratchPlanV3,
        snapshot: scratch::bootstrap::FrozenScratchRefV1,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MemberTransfer {
    pub source_member_id: Id,
    pub target_member_id: Id,
    pub identity: TransferIdentity,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "disposition", rename_all = "snake_case")]
#[expect(
    clippy::large_enum_variant,
    reason = "Settlement vector capacity includes the complete inline disposition layout; boxing a transferred proof would add a new allocation during original settlement handoff."
)]
pub(crate) enum MemberDisposition {
    Closed {
        member_id: Id,
        fact: ClosedFact,
    },
    Transferred {
        transfer: MemberTransfer,
        target_obligation_id: Id,
        target_graph_id: Id,
        asset_id: Id,
        operation_id: Id,
    },
}
impl MemberDisposition {
    pub(crate) fn member_id(&self) -> Id {
        match self {
            Self::Closed { member_id, .. } => *member_id,
            Self::Transferred { transfer, .. } => transfer.source_member_id,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Settlement {
    pub version: u32,
    pub owner_id: Id,
    pub graph_id: Id,
    pub operation_id: Id,
    pub members: Vec<MemberDisposition>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "state", rename_all = "snake_case")]
pub(crate) enum Reconciliation {
    LiveOwned,
    OldDomainRequired {
        owner_id: Id,
        domain: FilesystemDomain,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RetainedAssets {
    pub version: u32,
    pub asset_id: Id,
    pub rendition_id: String,
    pub generation_epoch: u64,
    pub producer_obligation_id: Id,
    pub producer_graph_id: Id,
    pub transfer_operation_id: Id,
    pub target_obligation_id: Id,
    pub target_graph_id: Id,
    pub target_owner_id: Id,
    pub transfers: Vec<MemberTransfer>,
    pub directory_path: String,
    pub directory_object: NativeObject,
    pub reader_ids: Vec<Id>,
    pub reconciliation: Reconciliation,
}

fn validate_closed_owners(
    owners: &[OwnerClosed],
    inventory: &IoInventory,
) -> Result<(), CustodyError> {
    let expected: BTreeSet<_> = inventory
        .pending_io
        .iter()
        .chain(&inventory.buffers)
        .chain(&inventory.readers)
        .map(|o| o.owner_id)
        .collect();
    let actual: BTreeSet<_> = owners.iter().map(|o| o.owner_id).collect();
    if expected != actual || actual.len() != owners.len() {
        return Err(codec::invalid());
    }
    Ok(())
}
pub(crate) fn validate_settlement(
    manifest: &Manifest,
    envelopes: &[Envelope],
    value: &Settlement,
) -> Result<(), CustodyError> {
    validate_settlement_scope(
        manifest.owner_id,
        manifest.graph_id,
        manifest.members.len(),
        envelopes,
        value,
    )
}

/// The same audit validator over an already retained manifest scope. This
/// avoids cloning a Manifest merely to validate original runtime metadata;
/// callers still validate each envelope against the exact original plan slice.
/// No data validation here constructs a physical settlement or refund.
pub(crate) fn validate_settlement_scope(
    owner_id: Id,
    graph_id: Id,
    member_count: usize,
    envelopes: &[Envelope],
    value: &Settlement,
) -> Result<(), CustodyError> {
    validate_settlement_scope_refs(
        owner_id,
        graph_id,
        member_count,
        envelopes.iter().map(EnvelopeRef::from),
        value,
    )
}

pub(crate) fn validate_settlement_scope_refs<'a, I>(
    owner_id: Id,
    graph_id: Id,
    member_count: usize,
    envelopes: I,
    value: &Settlement,
) -> Result<(), CustodyError>
where
    I: Clone + ExactSizeIterator<Item = EnvelopeRef<'a>>,
{
    if value.version != 2
        || value.graph_id != graph_id
        || value.owner_id != owner_id
        || value.members.len() != member_count
        || envelopes.len() != member_count
    {
        return Err(codec::invalid());
    }
    let mut seen = BTreeSet::new();
    for disposition in &value.members {
        let id = disposition.member_id();
        if !seen.insert(id) {
            return Err(codec::invalid());
        }
        let envelope = envelopes
            .clone()
            .find(|e| e.planned.member_id() == id.uuid())
            .ok_or_else(codec::invalid)?;
        match disposition {
            MemberDisposition::Closed { fact, .. } => match (envelope.planned, fact) {
                (MemberPlan::LegacyV1 { planned }, ClosedFact::LegacyV1 { fact }) => {
                    if fact.member_id != planned.member_id
                        || fact.adapter != planned.adapter
                        || fact.adapter_version != planned.adapter_version
                        || fact.domain != planned.domain
                    {
                        return Err(codec::invalid());
                    }
                    if finite_native_live_root(planned)
                        && !matches!(envelope.observed, Some(Observed::LegacyV1 { identity })
                            if identity.process.is_some())
                    {
                        return Err(codec::invalid());
                    }
                    codec::long_text(&fact.object_identity)?;
                    codec::long_text(&fact.evidence)?;
                    if let Some(Observed::LegacyV1 { identity }) = envelope.observed {
                        if identity.object_identity != fact.object_identity {
                            return Err(codec::invalid());
                        }
                    }
                }
                (
                    MemberPlan::LegacyV1 { planned },
                    ClosedFact::LegacyNeverAcquiredV1 {
                        planned: closed,
                        operation_id,
                    },
                ) if planned == closed
                    && envelope.observed.is_none()
                    && !operation_id.uuid().is_nil() => {}
                (
                    MemberPlan::LegacyV1 { planned },
                    ClosedFact::FiniteNativeSetupClosedV1 {
                        planned: closed,
                        arm_operation_id,
                        arm_prior_sequence,
                        operation_id,
                    },
                ) if planned == closed
                    && finite_native_live_root(planned)
                    && finite_native_source_arm(envelopes.clone(), planned.member_id, *arm_operation_id)
                    && envelope.observed.is_none()
                    && *arm_prior_sequence > 0
                    && arm_operation_id != operation_id
                    && value.members.iter().any(|member| matches!(member,
                        MemberDisposition::Closed { fact: ClosedFact::VodOutputTaskNeverAcquiredV1 {
                            task, operation_id: task_close,
                        }, .. } if task.root_member_id.uuid() == planned.member_id
                            && task_close == operation_id)) => {}
                (
                    MemberPlan::SourceV1 { source, .. },
                    ClosedFact::SourceV1 { holder_id, copies },
                ) => {
                    if *holder_id != source.holder_id || copies.len() != source.planned_copies.len()
                    {
                        return Err(codec::invalid());
                    }
                    let ids: BTreeSet<_> = copies.iter().map(|c| c.copy().copy_id).collect();
                    if ids.len() != copies.len()
                        || copies
                            .iter()
                            .any(|c| !source.planned_copies.contains(c.copy()))
                    {
                        return Err(codec::invalid());
                    }
                    validate_copy_closures(source, envelope.observed, copies)?;
                }
                (
                    MemberPlan::FixedProbeDiscoverSourceV1 { source, .. },
                    ClosedFact::FixedProbeDiscoverSourceV1 { holder_id, copies },
                ) => {
                    if *holder_id != source.holder_id
                        || copies.len() != source.planned_copies.len()
                        || copies.iter().zip(&source.planned_copies)
                            .any(|(closed, planned)| closed.copy() != planned)
                        || copies.iter().any(|closed| match closed {
                            CopyClosed::DomainExtinct { .. } => true,
                            CopyClosed::ProvenNeverAcquired { copy, .. } =>
                                matches!(envelope.observed,
                                    Some(Observed::FixedProbeDiscoverSourceV1 { source: observed })
                                        if observed.copies.contains(copy)),
                            CopyClosed::ActualOwnedClose { .. } => false,
                        })
                    {
                        return Err(codec::invalid());
                    }
                }
                (
                    MemberPlan::FixedProbeDiscoverSourceV2 { source, .. },
                    ClosedFact::FixedProbeDiscoverSourceV2 { holder_id, copies },
                ) => {
                    if *holder_id != source.holder_id
                        || copies.len() != source.planned_copies.len()
                        || copies.iter().zip(&source.planned_copies)
                            .any(|(closed, planned)| closed.copy() != planned)
                    {
                        return Err(codec::invalid());
                    }
                    let observed = match envelope.observed {
                        Some(Observed::FixedProbeDiscoverSourceV2 { source }) => source.copies.as_slice(),
                        _ => &[],
                    };
                    for closed in copies {
                        match closed {
                            CopyClosed::ActualOwnedClose { copy, .. }
                                if observed.contains(copy) || Some(copy) == source.planned_copies.first() => {}
                            CopyClosed::ProvenNeverAcquired { copy, operation_id }
                                if !observed.contains(copy) && *operation_id == value.operation_id => {}
                            _ => return Err(codec::invalid()),
                        }
                    }
                }
                (
                    MemberPlan::DirectSourceV1 { source, .. },
                    ClosedFact::DirectSourceV1 { holder_id, copies },
                ) => {
                    if *holder_id != source.holder_id
                        || copies.len() != 1
                        || copies[0].copy() != &source.planned_copies[0]
                    {
                        return Err(codec::invalid());
                    }
                    match &copies[0] {
                        CopyClosed::ProvenNeverAcquired { copy, .. }
                            if matches!(envelope.observed,
                                Some(Observed::DirectSourceV1 { source: observed })
                                    if observed.copies.contains(copy)) =>
                        {
                            return Err(codec::invalid());
                        }
                        CopyClosed::DomainExtinct { .. } => return Err(codec::invalid()),
                        _ => {}
                    }
                }
                (
                    MemberPlan::DirectReadDomainV1 { domain, .. },
                    ClosedFact::DirectReadDomainV1 { domain_id, close_operation_id },
                ) if *domain_id == domain.domain_id && !close_operation_id.uuid().is_nil() => {}
                (
                    MemberPlan::VodOutputTaskV1 { task, .. },
                    ClosedFact::VodOutputTaskV1 {
                        task: closed,
                        join_operation_id,
                        owners,
                    },
                ) if task == closed
                    && !join_operation_id.uuid().is_nil()
                    && matches!(envelope.observed,
                        Some(Observed::VodOutputTaskV1 { task: observed }) if observed == task) =>
                {
                    validate_closed_owners(owners, &task.inventory)?
                }
                (
                    MemberPlan::FixedProbeTaskV1 { task, .. },
                    ClosedFact::FixedProbeTaskV1 {
                        task: closed,
                        join_operation_id,
                        owners,
                    },
                ) if task == closed
                    && !join_operation_id.uuid().is_nil()
                    && matches!(envelope.observed,
                        Some(Observed::FixedProbeTaskV1 { task: observed }) if observed == task) =>
                {
                    validate_closed_owners(owners, &task.inventory)?
                }
                (
                    MemberPlan::FixedProbeTaskV1 { task, .. },
                    ClosedFact::FixedProbeTaskNeverAcquiredV1 { task: closed, operation_id },
                ) if task == closed
                    && envelope.observed.is_none()
                    && !operation_id.uuid().is_nil() => {}
                (
                    MemberPlan::FixedProbeDiscoverTaskV1 { task, .. },
                    ClosedFact::FixedProbeDiscoverTaskV1 {
                        task: closed, join_operation_id, version_close_operation_id,
                        document_close_operation_id, owners,
                    },
                ) if task == closed
                    && !join_operation_id.uuid().is_nil()
                    && *version_close_operation_id == task.version_close_operation_id
                    && *document_close_operation_id == task.document_close_operation_id
                    && matches!(envelope.observed,
                        Some(Observed::FixedProbeDiscoverTaskV1 { task: observed })
                            if observed.task == *task) =>
                {
                    validate_closed_owners(owners, &task.inventory)?;
                    for (owner_id, operation_id) in [
                        (task.image_owner_id, task.image_close_operation_id),
                        (task.snapshot_owner_id, task.snapshot_close_operation_id),
                        (task.source_child_owner_id, task.source_child_close_operation_id),
                        (task.version_stdout_owner_id, task.version_stdout_close_operation_id),
                        (task.stdout_owner_id, task.stdout_close_operation_id),
                        (task.diagnostic_owner_id, task.diagnostic_close_operation_id),
                    ] {
                        if !owners.iter().any(|owner| owner.owner_id == owner_id
                            && owner.operation_id == operation_id) {
                            return Err(codec::invalid());
                        }
                    }
                }
                (
                    MemberPlan::FixedProbeDiscoverTaskV2 { task, .. },
                    ClosedFact::FixedProbeDiscoverTaskV2 {
                        plan_sha256,
                        join_operation_id,
                        owners,
                        hevc_configuration,
                    },
                ) => {
                    let Some(Observed::FixedProbeDiscoverTaskV2 { task: observed }) =
                        envelope.observed else { return Err(codec::invalid()); };
                    fixed_probe::validate_discover_task_observed_v2(task, observed)?;
                    let original = &task.original;
                    if plan_sha256 != &observed.plan_sha256
                        || *join_operation_id == value.operation_id
                        || !probe_owners_match(owners, [
                            (original.image_owner_id, original.image_close_operation_id),
                            (original.snapshot_owner_id, original.snapshot_close_operation_id),
                            (original.source_child_owner_id, original.source_child_close_operation_id),
                            (original.version_stdout_owner_id, original.version_stdout_close_operation_id),
                            (original.stdout_owner_id, original.stdout_close_operation_id),
                            (original.diagnostic_owner_id, original.diagnostic_close_operation_id),
                        ])
                        || ![original.version_root_member_id, original.document_root_member_id]
                            .into_iter().all(|root| planning_root_joined(value, envelopes.clone(), root))
                    {
                        return Err(codec::invalid());
                    }
                    validate_hevc_refinement_close(value, envelopes.clone(), task, hevc_configuration)?;
                }
                (
                    MemberPlan::FixedProbeDiscoverTaskV1 { task, .. },
                    ClosedFact::FixedProbeDiscoverTaskNeverEnteredV1 { task: closed, join_operation_id },
                ) if task == closed && envelope.observed.is_none() && !join_operation_id.uuid().is_nil() => {
                    validate_registered_join_operation(value, *join_operation_id)?;
                    validate_unentered_planning_roots(value, [task.version_root_member_id, task.document_root_member_id])?;
                    validate_unentered_probe_child(value, envelopes.clone(), task)?;
                }
                (
                    MemberPlan::FixedProbeDiscoverTaskV1 { task, .. },
                    ClosedFact::FixedProbeDiscoverTaskNeverAcquiredV1 { task: closed, operation_id },
                ) if task == closed
                    && envelope.observed.is_none()
                    && !operation_id.uuid().is_nil() => {}
                (
                    MemberPlan::FixedProbeDiscoverTaskV2 { task, .. },
                    ClosedFact::FixedProbeDiscoverTaskNeverEnteredV2 { plan_sha256, join_operation_id },
                ) if envelope.observed.is_none()
                    && *plan_sha256 == fixed_probe::discover_task_plan_sha256(task)? =>
                {
                    validate_registered_join_operation(value, *join_operation_id)?;
                    validate_unentered_probe_v2(value, envelopes.clone(), task, true)?;
                }
                (
                    MemberPlan::FixedProbeDiscoverTaskV2 { task, .. },
                    ClosedFact::FixedProbeDiscoverTaskNeverAcquiredV2 { plan_sha256, operation_id },
                ) if envelope.observed.is_none()
                    && *plan_sha256 == fixed_probe::discover_task_plan_sha256(task)?
                    && *operation_id == value.operation_id =>
                {
                    validate_unentered_probe_v2(value, envelopes.clone(), task, false)?;
                }
                (
                    MemberPlan::FixedPlanningEngineTaskV1 { task, .. },
                    ClosedFact::FixedPlanningEngineTaskV1 {
                        task: closed, join_operation_id,
                        version_close_operation_id, dependency_close_operation_id,
                        used_file_slots, owners,
                    },
                ) if task == closed
                    && !join_operation_id.uuid().is_nil()
                    && *version_close_operation_id == task.version_close_operation_id
                    && *dependency_close_operation_id == task.dependency_close_operation_id
                    && matches!(envelope.observed,
                        Some(Observed::FixedPlanningEngineTaskV1 { task: observed })
                            if observed.task == *task
                                && observed.used_file_slots == *used_file_slots) =>
                {
                    let inventoried: BTreeSet<_> = task.inventory.pending_io.iter()
                        .chain(&task.inventory.buffers)
                        .chain(&task.inventory.readers)
                        .map(|owner| owner.owner_id).collect();
                    let closed_ids: BTreeSet<_> = owners.iter()
                        .map(FixedEngineOwnerDispositionV1::owner_id).collect();
                    if owners.len() != inventoried.len() || closed_ids != inventoried {
                        return Err(codec::invalid());
                    }
                    for (index, slot) in task.file_slots.iter().enumerate() {
                        let matching = owners.iter().find(|closed|
                            closed.owner_id() == slot.owner_id
                                && closed.operation_id() == slot.close_operation_id);
                        let valid = if index < usize::from(*used_file_slots) {
                            matches!(matching,
                                Some(FixedEngineOwnerDispositionV1::ActualOwnedClose { .. }))
                        } else {
                            matches!(matching,
                                Some(FixedEngineOwnerDispositionV1::ProvenNeverAcquired { .. }))
                        };
                        if !valid {
                            return Err(codec::invalid());
                        }
                    }
                    for (owner_id, operation_id) in [
                        (task.version_stdout_owner_id, task.version_stdout_close_operation_id),
                        (task.version_diagnostic_owner_id, task.version_diagnostic_close_operation_id),
                        (task.dependency_stdout_owner_id, task.dependency_stdout_close_operation_id),
                        (task.dependency_diagnostic_owner_id, task.dependency_diagnostic_close_operation_id),
                        (task.hash_buffer_owner_id, task.hash_buffer_close_operation_id),
                    ] {
                        if !owners.iter().any(|owner| matches!(owner,
                            FixedEngineOwnerDispositionV1::ActualOwnedClose {
                                owner_id: actual, operation_id: close,
                            } if *actual == owner_id && *close == operation_id)) {
                            return Err(codec::invalid());
                        }
                    }
                }
                (
                    MemberPlan::FixedPlanningEngineTaskV1 { task, .. },
                    ClosedFact::FixedPlanningEngineTaskV2 {
                        member_id, plan_sha256, join_operation_id,
                        version_close_operation_id, dependency_close_operation_id,
                        used_file_slots, owners,
                    },
                ) => {
                    let Some(Observed::FixedPlanningEngineTaskV2 { task: observed }) =
                        envelope.observed else { return Err(codec::invalid()); };
                    fixed_probe::validate_engine_task_observed_v2(task, observed)?;
                    if *member_id != task.member_id
                        || plan_sha256 != &observed.plan_sha256
                        || join_operation_id.uuid().is_nil()
                        || *version_close_operation_id != task.version_close_operation_id
                        || *dependency_close_operation_id != task.dependency_close_operation_id
                        || *used_file_slots != observed.used_file_slots
                    {
                        return Err(codec::invalid());
                    }
                    let inventoried: BTreeSet<_> = task.inventory.pending_io.iter()
                        .chain(&task.inventory.buffers)
                        .chain(&task.inventory.readers)
                        .map(|owner| owner.owner_id).collect();
                    let closed_ids: BTreeSet<_> = owners.iter()
                        .map(FixedEngineOwnerDispositionV1::owner_id).collect();
                    if owners.len() != inventoried.len() || closed_ids != inventoried {
                        return Err(codec::invalid());
                    }
                    for (index, slot) in task.file_slots.iter().enumerate() {
                        let matching = owners.iter().find(|closed|
                            closed.owner_id() == slot.owner_id
                                && closed.operation_id() == slot.close_operation_id);
                        let valid = if index < usize::from(*used_file_slots) {
                            matches!(matching,
                                Some(FixedEngineOwnerDispositionV1::ActualOwnedClose { .. }))
                        } else {
                            matches!(matching,
                                Some(FixedEngineOwnerDispositionV1::ProvenNeverAcquired { .. }))
                        };
                        if !valid {
                            return Err(codec::invalid());
                        }
                    }
                    for (owner_id, operation_id) in [
                        (task.version_stdout_owner_id, task.version_stdout_close_operation_id),
                        (task.version_diagnostic_owner_id, task.version_diagnostic_close_operation_id),
                        (task.dependency_stdout_owner_id, task.dependency_stdout_close_operation_id),
                        (task.dependency_diagnostic_owner_id, task.dependency_diagnostic_close_operation_id),
                        (task.hash_buffer_owner_id, task.hash_buffer_close_operation_id),
                    ] {
                        if !owners.iter().any(|owner| matches!(owner,
                            FixedEngineOwnerDispositionV1::ActualOwnedClose {
                                owner_id: actual, operation_id: close,
                            } if *actual == owner_id && *close == operation_id)) {
                            return Err(codec::invalid());
                        }
                    }
                }
                (
                    MemberPlan::FixedPlanningEngineTaskV1 { task, .. },
                    ClosedFact::FixedPlanningEngineTaskNeverEnteredV1 { member_id, plan_sha256, join_operation_id },
                ) if *member_id == task.member_id && envelope.observed.is_none()
                    && !join_operation_id.uuid().is_nil()
                    && *plan_sha256 == fixed_probe::engine_task_plan_sha256(task)? => {
                    validate_registered_join_operation(value, *join_operation_id)?;
                    validate_unentered_planning_roots(value, [task.version_root_member_id, task.dependency_root_member_id])?;
                }
                (
                    MemberPlan::FixedPlanningEngineTaskV1 { task, .. },
                    ClosedFact::FixedPlanningEnginePrelaunchRefusedV1 {
                        member_id, plan_sha256, join_operation_id, closed_file_prefix,
                    },
                ) if *member_id == task.member_id && envelope.observed.is_none()
                    && !join_operation_id.uuid().is_nil()
                    && *plan_sha256 == fixed_probe::engine_task_plan_sha256(task)?
                    && (1..=250).contains(closed_file_prefix)
                    && usize::from(*closed_file_prefix) <= task.file_slots.len() => {
                    validate_engine_prelaunch_join(value, envelopes.clone(), *join_operation_id)?;
                    validate_unentered_planning_roots(
                        value, [task.version_root_member_id, task.dependency_root_member_id],
                    )?;
                }
                (
                    MemberPlan::FixedPlanningEngineTaskV1 { task, .. },
                    ClosedFact::FixedPlanningEngineTaskNeverAcquiredV1 { task: closed, operation_id },
                ) if task == closed
                    && envelope.observed.is_none()
                    && !operation_id.uuid().is_nil() => {}
                (
                    MemberPlan::FixedProbeMetadataV1 { metadata, .. },
                    ClosedFact::FixedProbeMetadataV1 {
                        metadata: closed,
                        release_operation_id,
                    },
                ) if metadata == closed
                    && !release_operation_id.uuid().is_nil()
                    && envelope.observed.as_ref().is_none_or(|observed|
                        matches!(observed, Observed::FixedProbeMetadataV1 { metadata: actual }
                            if actual == metadata)) => {}
                (
                    MemberPlan::VodOutputTaskV1 { task, .. },
                    ClosedFact::VodOutputTaskDomainExtinctV1 {
                        task: closed,
                        root_member_id,
                        root_pid,
                        root_creation_marker,
                        operation_id,
                    },
                ) if task == closed
                    && task.root_member_id == *root_member_id
                    && *root_pid > 0
                    && *root_creation_marker > 0
                    && !operation_id.uuid().is_nil()
                    && envelope.observed.as_ref().is_none_or(|observed|
                        matches!(observed, Observed::VodOutputTaskV1 { task: actual } if actual == task)) => {}
                (
                    MemberPlan::VodOutputTaskV1 { task, .. },
                    ClosedFact::VodOutputTaskNeverAcquiredV1 {
                        task: closed,
                        operation_id,
                    },
                ) if task == closed
                    && envelope.observed.is_none()
                    && !operation_id.uuid().is_nil() => {}
                (
                    MemberPlan::ScratchAssetsV1 { scratch, .. },
                    ClosedFact::ScratchAssetsV1 {
                        scratch: closed,
                        owners,
                        files,
                        ..
                    },
                ) if scratch == closed => {
                    validate_closed_owners(owners, &scratch.inventory)?;
                    let expected: BTreeSet<_> = scratch.files.iter().map(|f| f.file_id).collect();
                    let actual: BTreeSet<_> = files.iter().copied().collect();
                    if expected != actual || actual.len() != files.len() {
                        return Err(codec::invalid());
                    }
                }
                (
                    MemberPlan::ScratchAssetsV3 { plan, .. },
                    ClosedFact::ScratchAssetsV3 {
                        plan: closed,
                        exact_head,
                        operation_id,
                    },
                ) => {
                    let Some(Observed::ScratchAssetsV3 { state }) = envelope.observed else {
                        return Err(codec::invalid());
                    };
                    if plan != closed
                        || operation_id.uuid().is_nil()
                        || exact_head.operation_id != *operation_id
                        || exact_head.revision == 0
                        || state.version != 3
                        || state.asset.asset_id != plan.asset_id
                        || state.asset.lifecycle != scratch::ScratchLifecycleV1::RetiredClosed
                        || state.asset.head.as_ref() != Some(exact_head)
                        || state.asset.directory.is_some()
                        || state.asset.totals != scratch::AssetTotalsV1::default()
                        || state.bootstrap.phase != scratch::bootstrap::BootstrapPhase::Closed
                        || state.bootstrap.current.is_some()
                        || state.bootstrap.parent.is_some()
                        || state.bootstrap.possible_child.is_some()
                        || state.bootstrap.retained_parent_synced
                    {
                        return Err(codec::invalid());
                    }
                }
                (
                    MemberPlan::ScratchAssetsV3 { plan, .. },
                    ClosedFact::ScratchAssetsNeverAcquiredV3 {
                        plan: closed,
                        operation_id,
                    },
                ) if plan == closed
                    && envelope.observed.is_none()
                    && !operation_id.uuid().is_nil() => {}
                _ => return Err(codec::invalid()),
            },
            MemberDisposition::Transferred {
                transfer,
                target_obligation_id,
                target_graph_id,
                asset_id,
                operation_id,
            } => {
                if *operation_id != value.operation_id
                    || *target_graph_id == graph_id
                    || transfer.target_member_id == id
                {
                    return Err(codec::invalid());
                }
                validate_transfer_identity(envelope, transfer)?;
                let _ = (target_obligation_id, asset_id); // Cross-row equality checked in restoration/transaction.
            }
        }
    }
    fixed_probe::validate_bounded_audit_size(value)?;
    Ok(())
}
fn validate_transfer_identity(
    envelope: EnvelopeRef<'_>,
    transfer: &MemberTransfer,
) -> Result<(), CustodyError> {
    match (envelope.planned, envelope.observed, &transfer.identity) {
        (
            MemberPlan::SourceV1 { source: plan, .. },
            Some(Observed::SourceV1 { source: observed }),
            TransferIdentity::SourceV1 {
                source,
                retained_copy_ids,
                closed_copies,
            },
        ) if source == observed => {
            let retained: BTreeSet<_> = retained_copy_ids.iter().copied().collect();
            let closed: BTreeSet<_> = closed_copies.iter().map(|c| c.copy().copy_id).collect();
            let planned: BTreeSet<_> = plan.planned_copies.iter().map(|c| c.copy_id).collect();
            if retained.is_empty()
                || retained.len() != retained_copy_ids.len()
                || closed.len() != closed_copies.len()
                || !retained.is_disjoint(&closed)
                || retained.union(&closed).copied().collect::<BTreeSet<_>>() != planned
                || retained
                    .iter()
                    .any(|id| !source.copies.iter().any(|c| c.copy_id == *id))
                || closed_copies
                    .iter()
                    .any(|c| !plan.planned_copies.contains(c.copy()))
            {
                return Err(codec::invalid());
            }
            validate_copy_closures(plan, envelope.observed, closed_copies)?;
            Ok(())
        }
        (
            MemberPlan::ScratchAssetsV1 { .. },
            Some(Observed::ScratchAssetsV1 { scratch: observed }),
            TransferIdentity::ScratchAssetsV1 { scratch },
        ) if scratch == observed => Ok(()),
        (
            MemberPlan::ScratchAssetsV3 {
                plan: source_plan, ..
            },
            Some(Observed::ScratchAssetsV3 { state }),
            TransferIdentity::ScratchAssetsV3 { plan, snapshot },
        ) if plan == source_plan
            && snapshot.state == *state
            && snapshot.member_id == transfer.source_member_id
            && snapshot.version == 1 =>
        {
            scratch::bootstrap::validate_frozen_snapshot_ref_shape(plan, snapshot)
        }
        _ => Err(codec::invalid()),
    }
}
pub(crate) fn validate_retained_assets(
    manifest: &Manifest,
    custody: &RetainedAssets,
) -> Result<(), CustodyError> {
    if custody.version != 1
        || custody.target_graph_id != manifest.graph_id
        || custody.target_owner_id != manifest.owner_id
        || custody.producer_graph_id == custody.target_graph_id
        || custody.producer_obligation_id == custody.target_obligation_id
        || custody.transfers.is_empty()
        || custody.transfers.len() != manifest.members.len()
        || custody.reader_ids.len() > codec::ACTIVE_LIMIT
        || custody.reader_ids.iter().collect::<BTreeSet<_>>().len() != custody.reader_ids.len()
        || custody.directory_object.file_type != FileType::Directory
    {
        return Err(codec::invalid());
    }
    codec::long_text(&custody.rendition_id)?;
    codec::long_text(&custody.directory_path)?;
    custody.directory_object.validate()?;
    if !std::path::Path::new(&custody.directory_path).is_absolute() {
        return Err(codec::invalid());
    }
    let sources: BTreeSet<_> = custody
        .transfers
        .iter()
        .map(|t| t.source_member_id)
        .collect();
    let targets: BTreeSet<_> = custody
        .transfers
        .iter()
        .map(|t| t.target_member_id)
        .collect();
    if sources.len() != custody.transfers.len()
        || targets.len() != custody.transfers.len()
        || !sources.is_disjoint(&targets)
    {
        return Err(codec::invalid());
    }
    for member in &manifest.members {
        if !targets.iter().any(|id| id.uuid() == member.member_id()) {
            return Err(codec::invalid());
        }
        match member {
            MemberPlan::SourceV1 { source, .. } => {
                if source.planned_copies.iter().any(|copy| !matches!(copy.owner, CopyOwner::RetainedAssets { asset_id, source_member_id } if asset_id == custody.asset_id && source_member_id == source.member_id)) { return Err(codec::invalid()); }
            },
            MemberPlan::ScratchAssetsV1 { scratch, .. } if scratch.asset_id == custody.asset_id && scratch.directory_path == custody.directory_path && scratch.directory_object == custody.directory_object => {},
            _ => return Err(codec::invalid()),
        }
    }
    super::retained_minimum_resources(manifest)?;
    let expected_readers: BTreeSet<_> = manifest
        .members
        .iter()
        .filter_map(|m| match m {
            MemberPlan::ScratchAssetsV1 { scratch, .. } => Some(&scratch.inventory.readers),
            _ => None,
        })
        .flatten()
        .map(|r| r.owner_id)
        .collect();
    if expected_readers != custody.reader_ids.iter().copied().collect() {
        return Err(codec::invalid());
    }
    if let Reconciliation::OldDomainRequired { owner_id, domain } = &custody.reconciliation {
        if *owner_id != custody.target_owner_id || domain.daemon_owner_id != *owner_id {
            return Err(codec::invalid());
        }
        domain.validate()?;
    }
    codec::encode(custody)?;
    Ok(())
}

fn validate_copy_closures(
    plan: &SourcePlan,
    observed: &Option<Observed>,
    copies: &[CopyClosed],
) -> Result<(), CustodyError> {
    for copy in copies {
        match copy {
            CopyClosed::ProvenNeverAcquired { copy, .. } => {
                if matches!(observed, Some(Observed::SourceV1 { source }) if source.copies.iter().any(|c| c.copy_id == copy.copy_id))
                {
                    return Err(codec::invalid());
                }
            }
            CopyClosed::DomainExtinct { domain, .. } => {
                if domain != &plan.filesystem_domain
                    || !matches!(domain.os_boot, BootIdentity::Known { .. })
                    || !matches!(domain.mount_namespace, NativeValue::Known { .. })
                {
                    return Err(codec::invalid());
                }
            }
            CopyClosed::ActualOwnedClose { .. } => {}
        }
    }
    Ok(())
}

// Cross-member consistency remains audit validation, never join authority.
fn validate_unentered_planning_roots<const N: usize>(
    settlement: &Settlement,
    roots: [Id; N],
) -> Result<(), CustodyError> {
    for root in roots {
        if !settlement.members.iter().any(|member| matches!(member,
            MemberDisposition::Closed { member_id, fact: ClosedFact::LegacyNeverAcquiredV1 { planned, operation_id } }
                if *member_id == root && planned.member_id == root.uuid()
                    && *operation_id == settlement.operation_id)) { return Err(codec::invalid()); }
    }
    Ok(())
}

fn probe_owners_match<const N: usize>(owners: &[OwnerClosed], expected: [(Id, Id); N]) -> bool {
    owners.len() == N
        && expected.iter().all(|(id, op)| {
            owners
                .iter()
                .any(|closed| closed.owner_id == *id && closed.operation_id == *op)
        })
}

fn planning_root_joined<'a>(
    settlement: &Settlement,
    mut envelopes: impl Iterator<Item = EnvelopeRef<'a>>,
    root: Id,
) -> bool {
    let Some(envelope) = envelopes.find(|envelope| envelope.planned.member_id() == root.uuid())
    else {
        return false;
    };
    let Some(Observed::LegacyV1 { identity }) = envelope.observed else {
        return false;
    };
    settlement.members.iter().any(|member| {
        matches!(member,
        MemberDisposition::Closed { member_id, fact: ClosedFact::LegacyV1 { fact } }
            if *member_id == root && fact.object_identity == identity.object_identity)
    })
}

fn validate_hevc_refinement_close<'a>(
    settlement: &Settlement,
    envelopes: impl Iterator<Item = EnvelopeRef<'a>>,
    task: &FixedProbeDiscoverTaskV2,
    refinement: &FixedProbeRefinementClosedV2,
) -> Result<(), CustodyError> {
    let arm = &task.hevc_configuration;
    let Some(
        [CopyClosed::ActualOwnedClose { .. }, CopyClosed::ActualOwnedClose {
            operation_id: document_close,
            ..
        }, child],
    ) = probe_v2_source_copies(settlement, task.original.source_member_id)
    else {
        return Err(codec::invalid());
    };
    if *document_close != task.original.document_close_operation_id
        || !matches!(child.copy().owner, CopyOwner::OwnedRoot { root_member_id, .. }
        if root_member_id == arm.root_member_id)
    {
        return Err(codec::invalid());
    }
    match refinement {
        FixedProbeRefinementClosedV2::OriginalJoined { root_close_operation_id, owners } => {
            if *root_close_operation_id != arm.root_close_operation_id
                || !probe_owners_match(owners, [
                    (arm.source_child_owner_id, arm.source_child_close_operation_id),
                    (arm.stdout_owner_id, arm.stdout_close_operation_id),
                    (arm.diagnostic_owner_id, arm.diagnostic_close_operation_id),
                ])
                || !planning_root_joined(settlement, envelopes, arm.root_member_id)
                || !matches!(child, CopyClosed::ActualOwnedClose { operation_id, .. }
                    if *operation_id == *root_close_operation_id)
            {
                return Err(codec::invalid());
            }
        }
        FixedProbeRefinementClosedV2::NeverEntered { operation_id } => {
            if *operation_id != settlement.operation_id
                || !matches!(child, CopyClosed::ProvenNeverAcquired { operation_id: child_op, .. }
                    if child_op == operation_id)
                || !settlement.members.iter().any(|member| matches!(member,
                    MemberDisposition::Closed {
                        member_id, fact: ClosedFact::LegacyNeverAcquiredV1 { operation_id: root_op, .. }
                    } if *member_id == arm.root_member_id && root_op == operation_id))
            {
                return Err(codec::invalid());
            }
        }
    }
    Ok(())
}

fn probe_v2_source_copies(settlement: &Settlement, source_member: Id) -> Option<&[CopyClosed]> {
    settlement.members.iter().find_map(|member| match member {
        MemberDisposition::Closed {
            member_id,
            fact: ClosedFact::FixedProbeDiscoverSourceV2 { copies, .. },
        } if *member_id == source_member => Some(copies.as_slice()),
        _ => None,
    })
}

fn validate_unentered_probe_v2<'a>(
    settlement: &Settlement,
    mut envelopes: impl Iterator<Item = EnvelopeRef<'a>>,
    task: &FixedProbeDiscoverTaskV2,
    registered: bool,
) -> Result<(), CustodyError> {
    let original = &task.original;
    validate_unentered_planning_roots(
        settlement,
        [
            original.version_root_member_id,
            original.document_root_member_id,
            task.hevc_configuration.root_member_id,
        ],
    )?;
    let Some(
        [parent, CopyClosed::ProvenNeverAcquired {
            operation_id: document_op,
            ..
        }, CopyClosed::ProvenNeverAcquired {
            operation_id: refinement_op,
            ..
        }],
    ) = probe_v2_source_copies(settlement, original.source_member_id)
    else {
        return Err(codec::invalid());
    };
    if *document_op != settlement.operation_id || *refinement_op != settlement.operation_id {
        return Err(codec::invalid());
    }
    if registered {
        let source = envelopes
            .find(|envelope| envelope.planned.member_id() == original.source_member_id.uuid());
        if !matches!(parent, CopyClosed::ActualOwnedClose { .. })
            || !matches!(source.and_then(|envelope| envelope.observed.as_ref()),
                Some(Observed::FixedProbeDiscoverSourceV2 { source })
                    if source.copies.as_slice() == std::slice::from_ref(parent.copy()))
        {
            return Err(codec::invalid());
        }
    }
    Ok(())
}

fn validate_unentered_probe_child<'a>(
    settlement: &Settlement,
    mut envelopes: impl Iterator<Item = EnvelopeRef<'a>>,
    task: &FixedProbeDiscoverTaskV1,
) -> Result<(), CustodyError> {
    let envelope = envelopes.find(|envelope| matches!(envelope.planned,
        MemberPlan::FixedProbeDiscoverSourceV1 { source, .. } if source.member_id == task.source_member_id))
        .ok_or_else(codec::invalid)?;
    let MemberPlan::FixedProbeDiscoverSourceV1 { source, .. } = envelope.planned else {
        return Err(codec::invalid());
    };
    let [parent, child] = source.planned_copies.as_slice() else {
        return Err(codec::invalid());
    };
    if !matches!(child.owner, CopyOwner::OwnedRoot { root_member_id, .. } if root_member_id == task.document_root_member_id)
        || !matches!(envelope.observed, Some(Observed::FixedProbeDiscoverSourceV1 { source: observed })
            if observed.copies.as_slice() == std::slice::from_ref(parent))
    {
        return Err(codec::invalid());
    }
    if !settlement.members.iter().any(|member| matches!(member,
        MemberDisposition::Closed { member_id, fact: ClosedFact::FixedProbeDiscoverSourceV1 { copies, .. } }
            if *member_id == source.member_id && matches!(copies.as_slice(),
                [CopyClosed::ActualOwnedClose { copy: actual_parent, operation_id: parent_close },
                 CopyClosed::ProvenNeverAcquired { copy: actual_child, operation_id }]
                    if actual_parent == parent && !parent_close.uuid().is_nil()
                        && actual_child == child && *operation_id == settlement.operation_id))) { return Err(codec::invalid()); }
    Ok(())
}

fn validate_engine_prelaunch_join<'a>(
    settlement: &Settlement,
    mut envelopes: impl Iterator<Item = EnvelopeRef<'a>> + Clone,
    join: Id,
) -> Result<(), CustodyError> {
    validate_registered_join_operation(settlement, join)?;
    let mut probes = settlement
        .members
        .iter()
        .filter_map(|disposition| match disposition {
            MemberDisposition::Closed {
                fact:
                    ClosedFact::FixedProbeDiscoverTaskV1 {
                        task,
                        join_operation_id,
                        ..
                    },
                ..
            } => Some((*join_operation_id, Some(task))),
            MemberDisposition::Closed {
                fact:
                    ClosedFact::FixedProbeDiscoverTaskV2 {
                        join_operation_id, ..
                    },
                ..
            } => Some((*join_operation_id, None)),
            _ => None,
        });
    let (probe_join, legacy_probe) = probes.next().ok_or_else(codec::invalid)?;
    if probe_join == join
        || probe_join == settlement.operation_id
        || probe_join.uuid().is_nil()
        || probes.next().is_some()
    {
        return Err(codec::invalid());
    }
    if let Some(task) = legacy_probe {
        // The mixed row requires positive probe, root and source closure.
        // Existing V1-only rows keep their historical validation rules.
        if ![task.version_root_member_id, task.document_root_member_id]
            .into_iter()
            .all(|root| planning_root_joined(settlement, envelopes.clone(), root))
        {
            return Err(codec::invalid());
        }
        let (source, observed) = envelopes
            .find_map(|envelope| match (envelope.planned, envelope.observed) {
                (
                    MemberPlan::FixedProbeDiscoverSourceV1 { source, .. },
                    Some(Observed::FixedProbeDiscoverSourceV1 { source: observed }),
                ) if source.member_id == task.source_member_id => Some((source, observed)),
                _ => None,
            })
            .ok_or_else(codec::invalid)?;
        let [parent, child] = source.planned_copies.as_slice() else {
            return Err(codec::invalid());
        };
        if !matches!(child.owner, CopyOwner::OwnedRoot { root_member_id, .. }
            if root_member_id == task.document_root_member_id)
            || !observed.copies.contains(parent)
            || !observed.copies.contains(child)
            || !settlement.members.iter().any(|member| matches!(member,
                MemberDisposition::Closed {
                    member_id, fact: ClosedFact::FixedProbeDiscoverSourceV1 { copies, .. },
                } if *member_id == task.source_member_id
                    && matches!(copies.as_slice(), [
                        CopyClosed::ActualOwnedClose { copy: actual_parent, operation_id: parent_close },
                        CopyClosed::ActualOwnedClose { copy: actual_child, operation_id: child_close },
                    ] if actual_parent == parent && !parent_close.uuid().is_nil()
                        && actual_child == child && *child_close == task.document_close_operation_id)
            ))
        {
            return Err(codec::invalid());
        }
    }
    Ok(())
}

fn validate_registered_join_operation(
    settlement: &Settlement,
    join: Id,
) -> Result<(), CustodyError> {
    // Registered tasks have distinct original JoinHandles; a single joined
    // task cannot stand in for both. These are audit identities, not authority.
    if join == settlement.operation_id || settlement.members.iter().filter(|member| matches!(member,
        MemberDisposition::Closed { fact: ClosedFact::FixedProbeDiscoverTaskNeverEnteredV1 { join_operation_id, .. }
            | ClosedFact::FixedProbeDiscoverTaskNeverEnteredV2 { join_operation_id, .. }
            | ClosedFact::FixedPlanningEngineTaskNeverEnteredV1 { join_operation_id, .. }
            | ClosedFact::FixedPlanningEnginePrelaunchRefusedV1 { join_operation_id, .. }, .. }
                if *join_operation_id == join)).count() != 1 { return Err(codec::invalid()); }
    Ok(())
}
