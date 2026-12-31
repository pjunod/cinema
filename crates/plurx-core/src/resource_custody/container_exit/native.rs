//! The proof, the removal of the files and the order of the two.
use super::*;
use crate::resource_custody::reboot_exit::{
    component, entries, open_directory_at, root_is_mount_point, stat_fd,
};
use std::ffi::{CStr, CString};
use std::os::fd::{AsRawFd, OwnedFd};

fn object(directory: &OwnedFd, name: &CStr) -> Option<Object> {
    let mut stat = std::mem::MaybeUninit::<libc::statx>::zeroed();
    // SAFETY: a held directory, a NUL-terminated name and a writable buffer.
    let result = unsafe {
        libc::statx(
            directory.as_raw_fd(),
            name.as_ptr(),
            libc::AT_EMPTY_PATH | libc::AT_SYMLINK_NOFOLLOW | libc::AT_NO_AUTOMOUNT,
            libc::STATX_BASIC_STATS | libc::STATX_MNT_ID,
            stat.as_mut_ptr(),
        )
    };
    if result != 0 {
        return None;
    }
    // SAFETY: successful statx initialized stat.
    let stat = unsafe { stat.assume_init() };
    let kind = u32::from(stat.stx_mode) & libc::S_IFMT;
    (stat.stx_mask & libc::STATX_MNT_ID != 0).then(|| Object {
        directory: kind == libc::S_IFDIR,
        regular: kind == libc::S_IFREG,
        device: libc::makedev(stat.stx_dev_major, stat.stx_dev_minor),
        inode: stat.stx_ino,
        mount: stat.stx_mnt_id,
        length: stat.stx_size,
        written: i128::from(stat.stx_mtime.tv_sec) * 1_000_000_000
            + i128::from(stat.stx_mtime.tv_nsec),
    })
}

fn synced(directory: &OwnedFd) -> bool {
    // SAFETY: a held directory descriptor.
    unsafe { libc::fsync(directory.as_raw_fd()) == 0 }
}

fn unlinked(directory: &OwnedFd, name: &CStr, flags: libc::c_int) -> bool {
    // SAFETY: a held directory and one NUL-terminated component.
    unsafe { libc::unlinkat(directory.as_raw_fd(), name.as_ptr(), flags) == 0 }
}

fn open_root(plan: &RootBootstrapPlanV1) -> std::io::Result<OwnedFd> {
    let mut directory = std::fs::File::open("/").map(OwnedFd::from)?;
    for name in &plan.components {
        let name = component(name).ok_or(std::io::ErrorKind::InvalidInput)?;
        directory = open_directory_at(directory.as_raw_fd(), &name)?;
    }
    Ok(directory)
}

/// Whether a producer that the journal puts on an earlier boot may still run,
/// because its boot id can have been a container manager's own. It may if
/// anything in its output directory was written since this kernel started, or
/// if that cannot be told. A directory that is not there says nothing.
///
/// This judges the files as they are, recorded or not, so it also holds for
/// output that [`remove`] left for another reason.
pub(in crate::resource_custody) fn may_still_write(manifest: &v2::Manifest) -> bool {
    manifest.members.iter().any(|member| {
        let v2::MemberPlan::ScratchAssetsV3 { plan, .. } = member else {
            return false;
        };
        let bootstrap = plan.bootstrap();
        let child = open_root(bootstrap).and_then(|root| {
            let name =
                component(&bootstrap.child_component).ok_or(std::io::ErrorKind::InvalidInput)?;
            open_directory_at(root.as_raw_fd(), &name)
        });
        let child = match child {
            Ok(child) => child,
            Err(error) => return error.kind() != std::io::ErrorKind::NotFound,
        };
        let newest = || {
            // More names than this are not one job's output.
            let names = entries(&child, plan.limits.resident_file_objects as usize + 1024)?;
            if names.is_empty() {
                return Some(object(&child, c"")?.written);
            }
            names
                .into_iter()
                .map(|name| Some(object(&child, &CString::new(name).ok()?)?.written))
                .collect::<Option<Vec<_>>>()?
                .into_iter()
                .max()
        };
        match (boot_id::kernel_started(), newest()) {
            (Some(started), Some(newest)) => newest >= started,
            _ => true,
        }
    })
}

