//! Node-local durable physical-obligation custody.
//!
//! Only the core runtime may mutate custody. Public snapshots/codecs are data,
//! never receipt or launch authority. Initialize under the existing daemon lock
//! before startup cleanup. No journal operation touches the accounting mutex.
// Test fixtures use unwrap/unwrap_err as assertions; the production build
// retains the workspace lint and is checked separately by strict Clippy.
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        reason = "custody fixture setup and expected-refusal assertions deliberately fail the test on the opposite result"
    )
)]

#[cfg(any(target_os = "linux", test))]
mod boot_id;
mod codec;
pub(crate) mod codec_v2;
#[cfg(any(target_os = "linux", test))]
mod container_exit;
#[cfg(target_os = "linux")]
pub(crate) use container_exit::outside_pid_namespace;
#[cfg(target_os = "linux")]
mod direct_exit;
#[cfg(any(target_os = "linux", test))]
mod ended_processes;
mod planning_exit;
#[cfg(target_os = "linux")]
mod reboot_exit;
#[cfg(target_os = "linux")]
pub(crate) mod recovery;
#[cfg(target_os = "linux")]
mod rolling_copy_reader_exit;
mod schema;
mod storage;
pub(crate) use storage::verify_settled_legacy_installation;
#[cfg(test)]
mod tests;
mod transaction;
mod worker;

use crate::adaptive_resources::{
    PhysicalCloseReceipt, PhysicalRetirementReceipt, ReservationBinding, ResourceVector,
};
pub use codec::{
    Adapter, BootIdentity, ClosedMemberFact, Manifest, MemberKind, ObservedIdentity, PlannedMember,
    PlatformDomain, ProcessIdentity, RecoveryMethod,
};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;
#[cfg(all(target_os = "linux", test))]
pub(crate) use worker::fixtures::CommitFault;
#[cfg(target_os = "linux")]
pub(crate) use worker::owned_operation_requested_bytes;
pub use worker::{CustodyJournal, PendingOperation};

/// The journal refuses new obligations beyond this many unsettled ones.
pub const ACTIVE_OBLIGATION_LIMIT: usize = codec::ACTIVE_LIMIT;

// Numeric projection only. A caller must separately hold one of the two
// accepted extinction proofs for this exact local rolling-copy graph:
// restart's PID-namespace proof (`RollingCopyReadersExtinctV1`), or live,
// kernel-denied process creation (the root's `process::no_fork_root` seccomp
// filter) plus the root's wait with status, its joined parser, both pipes
// closed, its empty process group and no hold
// (`runtime::operations::copy_vod::joined_copy_extinct`).
pub(crate) fn extinct_rolling_copy_capacity(
    mut resources: ResourceVector,
) -> Option<ResourceVector> {
    if resources.cpu_ns_per_second == 0
        || resources.processes != 1
        || resources.hardware_slots != 0
        || resources.tuner_slots != 0
    {
        return None;
    }
    resources.cpu_ns_per_second = 0;
    resources.processes = 0;
    Some(resources)
}

/// What a producer still takes once the host has rebooted: the disk space of
/// its files. Its processes, memory, descriptors and hardware sessions ended
/// with the boot (`ended_processes::rebooted_producers`).
pub(crate) fn rebooted_producer_capacity(resources: ResourceVector) -> ResourceVector {
    ResourceVector {
        scratch_bytes: resources.scratch_bytes,
        ..ResourceVector::default()
    }
}

