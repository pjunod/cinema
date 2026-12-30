//! Startup-only removal of what an encode or a rolling copy left on disk when
//! the container of its daemon ended or the machine rebooted, and of finished
//! output that such a container had kept.
//!
//! The old daemon was PID 1 of a PID namespace that is destroyed, or it ran on
//! an earlier boot, so every process of the job has ended and nothing can still
//! read or write its output. The output is only ever removed, never served or
//! continued. A restarted container has another mount namespace, so
//! [`Expected`] identifies the output by what a remount keeps.
//!
//! Finished output of an earlier boot is [`super::reboot_exit`]'s. Finished
//! output that this daemon can adopt is left to its import (`native::adoptable`).
//!
//! One transaction writes the whole retirement and the settlement, and commits
//! only once the output is gone. A second crash at any moment leaves the
//! original rows and at most some of the files, and the next start does the
//! same work again. No holder is recorded: the journal format
//! admits no second holder after the first one's cleanup has begun.
//!
//! The rows are the ones a live daemon writes when it cancels a job, plus the
//! settlement of a producer whose root is extinct. An older release replays
//! them.
use super::*;
use codec_v2::scratch::bootstrap::*;
use codec_v2::scratch::*;
use codec_v2::{self as v2, Id};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(target_os = "linux")]
mod native;
#[cfg(target_os = "linux")]
pub(super) use native::{close_previous, may_still_write, Ended};

fn fixed_executable_binding(value: &str) -> bool {
    value
        .strip_prefix("software-avc-executable-sha256:")
        .is_some_and(is_sha256)
}

fn is_sha256(hex: &str) -> bool {
    hex.len() == 64
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// Whether the source of a finite job is bound to the output that it writes.
///
/// An encode is bound by its rendition key. An indexed copy is bound by the
/// digest of its command instead. That is enough only to remove its output,
/// so only if `processes_ended`.
pub(super) fn finite_output_is_bound(
    task: &v2::VodOutputTask,
    plan: &ScratchPlanV3,
    processes_ended: bool,
) -> bool {
    let binding = &task.source_association.recipe_source_binding;
    *binding == plan.rendition_id
        || (processes_ended
            && indexed_recovery::is_single_indexed_output(&plan.outputs)
            && is_sha256(binding))
}

/// The PID namespace and the executable of a job's root process.
///
/// A contained root, launched into a cgroup of its own, records neither. Its
/// namespace is still known: a process creates children only in its own PID
/// namespace or in one below it, and both end with the daemon that is their
/// init, or with the boot. So the daemon's namespace stands for the root's, but
/// only if `processes_ended`. Until then the root may be alive, and no
/// row names the cgroup to look in. The executable is then the source that the
/// root's own path names.
pub(super) fn recorded_root<'a>(
    manifest: &'a v2::Manifest,
    root: &'a PlannedMember,
    daemon: &'a OwnerIdentity,
    processes_ended: bool,
) -> Option<(&'a str, &'a str)> {
    let (namespace, executable) = match &root.recovery {
        RecoveryMethod::TrustedFixedSoftwareSameBootV1 {
            pid_namespace,
            executable_binding,
        } => (pid_namespace, executable_binding),
        RecoveryMethod::LiveOnly { reason }
            if processes_ended && reason == v2::FINITE_NATIVE_LIVE_ONLY_REASON =>
        {
            let executable = manifest.members.iter().find_map(|member| match member {
                v2::MemberPlan::SourceV1 { slot, source }
                    if slot.protected_paths == [root.locator.as_str()] =>
                {
                    Some(&source.source_association.media_file_id)
                }
                _ => None,
            })?;
            (daemon.platform_domain.namespace.as_ref()?, executable)
        }
        _ => return None,
    };
    fixed_executable_binding(executable).then_some((namespace, executable))
}

/// Whether a process is known to be in another PID namespace than its daemon.
/// Such a process must not be recorded, because the end of the daemon's
/// namespace stands for its end ([`recorded_root`]).
///
/// An unknown namespace is no reason to refuse a launch. The kernel hides that
/// of a child which this daemon may not trace, and [`recorded_root`] does not
/// depend on this check: older releases never made it.
pub(crate) fn outside_pid_namespace(daemon: Option<&str>, process: Option<&str>) -> bool {
    matches!((daemon, process), (Some(daemon), Some(process)) if daemon != process)
}