/// Remove the output, or return `None` and leave everything that is not
/// recorded in place. Every object is checked before the first is removed.
fn remove(plan: &RootBootstrapPlanV1, expected: &Expected) -> Option<()> {
    let directory = open_root(plan).ok()?;
    let root = Root {
        object: object(&directory, c"")?,
        mount_point: root_is_mount_point(&directory, &stat_fd(&directory)?),
    };
    if !expected.is_root(&root.object) {
        return None;
    }
    let child_name = component(&plan.child_component)?;
    let child = match open_directory_at(directory.as_raw_fd(), &child_name) {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // An earlier start removed it and ended before its journal commit.
            return (expected.missing_is_removed(&root) && synced(&directory)).then_some(());
        }
        Err(_) => return None,
    };
    let child_object = object(&child, c"")?;
    if !expected.is_child(&root.object, &child_object) {
        return None;
    }
    // One write can be in flight. A replaced playlist has two files.
    let (names, files): (Vec<_>, Vec<_>) = entries(&child, expected.files.len() + 2)?
        .into_iter()
        .map(|name| {
            let entry = CString::new(name.as_str()).ok()?;
            let file = object(&child, &entry)?;
            expected
                .is_file(&child_object, &name, &file)
                .then_some((entry, file))
        })
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .unzip();
    if !expected.outlived_its_boot(&child_object, &files) {
        return None;
    }
    for name in &names {
        if !unlinked(&child, name, 0) {
            return None;
        }
        #[cfg(test)]
        tests::process::reached("unlinked");
    }
    let removed = synced(&child)
        && unlinked(&directory, &child_name, libc::AT_REMOVEDIR)
        && synced(&directory);
    removed.then_some(())
}

/// Whether this daemon's import of finished output, which serves it again, can
/// accept this one. The import needs the ended daemon's PID namespace, mount
/// namespace and mounts. A restarted container has them only if the kernel gave
/// it the same numbers again; without them no later start serves the output.
fn adoptable(
    storage: &storage::Storage,
    options: &OpenOptions,
    snapshot: &RecoverySnapshot,
    record: &ObligationRecord,
    plan: &ScratchPlanV3,
    state: &ScratchStateV3,
) -> bool {
    let same = |recorded: &v2::NativeValue<u64>, now: u64| matches!(recorded, v2::NativeValue::Known { value } if *value == now);
    let selected = recovery::prove_previous_daemon_exit(options, snapshot, record.owner_id)
        .is_ok_and(|exit| {
            recovery::select_dormant_retained_s(
                &storage.connection,
                snapshot,
                &exit,
                record.obligation_id,
            )
            .is_ok()
        });
    let same_mounts = || {
        let namespace = std::fs::metadata("/proc/self/ns/mnt").ok()?;
        let root = open_root(plan.bootstrap()).ok()?;
        let child_name = component(&plan.bootstrap().child_component)?;
        let child = open_directory_at(root.as_raw_fd(), &child_name).ok()?;
        let recorded = [
            &state.bootstrap.parent.as_ref()?.observed.native_object,
            &state.asset.directory.as_ref()?.native_object,
        ];
        let found = [object(&root, c"")?, object(&child, c"")?];
        let namespace = std::os::unix::fs::MetadataExt::ino(&namespace);
        Some(
            same(&plan.filesystem_domain.mount_namespace, namespace)
                && recorded.iter().zip(found).all(|(recorded, found)| {
                    same(&recorded.device, found.device)
                        && same(&recorded.inode, found.inode)
                        && same(&recorded.mount_id, found.mount)
                }),
        )
    };
    selected && same_mounts() == Some(true)
}