/// Obligations of THIS process whose rolling-copy process tree was proven
/// extinct live (`runtime::operations::copy_vod::joined_copy_extinct`).
/// Their rows keep full R and the unknown-peak claim until settlement, but no
/// longer own a live producer, so journal admission stops counting that peak
/// exactly when the ledger does. Process-local evidence, never persisted: a
/// restart derives its own exemption from `RollingCopyReadersExtinctV1`.
#[derive(Clone, Default)]
struct LiveExtinctCopies(Arc<std::sync::Mutex<std::collections::BTreeSet<Uuid>>>);
impl LiveExtinctCopies {
    /// A poisoned set records nothing: the row then keeps serializing, and
    /// `false` tells the caller to keep the ledger's claim too.
    #[cfg(any(test, target_os = "linux"))]
    fn record(&self, obligation: Uuid) -> bool {
        let Ok(mut copies) = self.0.lock() else {
            return false;
        };
        copies.insert(obligation);
        true
    }
    fn settled(&self, obligation: Uuid) {
        if let Ok(mut copies) = self.0.lock() {
            copies.remove(&obligation);
        }
    }
    fn contains(&self, obligation: Uuid) -> bool {
        self.0
            .lock()
            .is_ok_and(|copies| copies.contains(&obligation))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    UnsupportedStorage,
    UnreadableAuthority,
    IdentityMismatch,
    InvalidCommand,
    Conflict,
    /// Another unsettled producer holds the node's producer slot. A later
    /// request can outlive this; every other conflict is a custody fault.
    ProducerBusy,
    Exhausted,
    QueueFull,
    Deadline,
    WorkerStopped,
    Storage,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitCertainty {
    NotStarted,
    RolledBack,
    Unknown,
}
#[derive(Clone, Debug, thiserror::Error, Serialize)]
#[error("{message}")]
pub struct CustodyError {
    pub kind: ErrorKind,
    pub operation_id: Option<Uuid>,
    pub obligations: Vec<Uuid>,
    pub certainty: CommitCertainty,
    /// Sanitized constant description; never native paths, SQL, or owner data.
    pub message: &'static str,
}
impl CustodyError {
    pub(crate) fn invalid_reference() -> Self {
        Self::new(
            ErrorKind::UnreadableAuthority,
            "invalid typed custody reference",
        )
    }
    fn new(kind: ErrorKind, message: &'static str) -> Self {
        Self {
            kind,
            operation_id: None,
            obligations: Vec::new(),
            certainty: CommitCertainty::NotStarted,
            message,
        }
    }
    fn bind(mut self, operation: Uuid, obligations: Vec<Uuid>) -> Self {
        self.operation_id = Some(operation);
        self.obligations = obligations;
        self
    }
}
impl From<std::io::Error> for CustodyError {
    fn from(_: std::io::Error) -> Self {
        Self::new(ErrorKind::Storage, "custody filesystem operation failed")
    }
}
impl From<rusqlite::Error> for CustodyError {
    fn from(_: rusqlite::Error) -> Self {
        Self::new(ErrorKind::Storage, "custody SQLite operation failed")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallationContext {
    FirstInstallation,
    Existing,
}
#[derive(Clone, Debug)]
pub struct OwnerIdentity {
    pub owner_id: Uuid,
    pub node_id: String,
    pub cluster_id: String,
    pub os_boot: BootIdentity,
    pub daemon_process: ProcessIdentity,
    pub platform_domain: PlatformDomain,
}
/// Startup-only composition inputs. The caller must clone the actual held
/// daemon directory lock. The worker retains it until drain.
pub struct OpenOptions {
    pub data_dir: PathBuf,
    pub excluded_roots: Vec<PathBuf>,
    pub installation: InstallationContext,
    pub owner: OwnerIdentity,
    pub daemon_lock: DaemonLockGuard,
    pub queue_capacity: usize,
}

impl OpenOptions {
    pub(crate) fn from_daemon_startup(
        data_dir: PathBuf,
        excluded_roots: Vec<PathBuf>,
        installation: InstallationContext,
        owner: OwnerIdentity,
        daemon_lock: &File,
    ) -> Result<Self, crate::error::StoreError> {
        use crate::error::StoreError;
        let held = crate::media_io::identity_in_place(daemon_lock).map_err(|_| {
            StoreError::Migration("resource custody lock identity unavailable".into())
        })?;
        let expected = crate::fs_secure::regular_file_identity_nofollow_blocking(
            &data_dir.join(crate::storage::native::DIRECTORY_LOCK_FILENAME),
        )
        .map_err(|_| StoreError::Migration("resource custody lock path unavailable".into()))?;
        if !held.same_inode(expected) {
            return Err(StoreError::Migration(
                "resource custody data root does not match retained daemon lock".into(),
            ));
        }
        let file = daemon_lock.try_clone().map_err(|_| {
            StoreError::Migration("resource custody daemon lock retention failed".into())
        })?;
        Ok(Self {
            data_dir,
            excluded_roots,
            installation,
            owner,
            daemon_lock: DaemonLockGuard::from_held_lock(file),
            queue_capacity: 64,
        })
    }
}

/// Only existing core startup/store ownership can construct this guard. A path
/// or arbitrary public file supplied by a daemon/request caller is not authority.
pub struct DaemonLockGuard(Arc<File>);
impl DaemonLockGuard {
    pub(crate) fn from_held_lock(file: File) -> Self {
        Self(Arc::new(file))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Prepared,
    AcquisitionPossible,
    Sealed,
    UnknownHeld,
    Settled,
}
impl Phase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::AcquisitionPossible => "acquisition_possible",
            Self::Sealed => "sealed",
            Self::UnknownHeld => "unknown_held",
            Self::Settled => "settled",
        }
    }
    fn parse(s: &str) -> Result<Self, CustodyError> {
        match s {
            "prepared" => Ok(Self::Prepared),
            "acquisition_possible" => Ok(Self::AcquisitionPossible),
            "sealed" => Ok(Self::Sealed),
            "unknown_held" => Ok(Self::UnknownHeld),
            "settled" => Ok(Self::Settled),
            _ => Err(codec::invalid()),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Video,
    Audio,
    Companion,
}
impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Companion => "companion",
        }
    }
    fn parse(s: &str) -> Result<Self, CustodyError> {
        match s {
            "video" => Ok(Self::Video),
            "audio" => Ok(Self::Audio),
            "companion" => Ok(Self::Companion),
            _ => Err(codec::invalid()),
        }
    }
}
#[derive(Clone, Debug)]
pub struct MemberRecord {
    pub plan: PlannedMember,
    pub phase: String,
    pub observed: Option<ObservedIdentity>,
}
#[derive(Clone, Debug)]
pub(crate) struct TypedMemberRecord {
    pub envelope: codec_v2::Envelope,
    pub phase: String,
}
#[derive(Clone, Debug)]
pub(crate) enum ObligationInventory {
    LegacyV1 {
        manifest: Manifest,
        // Preserve the validated historical per-member observations in the
        // snapshot. They remain audit state, never a physical close proof.
        #[cfg_attr(
            not(test),
            expect(
                dead_code,
                reason = "legacy member observations stay in the reconstructed journal inventory; current production recovery only consumes its manifest"
            )
        )]
        members: Vec<MemberRecord>,
    },
    TypedV2 {
        manifest: codec_v2::Manifest,
        members: Vec<TypedMemberRecord>,
    },
}
#[derive(Clone, Debug)]
pub(crate) struct RetainedAssetOwner {
    pub obligation_id: Uuid,
    pub custody: codec_v2::RetainedAssetsDocument,
}
#[derive(Clone, Debug)]
pub struct ObligationRecord {
    pub obligation_id: Uuid,
    pub graph_id: Uuid,
    pub owner_id: Uuid,
    pub allocation_epoch: u64,
    pub resources: ResourceVector,
    pub(crate) memory_claim: crate::adaptive_resources::MemoryClaim,
    pub trial_group_id: Option<Uuid>,
    pub phase: Phase,
    pub sequence: i64,
    pub(crate) inventory: ObligationInventory,
    pub hold_reason: Option<String>,
    /// Reconstruction is cleanup-only regardless of the persisted phase.
    pub cleanup_only: bool,
}
#[derive(Clone, Debug)]
pub struct FamilyEdge {
    pub family_id: Uuid,
    pub role: Role,
    pub obligation_id: Uuid,
}
/// Complete accounting, not a paginated diagnostic. ALL records are cleanup-only
/// after restart, including intact prepared candidates lacking a fencing proof.
#[derive(Clone, Debug)]
pub struct RecoverySnapshot {
    pub journal_id: Uuid,
    pub installation_id: Uuid,
    pub obligations: Vec<ObligationRecord>,
    /// One source-validated representative per active obligation. The journal
    /// validates and retains the complete multi-family authority on disk.
    pub families: Vec<FamilyEdge>,
    pub(crate) family_authority: FamilyAuthority,
    pub(crate) retained_assets: Vec<RetainedAssetOwner>,
    pub total: ResourceVector,
    pub trial_groups: Vec<Uuid>,
    pub protected_paths: Vec<PathBuf>,
    /// Native old-owner identities needed by a positive fencing backend.
    pub owners: Vec<OwnerIdentity>,
    /// Append-only effective custodians for retained S; historical R→S owners
    /// in obligations and custody documents remain unchanged.
    pub(crate) recovered_s_holders: Vec<RecoveredSHolder>,
    /// Append-only current custodians for imported, exited fixed producers.
    pub(crate) recovered_r_holders: Vec<RecoveredRHolder>,
}