/// The end of the producer's root process, as the journal recorded that root.
pub(super) struct EndedRoot {
    pub(super) member_id: Uuid,
    pub(super) pid: u32,
    pub(super) creation_marker: u64,
    /// It ended with its boot, not only with its PID namespace.
    pub(super) rebooted: bool,
}

/// All that one journal transaction writes about one ended job.
pub(super) struct Closure {
    pub(super) obligation: Uuid,
    pub(super) graph: Uuid,
    pub(super) prior_sequence: i64,
    pub(super) changes: Vec<(Id, AssetChangeV3)>,
    pub(super) settlement: v2::Settlement,
}

/// Whether a graph is only output that was kept after its producer had ended.
pub(super) fn finished_output(manifest: &v2::Manifest) -> bool {
    matches!(
        manifest.members.as_slice(),
        [v2::MemberPlan::ScratchAssetsV3 { .. }]
    )
}

fn fresh() -> Option<Id> {
    Id::new(Uuid::new_v4()).ok()
}

/// Applies each event to the fold as it is written, so that a sequence which a
/// replay would refuse is never offered to the journal.
struct Retirement<'a> {
    plan: &'a ScratchPlanV3,
    fold: BootstrapFold,
    changes: Vec<(Id, AssetChangeV3)>,
}

impl Retirement<'_> {
    fn write(mut self, operation: Id, event: AssetEventV3) -> Option<Self> {
        let change = AssetChangeV3 {
            scratch_member_id: self.fold.member_id(),
            asset_id: self.plan.asset_id,
            generation_epoch: self.plan.generation_epoch,
            previous: self.fold.state().asset.head,
            event,
        };
        self.fold = self.fold.apply(self.plan, operation, &change).ok()?;
        self.changes.push((operation, change));
        Some(self)
    }

    fn output(self, operation: AssetIoV1, observation: AssetObservationV1) -> Option<Self> {
        let io_id = fresh()?;
        let event = AssetEventV1::ArmIo { io_id, operation };
        self.write(io_id, AssetEventV3::OutputV2 { event })?
            .observe_output(io_id, NativeOutcomeV1::Completed, observation)
    }

    fn observe_output(
        self,
        io_id: Id,
        outcome: NativeOutcomeV1,
        observation: AssetObservationV1,
    ) -> Option<Self> {
        let event = AssetEventV1::ObserveIo {
            io_id,
            native_join_operation_id: fresh()?,
            outcome,
            observation,
        };
        self.write(fresh()?, AssetEventV3::OutputV2 { event })
    }

    fn directory(self, operation: BootstrapIoV1) -> Option<Self> {
        let io_id = fresh()?;
        let event = AssetEventV3::ArmBootstrapV1 {
            io_id,
            operation: operation.clone(),
        };
        self.write(io_id, event)?
            .observe_directory(io_id, operation)
    }

    /// What became of the operation that the daemon never saw finish. Its
    /// output is gone and its descriptors are closed, so a removal is complete
    /// and everything else holds nothing.
    ///
    /// A write is recorded as never entered, although its file may have been on
    /// disk until this start removed it. The fold accepts no other outcome that
    /// leaves no object, and a failed playlist replacement would hold the job
    /// for good.
    fn resolve_pending(self) -> Option<Self> {
        let (io_id, operation) = match self.fold.pending_io() {
            None => return Some(self),
            Some(PendingIo::Directory(io_id, operation)) => {
                return self.observe_directory(io_id, operation);
            }
            Some(PendingIo::Output(io_id, operation)) => (io_id, operation),
        };
        let failed = NativeOutcomeV1::Failed {
            error_class: "daemon ended".into(),
        };
        let (outcome, observation) = match operation {
            AssetIoV1::RemoveOwned { file_id, .. } => (
                NativeOutcomeV1::Completed,
                AssetObservationV1::Removed { file_id },
            ),
            AssetIoV1::RemoveAllOwned { file_count } => (
                NativeOutcomeV1::Completed,
                AssetObservationV1::RemovedAll {
                    file_count,
                    synced: true,
                },
            ),
            AssetIoV1::CloseReader { lease_id } => (
                NativeOutcomeV1::Completed,
                AssetObservationV1::ReaderClosed { lease_id },
            ),
            AssetIoV1::ReadRange { lease_id, .. } => (
                failed,
                AssetObservationV1::ReaderRead {
                    lease_id,
                    bytes_read: 0,
                },
            ),
            AssetIoV1::SyncFiles { .. } => (failed, AssetObservationV1::Synced),
            AssetIoV1::PublishNew { .. }
            | AssetIoV1::PublishMetadata { .. }
            | AssetIoV1::ReplacePlaylist { .. }
            | AssetIoV1::OpenReader { .. } => (
                NativeOutcomeV1::NeverEntered,
                AssetObservationV1::NoAcquisition,
            ),
            // Only a plan of an older format has this.
            AssetIoV1::CreateDirectory { .. } => return None,
        };
        self.observe_output(io_id, outcome, observation)
    }

    /// Only the steps of a retirement. An acquisition cannot be completed for
    /// a daemon that has ended.
    fn observe_directory(self, io_id: Id, operation: BootstrapIoV1) -> Option<Self> {
        let (closed_copy_ids, child_effect, parent_synced) = match operation {
            BootstrapIoV1::RemoveRenditionChild { .. } => (vec![], ChildEffect::Removed, true),
            BootstrapIoV1::SyncRetainedParent { .. } => (vec![], ChildEffect::None, false),
            BootstrapIoV1::CloseRetainedHandles { copy_ids } => {
                (copy_ids, ChildEffect::None, false)
            }
            _ => return None,
        };
        let event = AssetEventV3::ObserveBootstrapV1 {
            io_id,
            native_join_operation_id: fresh()?,
            result: BootstrapResultV1 {
                outcome: NativeOutcomeV1::Completed,
                acquired: None,
                closed_copy_ids,
                child_effect,
                inventory: InventoryCertainty::Exact,
                parent_synced,
            },
        };
        self.write(fresh()?, event)
    }

    fn close_readers(mut self) -> Option<Self> {
        let leases: Vec<_> = self.fold.readers().iter().map(|r| r.lease_id).collect();
        for lease_id in leases {
            self = self.output(
                AssetIoV1::CloseReader { lease_id },
                AssetObservationV1::ReaderClosed { lease_id },
            )?;
        }
        Some(self)
    }

    fn remove_files(self) -> Option<Self> {
        let file_count = u32::try_from(self.fold.files().len()).ok()?;
        if file_count != 0 {
            return self.output(
                AssetIoV1::RemoveAllOwned { file_count },
                AssetObservationV1::RemovedAll {
                    file_count,
                    synced: true,
                },
            );
        }
        if self.fold.state().asset.directory_synced {
            return Some(self);
        }
        self.output(
            AssetIoV1::SyncFiles { file_ids: vec![] },
            AssetObservationV1::Synced,
        )
    }

    fn parent(&self) -> Option<OwnedDirectoryRefV1> {
        Some(OwnedDirectoryRefV1 {
            owning_obligation: self.fold.obligation_id(),
            member_id: self.fold.member_id(),
            directory_id: self.fold.state().bootstrap.parent?.observed.directory_id,
        })
    }

    /// The daemon's own descriptors ended with it.
    fn close_descriptors(self) -> Option<Self> {
        let state = self.fold.state();
        let copy_ids: BTreeSet<_> = state
            .bootstrap
            .parent
            .iter()
            .map(|directory| &directory.observed)
            .chain(&state.asset.directory)
            .flat_map(|directory| directory.held_copy_ids.iter().copied())
            .collect();
        self.directory(BootstrapIoV1::CloseRetainedHandles {
            copy_ids: copy_ids.into_iter().collect(),
        })
    }
}

