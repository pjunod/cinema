//! Startup-only disposal of retained S output (encoded or indexed) whose
//! owner ran on an earlier kernel boot of this node.
//!
//! A reboot ends every process of the old boot, so nothing the old daemon
//! started can still read or write the output. What a reboot does not keep is
//! native identity that the same-boot path relies on: mount ids, the mount
//! namespace and, for device-mapper, btrfs or overlay filesystems, st_dev are
//! all reassigned. So this closer identifies the output by what a remount
//! keeps (directory and file inodes, file sizes and recorded names, every
//! entry on one filesystem) and walks to it from `/` without following links.
//! It only ever disposes: output from an earlier boot is never served, since
//! the same-boot import that would revalidate it for readers cannot run.
//!
//! The configured root must still be the recorded directory, inside its
//! parent's filesystem, before a missing output directory counts as removed;
//! an unmounted, remounted or recreated root leaves the obligation held. Files are verified first and only then unlinked, so a
//! crash part way leaves a subset that the next startup finishes.
use super::*;
use crate::resource_custody::codec_v2 as v2;
use std::collections::BTreeMap;
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

pub(super) struct Claim {
    pub(super) obligation: Uuid,
    pub(super) graph: Uuid,
    pub(super) prior_operation: Uuid,
    pub(super) prior_sequence: i64,
}

#[derive(Debug, PartialEq, Eq)]
enum Disposal {
    Removed,
    Held,
}

pub(super) fn component(name: &str) -> Option<CString> {
    (!name.is_empty() && name != "." && name != ".." && !name.contains('/'))
        .then(|| CString::new(name).ok())
        .flatten()
}

pub(super) fn open_directory_at(parent: RawFd, name: &CString) -> std::io::Result<OwnedFd> {
    // SAFETY: parent is a held directory fd and name one NUL-terminated
    // component; O_NOFOLLOW refuses a substituted link.
    let fd = unsafe {
        libc::openat(
            parent,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: openat returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

pub(super) fn stat_fd(fd: &OwnedFd) -> Option<libc::stat> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: fd is held and stat is writable.
    (unsafe { libc::fstat(fd.as_raw_fd(), stat.as_mut_ptr()) } == 0)
        // SAFETY: successful fstat initialized stat.
        .then(|| unsafe { stat.assume_init() })
}

fn stat_at(dir: &OwnedFd, name: &CString) -> Option<libc::stat> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: dir is held, name one component, stat writable; no link follow.
    (unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } == 0)
        // SAFETY: successful fstatat initialized stat.
        .then(|| unsafe { stat.assume_init() })
}

/// Names in a held directory, without `.` and `..`. Bounded by `limit`.
pub(super) fn entries(dir: &OwnedFd, limit: usize) -> Option<Vec<String>> {
    // SAFETY: dup of a held fd; fdopendir takes ownership of the duplicate.
    let duplicate = unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
    if duplicate < 0 {
        return None;
    }
    // SAFETY: duplicate is a fresh directory descriptor owned by the stream.
    let stream = unsafe { libc::fdopendir(duplicate) };
    if stream.is_null() {
        // SAFETY: fdopendir failed, so the duplicate is still ours to close.
        unsafe { libc::close(duplicate) };
        return None;
    }
    let mut names = Vec::new();
    let mut ok = true;
    loop {
        // SAFETY: stream is open; readdir returns null at the end.
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            break;
        }
        // SAFETY: d_name is NUL-terminated inside the returned entry.
        let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        let Ok(name) = name.to_str() else {
            ok = false;
            break;
        };
        if name == "." || name == ".." {
            continue;
        }
        if names.len() >= limit {
            ok = false;
            break;
        }
        names.push(name.to_owned());
    }
    // SAFETY: closes the stream and its duplicate descriptor exactly once.
    unsafe { libc::closedir(stream) };
    ok.then_some(names)
}

fn known(value: &v2::NativeValue<u64>) -> Option<u64> {
    match value {
        v2::NativeValue::Known { value } => Some(*value),
        v2::NativeValue::Unknown { .. } => None,
    }
}