#[derive(Clone, Debug)]
pub(crate) struct FamilyAuthority {
    active_edge_count: u64,
    active_edges_sha256: [u8; 32],
    representatives_sha256: [u8; 32],
}

impl FamilyAuthority {
    pub(crate) fn from_validated_rows(
        active_edge_count: u64,
        active_edges_sha256: [u8; 32],
        representatives: &[FamilyEdge],
    ) -> Self {
        Self {
            active_edge_count,
            active_edges_sha256,
            representatives_sha256: family_edges_digest(representatives),
        }
    }

    pub(crate) fn matches(&self, representatives: &[FamilyEdge]) -> bool {
        self.active_edge_count >= representatives.len() as u64
            && self.representatives_sha256 == family_edges_digest(representatives)
    }

    pub(crate) fn same_complete_rows(&self, other: &Self) -> bool {
        self.active_edge_count == other.active_edge_count
            && self.active_edges_sha256 == other.active_edges_sha256
    }
}

pub(crate) fn family_edges_digest(edges: &[FamilyEdge]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for edge in edges {
        hash.update(edge.family_id.as_bytes());
        hash.update([match edge.role {
            Role::Video => 0,
            Role::Audio => 1,
            Role::Companion => 2,
        }]);
        hash.update(edge.obligation_id.as_bytes());
    }
    hash.finalize().into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecoveredSHolder {
    pub(crate) obligation_id: Uuid,
    pub(crate) adoption_sequence: i64,
    pub(crate) operation_id: Uuid,
    pub(crate) previous_owner_id: Uuid,
    pub(crate) current_owner_id: Uuid,
    pub(crate) original_s_sequence: i64,
    pub(crate) head: codec_v2::scratch::AssetEventRefV1,
    pub(crate) frozen_digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecoveredRHolder {
    pub(crate) obligation_id: Uuid,
    pub(crate) adoption_sequence: i64,
    pub(crate) operation_id: Uuid,
    pub(crate) previous_owner_id: Uuid,
    pub(crate) current_owner_id: Uuid,
    pub(crate) original_r_sequence: i64,
    pub(crate) head: codec_v2::scratch::AssetEventRefV1,
    pub(crate) root_member_id: Uuid,
    pub(crate) root_pid: u32,
    pub(crate) root_creation_marker: u64,
}

/// Private runtime capability, never deserialized from an obligation row.
#[derive(Clone, Debug)]
pub(crate) struct ObligationHandle {
    journal_id: Uuid,
    owner_id: Uuid,
    obligation_id: Uuid,
    graph_id: Uuid,
    runtime_binding: ReservationBinding,
    #[cfg(target_os = "linux")]
    recovery: Option<RecoveryAuthority>,
}
#[cfg(target_os = "linux")]
#[derive(Clone, Debug)]
enum RecoveryAuthority {
    RetainedS(crate::adaptive_resources::runtime::recovery::RecoveredSAuthority),
    ProducerR(crate::adaptive_resources::runtime::recovery::RecoveredRAuthority),
}
#[cfg(target_os = "linux")]
impl RecoveryAuthority {
    fn journal_id(&self) -> Uuid {
        match self {
            Self::RetainedS(value) => value.journal_id(),
            Self::ProducerR(value) => value.journal_id(),
        }
    }
    fn current_owner_id(&self) -> Uuid {
        match self {
            Self::RetainedS(value) => value.current_owner_id(),
            Self::ProducerR(value) => value.current_owner_id(),
        }
    }
    fn obligation_id(&self) -> Uuid {
        match self {
            Self::RetainedS(value) => value.obligation_id(),
            Self::ProducerR(value) => value.obligation_id(),
        }
    }
    fn binding(&self) -> ReservationBinding {
        match self {
            Self::RetainedS(value) => value.binding(),
            Self::ProducerR(value) => value.binding(),
        }
    }
}
impl ObligationHandle {
    #[cfg(target_os = "linux")]
    pub(crate) fn recovery_authority(
        &self,
    ) -> Option<&crate::adaptive_resources::runtime::recovery::RecoveredSAuthority> {
        match self.recovery.as_ref() {
            Some(RecoveryAuthority::RetainedS(authority)) => Some(authority),
            _ => None,
        }
    }
    #[cfg(target_os = "linux")]
    pub(crate) fn producer_recovery_authority(
        &self,
    ) -> Option<&crate::adaptive_resources::runtime::recovery::RecoveredRAuthority> {
        match self.recovery.as_ref() {
            Some(RecoveryAuthority::ProducerR(authority)) => Some(authority),
            _ => None,
        }
    }
    pub(crate) fn obligation_id(&self) -> Uuid {
        self.obligation_id
    }
    pub(crate) fn graph_id(&self) -> Uuid {
        self.graph_id
    }
}
#[derive(Clone, Debug)]
pub(crate) struct FamilyHandle {
    journal_id: Uuid,
    family_id: Uuid,
}
/// Each role names either a new index in this atomic bundle or retained custody.
#[derive(Clone, Debug)]
#[cfg_attr(
    target_os = "linux",
    expect(
        clippy::large_enum_variant,
        reason = "Retained handles stay inline in each bounded family role; boxing adds a separate allocation to its existing structural layout."
    )
)]
pub(crate) enum RoleTarget {
    New(usize),
    Retained(ObligationHandle),
}
#[derive(Clone, Debug)]
pub(crate) struct FamilyRequest {
    pub family: FamilyHandle,
    pub roles: Vec<(Role, RoleTarget)>,
}
#[derive(Clone, Debug)]
pub(crate) struct NewObligation {
    pub runtime_binding: ReservationBinding,
    pub allocation_epoch: u64,
    pub resources: ResourceVector,
    /// The ACTUAL graph generation/process_instance, not another UUID pair.
    pub manifest: Manifest,
}
#[derive(Clone, Debug)]
pub(crate) struct PrepareBatch {
    pub obligations: Vec<NewObligation>,
    pub families: Vec<FamilyRequest>,
    pub trial: bool,
}
/// New typed records use the existing journal/queue and family accounting. They
/// never reinterpret historical v1 documents or acquire resources themselves.
#[derive(Clone, Debug)]
pub(crate) struct TypedNewObligation {
    pub runtime_binding: ReservationBinding,
    pub allocation_epoch: u64,
    pub resources: ResourceVector,
    pub memory_claim: crate::adaptive_resources::MemoryClaim,
    pub manifest: codec_v2::Manifest,
}
#[derive(Clone, Debug)]
pub(crate) struct TypedPrepareBatch {
    pub obligations: Vec<TypedNewObligation>,
    pub families: Vec<FamilyRequest>,
    pub trial: bool,
}
#[derive(Clone, Debug)]
pub(crate) struct PreparedBatch {
    pub obligations: Vec<ObligationHandle>,
    pub sequence: i64,
    // Production has already checked queued trial == committed trial before
    // returning this acknowledgment. Durable obligation trial state remains.
    #[cfg(test)]
    pub trial_group_id: Option<Uuid>,
}
#[derive(Clone, Debug)]
pub(crate) struct TransitionKey {
    pub handle: ObligationHandle,
    pub operation_id: Uuid,
    pub expected_sequence: i64,
}
/// No Clone/serde: actual physical proof survives cancellation in the owner book.
#[derive(Debug)]
pub(crate) struct PhysicalSettlement {
    pub receipt: PhysicalCloseReceipt,
    pub facts: Vec<ClosedMemberFact>,
}