/// The events that take a job of an ended container from where its daemon
/// stopped to its terminal state, once its output is gone. `None` leaves the
/// job held.
fn retire(plan: &ScratchPlanV3, fold: BootstrapFold) -> Option<Vec<(Id, AssetChangeV3)>> {
    let mut job = Retirement {
        plan,
        fold,
        changes: Vec::new(),
    };
    // `Freezing`, `Frozen` and `RetirementUncertain` have no way back from
    // here. A directory step that acquires is refused by `observe_directory`.
    let lifecycle = job.fold.state().asset.lifecycle;
    if matches!(
        lifecycle,
        ScratchLifecycleV1::Open
            | ScratchLifecycleV1::RetainedReadOnly
            | ScratchLifecycleV1::Retiring
    ) {
        job = job.resolve_pending()?.close_readers()?;
    }
    let head = job.fold.state().asset.head;
    let begin = match lifecycle {
        ScratchLifecycleV1::Open => Some(AssetEventV1::BeginProducerCancellation {
            exact_head_before_cancellation: head?,
        }),
        // Finished output has no producer left to cancel.
        ScratchLifecycleV1::RetainedReadOnly => Some(AssetEventV1::BeginRetirement {
            exact_head_before_retirement: head?,
        }),
        _ => None,
    };
    if let Some(event) = begin {
        job = job.write(fresh()?, AssetEventV3::OutputV2 { event })?;
    }
    if job.fold.state().bootstrap.phase == BootstrapPhase::SinkReady {
        job = job.remove_files()?;
        let operation = BootstrapIoV1::RemoveRenditionChild {
            parent: job.parent()?,
            child_directory_id: job.fold.state().asset.directory?.directory_id,
            child_component: plan.bootstrap().child_component.clone(),
        };
        job = job.directory(operation)?;
    }
    if job.fold.state().bootstrap.phase == BootstrapPhase::RetainedChildRemoved {
        if !job.fold.state().bootstrap.retained_parent_synced {
            let parent = job.parent()?;
            job = job.directory(BootstrapIoV1::SyncRetainedParent { parent })?;
        }
        job = job.close_descriptors()?;
    }
    (job.fold.state().asset.lifecycle == ScratchLifecycleV1::RetiredClosed).then_some(job.changes)
}

