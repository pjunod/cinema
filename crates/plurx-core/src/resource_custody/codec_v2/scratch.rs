//! Growing finite output audit. The plan contains slots/bounds, never future
//! native objects; the compact projection is checked against durable event rows.
//! These serde values are audit data, NOT native acquisition/closure authority.
pub(crate) mod bootstrap;
mod fold;
pub(crate) mod indexed_recovery;
mod output_view;
pub(crate) use fold::ScratchFold;
use output_view::{validate_outputs_limits, OutputPlanView};
#[cfg(test)]
pub(in crate::resource_custody) mod tests;
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct FileSlotId(pub Id);
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OwnedDirectoryRefV1 {
    pub owning_obligation: Id,
    pub member_id: Id,
    pub directory_id: Id,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
pub(crate) enum DirectoryModeV1 {
    CreateExclusive,
    BorrowExisting {
        asset_owner_ref: OwnedDirectoryRefV1,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DirectoryPlanV2 {
    pub protected_absolute_path: String,
    pub parent_binding: OwnedDirectoryRefV1,
    pub child_component: String,
    pub mode: DirectoryModeV1,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OutputNamingV1 {
    FilmSegmentV1,
    FiniteVodMetadataV2 {
        encoded_process: bool,
    },
    /// Complete immutable background artifact in the original finite S.
    /// The manifest is a separately published, counted native file.
    StaticArtifactV1 {
        encoded_process: bool,
    },
    CopyRollingV1,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OutputNamesV1 {
    pub init: bool,
    pub first_segment: u32,
    pub segment_end_exclusive: u64,
    pub naming: OutputNamingV1,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
pub(crate) enum OutputKey {
    Init,
    Segment { index: u32 },
    Playlist,
    IdentityMetadata,
    EncodedProcessMetadata,
    CompleteArtifactManifest,
}
impl OutputKey {
    /// The published name of this output inside its rendition directory.
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn file_name(self) -> String {
        match self {
            Self::Init => "init.mp4".into(),
            Self::Segment { index } => crate::fmp4::segment_name(u64::from(index)),
            Self::Playlist => "index.m3u8".into(),
            Self::IdentityMetadata => "identity.json".into(),
            Self::EncodedProcessMetadata => "encoded-process".into(),
            Self::CompleteArtifactManifest => "complete-v1.json".into(),
        }
    }
    /// Fixed-name metadata outputs. They publish through the metadata entry
    /// and are journaled as `PublishMetadata`; every other output is media.
    /// Runtime emission and the fold must classify from this one definition.
    pub(crate) const fn is_fixed_metadata(&self) -> bool {
        matches!(
            self,
            Self::IdentityMetadata | Self::EncodedProcessMetadata | Self::CompleteArtifactManifest
        )
    }
}
impl OutputNamesV1 {
    pub(crate) fn contains(&self, key: &OutputKey) -> bool {
        match key {
            OutputKey::Init => self.init,
            OutputKey::Segment { index } => {
                *index >= self.first_segment && u64::from(*index) < self.segment_end_exclusive
            }
            OutputKey::Playlist => matches!(self.naming, OutputNamingV1::CopyRollingV1),
            OutputKey::IdentityMetadata => {
                matches!(
                    self.naming,
                    OutputNamingV1::FiniteVodMetadataV2 { .. }
                        | OutputNamingV1::StaticArtifactV1 { .. }
                )
            }
            OutputKey::EncodedProcessMetadata => matches!(
                self.naming,
                OutputNamingV1::FiniteVodMetadataV2 {
                    encoded_process: true
                } | OutputNamingV1::StaticArtifactV1 {
                    encoded_process: true
                }
            ),
            OutputKey::CompleteArtifactManifest => {
                matches!(self.naming, OutputNamingV1::StaticArtifactV1 { .. })
            }
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
pub(crate) enum AllocationAccountingV1 {
    LogicalAndReportedAllocationV1 {
        allocation_unit_bytes: u64,
        per_object_reserve_bytes: u64,
        directory_reserve_bytes: u64,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScratchLimitsV1 {
    pub resident_file_objects: u32,
    pub resident_logical_bytes: u64,
    pub reserved_storage_bytes: u64,
    pub one_file_logical_bytes: u64,
    pub one_io_payload_bytes: u64,
    pub pending_native_jobs: u16,
    pub live_handles: u32,
    pub reader_leases: u32,
    pub resident_memory_bytes: u64,
    pub allocation: AllocationAccountingV1,
}
impl ScratchLimitsV1 {
    pub(crate) fn storage_for(&self, end: u64) -> Result<u64, CustodyError> {
        let AllocationAccountingV1::LogicalAndReportedAllocationV1 {
            allocation_unit_bytes: unit,
            per_object_reserve_bytes,
            ..
        } = self.allocation;
        end.checked_add(unit.checked_sub(1).ok_or_else(codec::invalid)?)
            .and_then(|n| n.checked_div(unit))
            .and_then(|n| n.checked_mul(unit))
            .and_then(|n| n.checked_add(per_object_reserve_bytes))
            .ok_or_else(codec::invalid)
    }
    pub(crate) fn directory_charge(&self) -> u64 {
        let AllocationAccountingV1::LogicalAndReportedAllocationV1 {
            directory_reserve_bytes,
            ..
        } = self.allocation;
        directory_reserve_bytes
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScratchPlanV2 {
    pub version: u32,
    pub asset_id: Id,
    pub rendition_id: String,
    pub generation_epoch: u64,
    pub filesystem_domain: FilesystemDomain,
    pub directory: DirectoryPlanV2,
    pub outputs: OutputNamesV1,
    pub limits: ScratchLimitsV1,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DirectoryObservedV1 {
    pub directory_id: Id,
    pub native_object: NativeObject,
    pub acquisition_io_id: Id,
    pub held_copy_ids: Vec<Id>,
}
impl DirectoryObservedV1 {
    pub(super) fn resident_heap_bytes(&self) -> Result<u64, CustodyError> {
        let mut bytes = u64::try_from(self.held_copy_ids.capacity())
            .ok()
            .and_then(|n| n.checked_mul(std::mem::size_of::<Id>() as u64))
            .ok_or_else(codec::invalid)?;
        bytes = bytes
            .checked_add(self.native_object.resident_heap_bytes()?)
            .ok_or_else(codec::invalid)?;
        Ok(bytes)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssetEventRefV1 {
    pub operation_id: Id,
    pub revision: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScratchLifecycleV1 {
    Open,
    Freezing,
    Frozen,
    RetainedReadOnly,
    Retiring,
    RetirementUncertain,
    RetiredClosed,
    Closing,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssetTotalsV1 {
    pub resident_file_objects: u32,
    pub logical_bytes: u64,
    pub charged_storage_bytes: u64,
    pub memory_reserved_bytes: u64,
    pub handles_reserved: u32,
    pub readers: u32,
    pub pending_jobs: u16,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScratchStateV2 {
    pub version: u32,
    pub asset_id: Id,
    pub directory: Option<DirectoryObservedV1>,
    pub head: Option<AssetEventRefV1>,
    pub revision: u64,
    pub lifecycle: ScratchLifecycleV1,
    pub totals: AssetTotalsV1,
    /// True only after a known successful directory sync at this exact head.
    #[serde(default)]
    #[serde(skip_serializing_if = "is_false")]
    pub directory_synced: bool,
}
impl ScratchStateV2 {
    pub(super) fn resident_heap_bytes(&self) -> Result<u64, CustodyError> {
        self.directory
            .as_ref()
            .map(DirectoryObservedV1::resident_heap_bytes)
            .transpose()
            .map(|bytes| bytes.unwrap_or_default())
    }
}
fn is_false(value: &bool) -> bool {
    !*value
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileObservedV1 {
    pub file_id: Id,
    pub slot_id: FileSlotId,
    pub creation_io_id: Id,
    pub native_object: NativeObject,
    pub temporary: bool,
    pub published: Option<OutputKey>,
    pub logical_len: u64,
    pub reported_allocated_bytes: NativeValue<u64>,
    pub charged_bytes: u64,
    pub held_copy_ids: Vec<Id>,
}
impl FileObservedV1 {
    pub(super) fn resident_heap_bytes(&self) -> Result<u64, CustodyError> {
        let bytes = u64::try_from(self.held_copy_ids.capacity())
            .ok()
            .and_then(|n| n.checked_mul(std::mem::size_of::<Id>() as u64))
            .ok_or_else(codec::invalid)?;
        bytes
            .checked_add(self.native_object.resident_heap_bytes()?)
            .ok_or_else(codec::invalid)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ByteRangeV1 {
    pub start: u64,
    pub end_exclusive: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReaderLeaseV1 {
    pub lease_id: Id,
    pub asset_id: Id,
    pub file_id: Id,
    pub copy_id: Id,
    pub owner_id: Id,
    pub memory_cap: u64,
    pub read_range: ByteRangeV1,
    pub cursor: u64,
    pub acquisition_io_id: Id,
}
/// Concrete compound operations, not arbitrary callbacks or unbounded writes.
/// These audit variants do not supply their native/runtime ownership adapters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
pub(crate) enum AssetIoV1 {
    CreateDirectory {
        copy_id: Id,
    },
    PublishNew {
        slot_id: FileSlotId,
        output: OutputKey,
        logical_end: u64,
        payload_capacity: u64,
        copy_id: Id,
    },
    /// Explicit fixed-name metadata publication, under the same asset charge.
    /// The fold rejects media keys here and metadata keys in PublishNew.
    PublishMetadata {
        slot_id: FileSlotId,
        output: OutputKey,
        logical_end: u64,
        payload_capacity: u64,
        copy_id: Id,
    },
    /// Replace only the fixed rolling playlist after exact old-object
    /// validation. The old and new storage footprints overlap while armed.
    ReplacePlaylist {
        prior_file_id: Id,
        expected_native_object: NativeObject,
        slot_id: FileSlotId,
        logical_end: u64,
        payload_capacity: u64,
        copy_id: Id,
    },
    RemoveOwned {
        file_id: Id,
        /// Required for new retirement removals; absent only in historical
        /// pre-retirement records, which remain decodable.
        #[serde(default)]
        #[serde(skip_serializing_if = "Option::is_none")]
        expected_native_object: Option<NativeObject>,
    },
    SyncFiles {
        file_ids: Vec<Id>,
    },
    /// Retirement only: unlink every owned file, in the fold's file order,
    /// with each file's exact recorded identity, then fsync the child. One
    /// durable arm and observe regardless of how many files the asset holds.
    RemoveAllOwned {
        file_count: u32,
    },
    OpenReader {
        lease: ReaderLeaseV1,
    },
    ReadRange {
        lease_id: Id,
        range: ByteRangeV1,
    },
    CloseReader {
        lease_id: Id,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
pub(crate) enum NativeOutcomeV1 {
    Completed,
    Failed { error_class: String },
    NeverEntered,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
pub(crate) enum AssetObservationV1 {
    Directory {
        observed: DirectoryObservedV1,
    },
    File {
        observed: FileObservedV1,
        content_binding: Option<String>,
    },
    Removed {
        file_id: Id,
    },
    RemovalUnresolved {
        file_id: Id,
    },
    /// Every armed file was removed. `synced` reports the child fsync that
    /// followed; when false, the ordinary SyncFiles retirement step is owed.
    RemovedAll {
        file_count: u32,
        synced: bool,
    },
    /// The first `removed` files in fold order are gone; the next one has
    /// an unresolved effect and every later file was never attempted.
    RemovalSetUnresolved {
        removed: u32,
    },
    Synced,
    ReaderOpened {
        lease: ReaderLeaseV1,
        native_object: NativeObject,
    },
    /// The prearmed open failed before a descriptor was acquired. This is
    /// distinct from identity rejection after open, which must retain custody.
    ReaderOpenRejected {
        lease_id: Id,
        errno: i32,
    },
    ReaderRead {
        lease_id: Id,
        bytes_read: u64,
    },
    ReaderClosed {
        lease_id: Id,
    },
    NoAcquisition,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
pub(crate) enum AssetEventV1 {
    ArmIo {
        io_id: Id,
        operation: AssetIoV1,
    },
    ObserveIo {
        io_id: Id,
        native_join_operation_id: Id,
        outcome: NativeOutcomeV1,
        observation: AssetObservationV1,
    },
    Fence {
        terminal_epoch: u64,
    },
    Freeze {
        exact_head_before_freeze: AssetEventRefV1,
    },
    BeginRetirement {
        exact_head_before_retirement: AssetEventRefV1,
    },
    /// Distinct producer-R cancellation. It cannot impersonate the retained
    /// S read-only transition and still needs original native cleanup proof.
    BeginProducerCancellation {
        exact_head_before_cancellation: AssetEventRefV1,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssetChangeV2 {
    pub scratch_member_id: Id,
    pub asset_id: Id,
    pub generation_epoch: u64,
    pub previous: Option<AssetEventRefV1>,
    pub event: AssetEventV1,
}

pub(crate) fn validate_plan(plan: &ScratchPlanV2) -> Result<(), CustodyError> {
    codec::text(&plan.rendition_id)?;
    codec::long_text(&plan.directory.protected_absolute_path)?;
    component(&plan.directory.child_component)?;
    plan.filesystem_domain.validate()?;
    let path = std::path::Path::new(&plan.directory.protected_absolute_path);
    if plan.version != 2
        || !path.is_absolute()
        || path.components().any(|c| {
            !matches!(
                c,
                std::path::Component::RootDir | std::path::Component::Normal(_)
            )
        })
        || path.file_name().and_then(|s| s.to_str())
            != Some(plan.directory.child_component.as_str())
    {
        return Err(codec::invalid());
    }
    validate_outputs_limits(plan.generation_epoch, &plan.outputs, &plan.limits)
}
fn component(value: &str) -> Result<(), CustodyError> {
    codec::text(value)?;
    if value == "." || value == ".." || value.contains(['/', '\\', '\0']) {
        return Err(codec::invalid());
    }
    Ok(())
}
pub(crate) fn validate_projection(
    plan: &ScratchPlanV2,
    state: &ScratchStateV2,
) -> Result<(), CustodyError> {
    validate_output_projection(plan.output_view(), state, false)
}
fn validate_output_projection(
    plan: OutputPlanView<'_>,
    state: &ScratchStateV2,
    partial_bootstrap_retiring: bool,
) -> Result<(), CustodyError> {
    let t = &state.totals;
    let l = &plan.limits;
    if state.version != 2
        || state.asset_id != plan.asset_id
        || (state.revision == 0) != state.head.is_none()
        || state
            .head
            .as_ref()
            .is_some_and(|h| h.revision != state.revision)
        || t.resident_file_objects > l.resident_file_objects
        || t.logical_bytes > l.resident_logical_bytes
        || t.charged_storage_bytes > l.reserved_storage_bytes
        || t.memory_reserved_bytes > l.resident_memory_bytes
        || t.handles_reserved > l.live_handles
        || t.readers > l.reader_leases
        || t.pending_jobs > l.pending_native_jobs
        || (state.lifecycle == ScratchLifecycleV1::RetiredClosed
            && (state.directory.is_some()
                || t.resident_file_objects != 0
                || t.logical_bytes != 0
                || t.charged_storage_bytes != 0
                || t.memory_reserved_bytes != 0
                || t.handles_reserved != 0
                || t.readers != 0
                || t.pending_jobs != 0
                || state.directory_synced))
        || (state.lifecycle == ScratchLifecycleV1::Retiring
            && state.directory.is_none()
            && !partial_bootstrap_retiring)
        || (state.lifecycle == ScratchLifecycleV1::RetirementUncertain
            && (state.directory.is_none()
                || t.readers != 0
                || t.pending_jobs != 0
                || state.directory_synced))
        || (state.directory_synced
            && (state.lifecycle != ScratchLifecycleV1::Retiring
                || state.directory.is_none()
                || t.pending_jobs != 0))
    {
        return Err(codec::invalid());
    }
    if let Some(dir) = &state.directory {
        if dir.native_object.file_type != FileType::Directory
            || &dir.native_object.filesystem_domain != plan.filesystem_domain
            || dir.held_copy_ids.is_empty()
            || dir.held_copy_ids.len() > 16
            || dir.held_copy_ids.iter().collect::<BTreeSet<_>>().len() != dir.held_copy_ids.len()
        {
            return Err(codec::invalid());
        }
        dir.native_object.validate()?;
    }
    Ok(())
}