/// Typed retained-S close audit paired with the original nonclone physical
/// receipt. The settlement is data; only the receipt can authorize accounting.
#[derive(Debug)]
pub(crate) struct PhysicalTypedSettlement {
    pub receipt: PhysicalCloseReceipt,
    pub settlement: codec_v2::Settlement,
}

/// Actual physical transfer proof and its complete target obligation. This is
/// retained in the original journal command until the runtime takes it after
/// the exact durable retirement acknowledgment.
/// Original physical retirement capability returned only after its exact
/// durable journal acknowledgement. A pre-COMMIT receipt cannot reach the
/// conserving ledger swap through this type.
#[derive(Debug)]
pub(crate) struct CommittedRetirementReceipt {
    receipt: PhysicalRetirementReceipt,
}
impl CommittedRetirementReceipt {
    pub(crate) fn source_binding(&self) -> ReservationBinding {
        self.receipt.source_binding()
    }
    pub(crate) fn target_binding(&self) -> ReservationBinding {
        self.receipt.target_binding()
    }
    #[cfg(test)]
    pub(crate) fn adapter_fixture(receipt: PhysicalRetirementReceipt) -> Self {
        Self { receipt }
    }
}

#[derive(Debug)]
pub(crate) struct PhysicalAssetRetirement {
    pub receipt: PhysicalRetirementReceipt,
    pub settlement: codec_v2::Settlement,
    pub retained: codec_v2::RetainedAssetsV2,
    pub target_manifest: codec_v2::Manifest,
    pub target_resources: ResourceVector,
    pub target: ObligationHandle,
}