/// Every member of the job is closed: its process and descriptors ended with
/// the namespace or the boot, and its output reached `head` in the terminal
/// state. Finished output is the only member of its graph and has no `root`.
fn settlement(
    manifest: &v2::Manifest,
    root: Option<&EndedRoot>,
    head: &AssetEventRefV1,
) -> Option<v2::Settlement> {
    let operation_id = fresh()?;
    let mut members = Vec::with_capacity(manifest.members.len());
    for member in &manifest.members {
        let fact = match (member, root) {
            (v2::MemberPlan::SourceV1 { source, .. }, Some(_)) => v2::ClosedFact::SourceV1 {
                holder_id: source.holder_id,
                copies: source
                    .planned_copies
                    .iter()
                    .cloned()
                    .map(|copy| v2::CopyClosed::DomainExtinct {
                        copy,
                        operation_id,
                        domain: source.filesystem_domain.clone(),
                    })
                    .collect(),
            },
            (v2::MemberPlan::LegacyV1 { planned }, Some(root))
                if planned.member_id == root.member_id =>
            {
                v2::ClosedFact::LegacyV1 {
                    fact: ClosedMemberFact {
                        member_id: planned.member_id,
                        adapter: planned.adapter.clone(),
                        adapter_version: planned.adapter_version,
                        domain: planned.domain.clone(),
                        object_identity: format!("{}:{}", root.pid, root.creation_marker),
                        evidence: if root.rebooted {
                            "kernel boot of the software root and its daemon positively ended under installation lock"
                        } else {
                            "PID namespace of the software root and its daemon positively extinct under installation lock"
                        }
                        .into(),
                    },
                }
            }
            (v2::MemberPlan::VodOutputTaskV1 { task, .. }, Some(root))
                if task.root_member_id.uuid() == root.member_id =>
            {
                v2::ClosedFact::VodOutputTaskDomainExtinctV1 {
                    task: task.clone(),
                    root_member_id: task.root_member_id,
                    root_pid: root.pid,
                    root_creation_marker: root.creation_marker,
                    operation_id,
                }
            }
            (v2::MemberPlan::ScratchAssetsV3 { plan, .. }, _) => {
                v2::ClosedFact::ScratchAssetsV3 {
                    plan: plan.clone(),
                    exact_head: head.clone(),
                    operation_id: head.operation_id,
                }
            }
            _ => return None,
        };
        members.push(v2::MemberDisposition::Closed {
            member_id: Id::new(member.member_id()).ok()?,
            fact,
        });
    }
    Some(v2::Settlement {
        version: 2,
        owner_id: manifest.owner_id,
        graph_id: manifest.graph_id,
        operation_id,
        members,
    })
}

/// The job's own history, or `None` to leave it held. One history that does not
/// replay must not stop every start.
pub(super) fn restored(
    connection: &rusqlite::Connection,
    record: &ObligationRecord,
    member: Id,
    plan: &ScratchPlanV3,
    state: &ScratchStateV3,
) -> Option<BootstrapFold> {
    transaction::scratch::bootstrap::restore(
        connection,
        record.obligation_id,
        record.graph_id,
        member,
        plan,
        Some(state),
    )
    .inspect_err(|error| {
        tracing::warn!(
            obligation = %record.obligation_id,
            %error,
            "an ended container's job has an unreadable history and stays held"
        );
    })
    .ok()
}

