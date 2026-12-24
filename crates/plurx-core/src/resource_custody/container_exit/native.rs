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

/// Remove the output, or return `None` and leave everything that is not
/// recorded in place. Every object is checked before the first is removed.
fn remove(plan: &RootBootstrapPlanV1, expected: &Expected) -> Option<()> {
    let mut directory = std::fs::File::open("/").map(OwnedFd::from).ok()?;
    for name in &plan.components {
        directory = open_directory_at(directory.as_raw_fd(), &component(name)?).ok()?;
    }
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
    let names = entries(&child, expected.files.len() + 2)?
        .into_iter()
        .map(|name| {
            let entry = CString::new(name.as_str()).ok()?;
            expected
                .is_file(&child_object, &name, &object(&child, &entry)?)
                .then_some(entry)
        })
        .collect::<Option<Vec<_>>>()?;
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
                    if manifest.members.iter().any(|member|
                        matches!(member, v2::MemberPlan::VodOutputTaskV1 { .. })))
        })
        .map(|record| record.obligation_id)
        .collect();
    if candidates.is_empty() {
        return Ok(snapshot);
    }
    // The caller's image may predate the current owner's registration.
    let mut snapshot = transaction::snapshot(&storage.connection, &storage.witness)?;
    for obligation in candidates {
        let Some((exit, plan, expected, closure)) =
            prepare(storage, options, &snapshot, obligation)
        else {
            continue;
        };
        let remove = || {
            let removed =
                expected.is_none_or(|expected| remove(plan.bootstrap(), &expected).is_some());
            #[cfg(test)]
            tests::process::reached("removed");
            removed
        };
        // A job that cannot be closed is held. It must not stop the daemon, even
        // if some or all of its files are gone: the rows are the original ones
        // and the next start tries again.
        match transaction::container_exit::close_proven(
            storage,
            &options.owner,
            &exit,
            &closure,
            remove,
        ) {
            Ok(true) => {}
            Ok(false) => {
                tracing::warn!(%obligation, "output of an ended container is not the recorded one or cannot be removed; it stays held");
            }
            Err(error) => {
                tracing::warn!(%obligation, %error, "the journal did not settle an ended container's job; it stays held");
            }
        }
        // This also settles whether an uncertain commit happened. If the
        // journal cannot be read any more, no charge is certain and no daemon
        // may start.
        snapshot = transaction::snapshot(&storage.connection, &storage.witness)?;
    }
    Ok(snapshot)
}

type Prepared = (
    recovery::PositivePreviousRootExit,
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
    let end = recovery::prove_previous_namespace_extinction(
        options,
        &storage.connection,
        snapshot,
        record.owner_id,
    )
    .ok()?;
    // A holder is another daemon, whose end this proof says nothing about.
    let end = recovery::PreviousInstanceEnd::NamespaceExtinct(Box::new(end));
    let exit =
        recovery::prove_previous_fixed_root_exit(options, snapshot, end, None, obligation).ok()?;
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
    let fold = restored(&storage.connection, record, member, plan, state)?;
    let root = EndedRoot {
        member_id: exit.root_member_id(),
        pid: exit.pid(),
        creation_marker: exit.creation_marker(),
    };
    let expected = Expected::new(plan, &fold);
    if expected.is_none() && !transaction::scratch_retired_closed(&fold.state()) {
        return None;
    }
    let closure = closure(record, &root, plan, fold)?;
    Some((exit, plan.clone(), expected, closure))
}