/// The recorded shape this closer may remove: the configured root's
/// identity, the output directory's identity and every published file.
struct Expected {
    components: Vec<String>,
    child_component: String,
    root_inode: u64,
    child_inode: u64,
    files: BTreeMap<String, (u64, u64)>,
}

/// True when `root` is a filesystem's top directory (or `/`), or its parent
/// cannot be read: its inode then says nothing about which disk it is.
pub(super) fn root_is_mount_point(dir: &OwnedFd, root: &libc::stat) -> bool {
    let Some(parent_name) = CString::new("..").ok() else {
        return true;
    };
    let Ok(parent) = open_directory_at(dir.as_raw_fd(), &parent_name) else {
        return true;
    };
    let Some(parent) = stat_fd(&parent) else {
        return true;
    };
    parent.st_dev != root.st_dev || parent.st_ino == root.st_ino
}

#[allow(clippy::unnecessary_cast)]
fn dispose(expected: &Expected) -> Disposal {
    let Ok(mut dir) = std::fs::File::open("/").map(OwnedFd::from) else {
        return Disposal::Held;
    };
    for name in &expected.components {
        let Some(name) = component(name) else {
            return Disposal::Held;
        };
        let Ok(next) = open_directory_at(dir.as_raw_fd(), &name) else {
            return Disposal::Held;
        };
        dir = next;
    }
    let Some(root) = stat_fd(&dir) else {
        return Disposal::Held;
    };
    if root.st_ino as u64 != expected.root_inode {
        return Disposal::Held;
    }
    let Some(child_name) = component(&expected.child_component) else {
        return Disposal::Held;
    };
    let child = match open_directory_at(dir.as_raw_fd(), &child_name) {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // A mount point's inode is fixed per filesystem type, so another
            // disk mounted there matches the recorded root inode. Only a root
            // inside its parent's filesystem proves the output is gone.
            return if root_is_mount_point(&dir, &root) {
                Disposal::Held
            } else {
                Disposal::Removed
            };
        }
        Err(_) => return Disposal::Held,
    };
    let Some(child_stat) = stat_fd(&child) else {
        return Disposal::Held;
    };
    if child_stat.st_ino as u64 != expected.child_inode || child_stat.st_dev != root.st_dev {
        return Disposal::Held;
    }
    let Some(names) = entries(&child, expected.files.len()) else {
        return Disposal::Held;
    };
    let mut verified = Vec::with_capacity(names.len());
    for name in names {
        let Some((inode, length)) = expected.files.get(&name) else {
            return Disposal::Held;
        };
        let Some(c_name) = component(&name) else {
            return Disposal::Held;
        };
        let Some(stat) = stat_at(&child, &c_name) else {
            return Disposal::Held;
        };
        if stat.st_mode & libc::S_IFMT != libc::S_IFREG
            || stat.st_ino as u64 != *inode
            || stat.st_size < 0
            || stat.st_size as u64 != *length
            || stat.st_dev != child_stat.st_dev
        {
            return Disposal::Held;
        }
        verified.push(c_name);
    }
    for name in &verified {
        // SAFETY: child is held and name one verified component.
        if unsafe { libc::unlinkat(child.as_raw_fd(), name.as_ptr(), 0) } != 0 {
            return Disposal::Held;
        }
    }
    drop(child);
    // SAFETY: dir is the held, identity-checked configured root.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), child_name.as_ptr(), libc::AT_REMOVEDIR) } != 0 {
        return Disposal::Held;
    }
    Disposal::Removed
}