/// The rows for `record`, or `None` to leave it held. This reads the journal
/// only; the caller proves the end of the root, or for finished output of its
/// daemon, and removes the output first.
pub(super) fn closure(
    record: &ObligationRecord,
    root: Option<&EndedRoot>,
    plan: &ScratchPlanV3,
    fold: BootstrapFold,
) -> Option<Closure> {
    let ObligationInventory::TypedV2 { manifest, .. } = &record.inventory else {
        return None;
    };
    let head = fold.state().asset.head;
    let changes = retire(plan, fold)?;
    let head = match changes.last() {
        Some((operation, change)) => AssetEventRefV1 {
            operation_id: *operation,
            revision: change.previous.as_ref()?.revision.checked_add(1)?,
        },
        None => head?,
    };
    Some(Closure {
        obligation: record.obligation_id,
        graph: record.graph_id,
        prior_sequence: record.sequence,
        settlement: settlement(manifest, root, &head)?,
        changes,
    })
}

/// Close `candidates` one by one, each in a transaction of its own. `close` says
/// `None` for one that stays held, and otherwise whether it was settled.
///
/// All of them are read from one image. A closure changes only the rows of its
/// own obligation, and its transaction refuses a row that is not the one of the
/// image. The whole journal is read again only at the end, or after an error,
/// which may have been a commit. If it cannot be read then, no charge is certain
/// and no daemon may start.
pub(super) fn close_each(
    storage: &mut storage::Storage,
    mut snapshot: RecoverySnapshot,
    candidates: &[Uuid],
    mut close: impl FnMut(
        &mut storage::Storage,
        &RecoverySnapshot,
        Uuid,
    ) -> Option<Result<bool, CustodyError>>,
) -> Result<RecoverySnapshot, CustodyError> {
    let mut changed = false;
    for &obligation in candidates {
        // A job that cannot be closed is held. It must not stop the daemon, even
        // if some or all of its files are gone: the rows are the original ones
        // and the next start tries again.
        match close(storage, &snapshot, obligation) {
            None => {}
            Some(Ok(true)) => changed = true,
            Some(Ok(false)) => {
                tracing::warn!(%obligation, "output of an ended daemon is not the recorded one or cannot be removed; it stays held");
            }
            Some(Err(error)) => {
                tracing::warn!(%obligation, %error, "the journal did not settle an ended daemon's output; it stays held");
                snapshot = transaction::snapshot(&storage.connection, &storage.witness)?;
                changed = false;
            }
        }
    }
    if changed {
        snapshot = transaction::snapshot(&storage.connection, &storage.witness)?;
    }
    Ok(snapshot)
}

/// What `statx` says about one object, without following a link.
#[derive(Clone, Copy, Debug)]
struct Object {
    directory: bool,
    regular: bool,
    device: u64,
    inode: u64,
    mount: u64,
    length: u64,
    /// When its contents last changed, in nanoseconds of the wall clock.
    written: i128,
}

/// The configured rendition root as this start finds it.
struct Root {
    object: Object,
    /// The top directory of a mount. Its inode is the same on every filesystem
    /// of its kind and then does not say which one this is.
    mount_point: bool,
}

/// The recorded identity of the output, compared by what a remount keeps.
pub(super) struct Expected {
    root: (u64, u64),
    /// `None` once the journal says that the directory is removed.
    child_inode: Option<u64>,
    /// Inode and length of every published file.
    files: BTreeMap<String, (u64, u64)>,
    /// The names that the write in flight can have on disk, and its length.
    unfinished: Option<([String; 2], u64)>,
    /// The journal has another boot id. That may have given every disk another
    /// number, and a power loss may have undone what was not yet synced.
    rebooted: Option<KernelStart>,
}

/// When this kernel started, in nanoseconds of the wall clock.
pub(super) type KernelStart = i128;

/// Linux `major()`. The kernel gives major 0 to a filesystem without a block
/// device of its own: overlay, btrfs, tmpfs, NFS.
fn anonymous(device: u64) -> bool {
    ((device >> 8) & 0xfff) | ((device >> 32) & !0xfff) == 0
}