#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "Original mutation payloads stay inline in the retained operation; owned_operation_requested_bytes includes their structural layout, and boxing adds a new allocation during handoff."
)]
pub(crate) enum Mutation {
    Arm {
        members: Vec<Uuid>,
    },
    RecordAcquired {
        identity: ObservedIdentity,
    },
    RecordTypedAcquired {
        envelope: codec_v2::Envelope,
    },
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "retain the V2 journal transition protocol; its generic scratch entry adapter currently has fixture callers while selected production output uses V3"
        )
    )]
    AssetChangeV2 {
        change: codec_v2::scratch::AssetChangeV2,
    },
    AssetChangeV3 {
        change: codec_v2::scratch::bootstrap::AssetChangeV3,
    },
    Seal,
    Hold {
        reason: String,
    },
    CancelPrepared,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "retain the legacy settlement command and original physical receipt; current production finite paths use typed settlement and the generic adapter has fixture callers"
        )
    )]
    Settle(PhysicalSettlement),
    SettleTyped(Box<PhysicalTypedSettlement>),
    RetireWithAssets(Box<PhysicalAssetRetirement>),
}
/// Queue/deadline refusal returns actual proof to the existing cleanup owner.
#[derive(Debug)]
pub(crate) struct RejectedTransition {
    pub error: CustodyError,
    pub key: TransitionKey,
    pub mutation: Mutation,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CommitAck {
    pub operation_id: Uuid,
    pub obligation_id: Uuid,
    pub graph_id: Uuid,
    pub sequence: i64,
    pub phase: Phase,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RetirementAck {
    pub(crate) version: u32,
    pub(crate) operation_id: codec_v2::Id,
    pub(crate) sequence: i64,
    pub(crate) source_obligation_id: codec_v2::Id,
    pub(crate) source_graph_id: codec_v2::Id,
    pub(crate) target_obligation_id: codec_v2::Id,
    pub(crate) target_graph_id: codec_v2::Id,
    pub(crate) asset_id: codec_v2::Id,
}

struct QueuedOperation {
    id: Uuid,
    deadline: Instant,
    command: Command,
}
#[expect(
    clippy::large_enum_variant,
    reason = "The bounded owner-book operation includes this inline command in owned_operation_requested_bytes; boxing changes that allocation model during proof transfer."
)]
enum Command {
    #[cfg(target_os = "linux")]
    ClosePreviousDirect {
        claim: direct_exit::Claim,
        exit: recovery::PositivePreviousOwnerExit,
    },
    #[cfg(target_os = "linux")]
    ClosePreviousPlanning {
        claim: planning_exit::Claim,
        proof: recovery::PositivePreviousNamespaceExtinction,
    },
    #[cfg(target_os = "linux")]
    ClosePreviousBootEndedS {
        claim: reboot_exit::Claim,
        proof: recovery::PositivePreviousBootEnd,
    },
    #[cfg(target_os = "linux")]
    ClosePreviousRollingCopyReaders {
        claim: rolling_copy_reader_exit::Claim,
        proof: recovery::PositivePreviousNamespaceExtinction,
    },
    #[cfg(target_os = "linux")]
    RecoverRetainedS {
        proof: crate::adaptive_resources::runtime::recovery::NativeRetainedSImportProof,
        exit: recovery::PositivePreviousOwnerExit,
    },
    #[cfg(target_os = "linux")]
    RecoverActiveR {
        proof: crate::adaptive_resources::runtime::recovery::NativeActiveRImportProof,
    },
    Prepare {
        batch: PrepareBatch,
        handles: Vec<ObligationHandle>,
        trial: Option<Uuid>,
    },
    PrepareTyped {
        batch: TypedPrepareBatch,
        handles: Vec<ObligationHandle>,
        trial: Option<Uuid>,
    },
    Change {
        key: TransitionKey,
        mutation: Mutation,
    },
}
#[derive(Clone, Debug)]
#[cfg_attr(
    target_os = "linux",
    expect(
        clippy::large_enum_variant,
        reason = "The bounded owner-book result includes its inline target handle in owned_operation_requested_bytes; keep acknowledgment delivery free of a new box allocation."
    )
)]
pub(crate) enum OperationResult {
    #[cfg(target_os = "linux")]
    RecoveredSAdoption(RecoveryAdoptionAck),
    #[cfg(target_os = "linux")]
    RecoveredRAdoption(RecoveryAdoptionAck),
    Prepared(PreparedBatch),
    Changed(CommitAck),
    RetiredWithAssets {
        ack: RetirementAck,
        target: ObligationHandle,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecoveryAdoptionAck {
    pub(crate) operation_id: Uuid,
    pub(crate) obligation_id: Uuid,
    pub(crate) previous_owner_id: Uuid,
    pub(crate) current_owner_id: Uuid,
    pub(crate) sequence: i64,
}