/// The journal facts a boot-ended disposal needs, or None to leave it held.
fn expected(connection: &rusqlite::Connection, record: &ObligationRecord) -> Option<Expected> {
    let ObligationInventory::TypedV2 { manifest, members } = &record.inventory else {
        return None;
    };
    let [v2::MemberPlan::ScratchAssetsV3 { slot, plan }] = manifest.members.as_slice() else {
        return None;
    };
    let [member] = members.as_slice() else {
        return None;
    };
    let Some(v2::Observed::ScratchAssetsV3 { state }) = &member.envelope.observed else {
        return None;
    };
    // Reader leases and an interrupted retirement were process state of the
    // old boot; the reboot ended them. The output directory must be recorded.
    use v2::scratch::ScratchLifecycleV1 as Lifecycle;
    if member.phase != "acquired"
        || !matches!(
            state.asset.lifecycle,
            Lifecycle::RetainedReadOnly | Lifecycle::Retiring | Lifecycle::RetirementUncertain
        )
    {
        return None;
    }
    let fold = super::transaction::scratch::bootstrap::restore(
        connection,
        record.obligation_id,
        record.graph_id,
        slot.member_id,
        plan,
        Some(state),
    )
    .ok()?;
    if fold.state() != *state {
        return None;
    }
    let root = plan.bootstrap();
    let parent = state.bootstrap.parent.as_ref()?;
    let directory = state.asset.directory.as_ref()?;
    let mut files = BTreeMap::new();
    for file in fold.files() {
        if file.temporary || !file.held_copy_ids.is_empty() {
            return None;
        }
        let output = file.published?;
        if !plan.outputs.contains(&output)
            || files
                .insert(
                    output.file_name(),
                    (known(&file.native_object.inode)?, file.logical_len),
                )
                .is_some()
        {
            return None;
        }
    }
    Some(Expected {
        components: root.components.clone(),
        child_component: root.child_component.clone(),
        root_inode: known(&parent.observed.native_object.inode)?,
        child_inode: known(&directory.native_object.inode)?,
        files,
    })
}

/// Runs after [`super::planning_exit::close_previous`], under the same held
/// installation lock and after the current owner is registered.
pub(super) fn close_previous(
    storage: &mut storage::Storage,
    options: &OpenOptions,
    mut snapshot: RecoverySnapshot,
) -> Result<RecoverySnapshot, CustodyError> {
    let in_scope = |snapshot: &RecoverySnapshot| {
        snapshot
            .retained_assets
            .iter()
            .filter(|asset| matches!(&asset.custody, v2::RetainedAssetsDocument::V2(_)))
            .map(|asset| asset.obligation_id)
            .collect::<Vec<_>>()
    };
    if in_scope(&snapshot).is_empty() {
        return Ok(snapshot);
    }
    // The caller's image may predate the current owner's registration.
    snapshot = transaction::snapshot(&storage.connection, &storage.witness)?;
    for obligation in in_scope(&snapshot) {
        let Some(record) = snapshot
            .obligations
            .iter()
            .find(|r| r.obligation_id == obligation)
        else {
            continue;
        };
        // A holder row means a same-boot startup adopted it; that disposal
        // path finishes it. Anything else unexpected stays held.
        if !matches!(record.phase, Phase::Sealed | Phase::UnknownHeld)
            || record.trial_group_id.is_some()
            || record.owner_id == options.owner.owner_id
            || snapshot
                .recovered_s_holders
                .iter()
                .any(|holder| holder.obligation_id == obligation)
        {
            continue;
        }
        let Ok(proof) = recovery::prove_previous_boot_ended(options, &snapshot, record.owner_id)
        else {
            continue;
        };
        let Some(expected) = expected(&storage.connection, record) else {
            continue;
        };
        if dispose(&expected) != Disposal::Removed {
            continue;
        }
        let prior_operation: Vec<u8> = storage.connection.query_row(
            "SELECT last_operation_id FROM obligations WHERE obligation_id=?1",
            [obligation.as_bytes()],
            |row| row.get(0),
        )?;
        let operation = QueuedOperation {
            id: Uuid::new_v4(),
            deadline: Instant::now() + std::time::Duration::from_secs(30),
            command: Command::ClosePreviousBootEndedS {
                claim: Claim {
                    obligation,
                    graph: record.graph_id,
                    prior_operation: codec::uuid_from_bytes(&prior_operation)?,
                    prior_sequence: record.sequence,
                },
                proof,
            },
        };
        // The output is already gone; a failed commit aborts startup and the
        // next one finds the directory missing under the same root.
        let OperationResult::Changed(ack) =
            transaction::execute(storage, &operation, options.owner.owner_id)?
        else {
            return Err(codec::invalid());
        };
        if ack.obligation_id != obligation || ack.phase != Phase::Settled {
            return Err(codec::invalid());
        }
        snapshot = transaction::snapshot(&storage.connection, &storage.witness)?;
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests;