impl Expected {
    pub(super) fn new(
        plan: &ScratchPlanV3,
        fold: &BootstrapFold,
        rebooted: Option<KernelStart>,
    ) -> Option<Self> {
        let known = |value: &v2::NativeValue<u64>| match value {
            v2::NativeValue::Known { value } => Some(*value),
            v2::NativeValue::Unknown { .. } => None,
        };
        let state = fold.state();
        let root = &state.bootstrap.parent.as_ref()?.observed.native_object;
        let removed = match state.bootstrap.phase {
            BootstrapPhase::SinkReady | BootstrapPhase::RemovingRetainedChild => false,
            BootstrapPhase::RetainedChildRemoved | BootstrapPhase::Closing => true,
            _ => return None,
        };
        let unfinished = match fold.pending_io() {
            Some(PendingIo::Output(
                io_id,
                AssetIoV1::PublishNew {
                    output,
                    logical_end,
                    ..
                }
                | AssetIoV1::PublishMetadata {
                    output,
                    logical_end,
                    ..
                },
            )) => Some((io_id, output, logical_end)),
            Some(PendingIo::Output(io_id, AssetIoV1::ReplacePlaylist { logical_end, .. })) => {
                Some((io_id, OutputKey::Playlist, logical_end))
            }
            _ => None,
        }
        .map(|(io_id, output, length)| {
            let name = output.file_name();
            let temporary = crate::fs_secure::publication::temporary_file_name(&name, io_id.uuid());
            ([name, temporary], length)
        });
        let mut files = BTreeMap::new();
        for file in fold.files() {
            let output = file.published?;
            let identity = (known(&file.native_object.inode)?, file.logical_len);
            let name = output.file_name();
            if rebooted.is_some() {
                // The rename to its name was not synced and may be undone.
                let temporary = crate::fs_secure::publication::temporary_file_name(
                    &name,
                    file.creation_io_id.uuid(),
                );
                files.insert(temporary, identity);
            }
            if file.temporary
                || !plan.outputs.contains(&output)
                || files.insert(name, identity).is_some()
            {
                return None;
            }
        }
        Some(Self {
            root: (known(&root.device)?, known(&root.inode)?),
            child_inode: if removed {
                None
            } else {
                Some(known(&state.asset.directory.as_ref()?.native_object.inode)?)
            },
            files,
            unfinished,
            rebooted,
        })
    }

    /// A block device keeps its number for as long as the machine runs, so
    /// another number is another disk. An anonymous number belongs to the mount
    /// and may change when the container restarts. After a reboot no number says
    /// anything, and the output's own inodes have to.
    fn is_root(&self, root: &Object) -> bool {
        let (device, inode) = self.root;
        root.directory
            && root.inode == inode
            && (self.rebooted.is_some()
                || root.device == device
                || (anonymous(root.device) && anonymous(device)))
    }

    /// Whether a missing output directory proves that this output is gone.
    ///
    /// It does not after a reboot. The inode of the root is then all that is
    /// left to compare, and another disk can have the same one there, or the
    /// directory below a disk that is not mounted.
    ///
    /// It does not at the top of a mount with an anonymous device either. Every
    /// btrfs subvolume has inode 256 there, and tmpfs, ZFS and NFS have fixed
    /// roots too. The recorded parent is always this job's own, so it does not
    /// say which filesystem is mounted now. An equal device number does not
    /// either, because the kernel reuses it. The files may still be on the
    /// other one.
    fn missing_is_removed(&self, root: &Root) -> bool {
        self.is_root(&root.object)
            && (self.child_inode.is_none()
                || (self.rebooted.is_none()
                    && !(root.mount_point && anonymous(root.object.device))))
    }

    /// Whether what is left of the output was written before this kernel
    /// started, so that the boot of its producer has ended. A container manager
    /// can make up a boot id, and then a producer that still runs looks as if
    /// it were from an earlier boot.
    ///
    /// A file is as old as its last write, and a producer that runs would have
    /// written one since. Without a file the directory has to be that old.
    fn outlived_its_boot(&self, child: &Object, files: &[Object]) -> bool {
        let old = |object: &Object| self.rebooted.is_none_or(|started| object.written < started);
        if files.is_empty() {
            old(child)
        } else {
            files.iter().all(old)
        }
    }

    fn is_child(&self, root: &Object, child: &Object) -> bool {
        self.is_root(root)
            && child.directory
            && Some(child.inode) == self.child_inode
            && (child.device, child.mount) == (root.device, root.mount)
    }

    fn is_file(&self, child: &Object, name: &str, file: &Object) -> bool {
        file.regular
            && (file.device, file.mount) == (child.device, child.mount)
            && (self.files.get(name).is_some_and(|(inode, length)| {
                // Contents are not synced before the journal records a file.
                file.inode == *inode
                    && (file.length == *length
                        || (self.rebooted.is_some() && file.length < *length))
            }) || self.unfinished.as_ref().is_some_and(|(names, length)| {
                names.iter().any(|unfinished| unfinished == name) && file.length <= *length
            }))
    }
}

#[cfg(test)]
pub(super) mod tests;