/// Runs after [`super::super::rolling_copy_reader_exit::close_previous`], under
/// the same held installation lock and after the current owner is registered.
pub(in crate::resource_custody) fn close_previous(
    storage: &mut storage::Storage,
    options: &OpenOptions,
    snapshot: RecoverySnapshot,
) -> Result<RecoverySnapshot, CustodyError> {
    let candidates: Vec<_> = snapshot
        .obligations
        .iter()
        .filter(|record| {
            record.owner_id != options.owner.owner_id
                && record.trial_group_id.is_none()
                && matches!(&record.inventory, ObligationInventory::TypedV2 { manifest, .. }
                    if finished_output(manifest) || manifest.members.iter().any(|member|
                        matches!(member, v2::MemberPlan::VodOutputTaskV1 { .. })))
        })
        .map(|record| record.obligation_id)
        .collect();
    if candidates.is_empty() {
        return Ok(snapshot);
    }
    // The caller's image may predate the current owner's registration.
    let snapshot = transaction::snapshot(&storage.connection, &storage.witness)?;
    container_exit::close_each(
        storage,
        snapshot,
        &candidates,
        |storage, snapshot, obligation| {
            let (ended, plan, expected, closure) = prepare(storage, options, snapshot, obligation)?;
            let remove = || {
                let removed =
                    expected.is_none_or(|expected| remove(plan.bootstrap(), &expected).is_some());
                #[cfg(test)]
                tests::process::reached("removed");
                removed
            };
            Some(transaction::container_exit::close_proven(
                storage,
                snapshot,
                &options.owner,
                &ended,
                &closure,
                remove,
            ))
        },
    )
}

/// What has ended, and with it everything that could still use the output.
pub(in crate::resource_custody) enum Ended {
    /// The root process of the job that was writing it.
    Job(Box<recovery::PositivePreviousRootExit>),
    /// The daemon that kept it after its job had finished.
    FinishedOutput(recovery::PreviousInstanceEnd),
}

type Prepared = (
    Ended,
    ScratchPlanV3,
    // `None` when the journal records that no output is left.
    Option<Expected>,
    Closure,
);

/// The proof and the rows, both complete before anything is removed.
fn prepare(
    storage: &storage::Storage,
    options: &OpenOptions,
    snapshot: &RecoverySnapshot,
    obligation: Uuid,
) -> Option<Prepared> {
    let record = snapshot
        .obligations
        .iter()
        .find(|record| record.obligation_id == obligation)?;
    // The boot first. A later container of an earlier boot also proves the end
    // of this one's namespace, but not that the disks kept their numbers.
    let owner = snapshot
        .owners
        .iter()
        .find(|owner| owner.owner_id == record.owner_id)?;
    let another_boot = planning_exit::earlier_boot_of_same_node(owner, &options.owner);
    let (end, rebooted) = if another_boot {
        let end = recovery::prove_previous_boot_ended(options, snapshot, record.owner_id).ok()?;
        let started = boot_id::kernel_started()?;
        (
            recovery::PreviousInstanceEnd::BootEnded(Box::new(end)),
            Some(started),
        )
    } else {
        let end = recovery::prove_previous_namespace_extinction(
            options,
            &storage.connection,
            snapshot,
            record.owner_id,
        )
        .ok()?;
        (
            recovery::PreviousInstanceEnd::NamespaceExtinct(Box::new(end)),
            None,
        )
    };
    let ObligationInventory::TypedV2 { manifest, members } = &record.inventory else {
        return None;
    };
    let (member, plan) = manifest.members.iter().find_map(|member| match member {
        v2::MemberPlan::ScratchAssetsV3 { slot, plan } => Some((slot.member_id, plan)),
        _ => None,
    })?;
    let Some(v2::Observed::ScratchAssetsV3 { state }) = members
        .iter()
        .find(|record| record.envelope.planned.member_id() == member.uuid())
        .and_then(|record| record.envelope.observed.as_ref())
    else {
        return None;
    };
    // A holder is another daemon, whose end this proof says nothing about.
    let (ended, root) = if finished_output(manifest) {
        // Finished output of an earlier boot is `reboot_exit`'s to judge.
        if another_boot
            || !end.ended_retained_output(snapshot, &options.owner, obligation, record.graph_id)
            || adoptable(storage, options, snapshot, record, plan, state)
        {
            return None;
        }
        (Ended::FinishedOutput(end), None)
    } else {
        let exit =
            recovery::prove_previous_fixed_root_exit(options, snapshot, end, None, obligation)
                .ok()?;
        let root = EndedRoot {
            member_id: exit.root_member_id(),
            pid: exit.pid(),
            creation_marker: exit.creation_marker(),
            rebooted: another_boot,
        };
        (Ended::Job(Box::new(exit)), Some(root))
    };
    let fold = restored(&storage.connection, record, member, plan, state)?;
    let expected = Expected::new(plan, &fold, rebooted);
    if expected.is_none() && !transaction::scratch_retired_closed(&fold.state()) {
        return None;
    }
    let closure = closure(record, root.as_ref(), plan, fold)?;
    Some((ended, plan.clone(), expected, closure))
}
