//! Filesystem free-space query (statvfs / GetDiskFreeSpaceExW) on the
//! media-I/O pool. A leaf: used by live_tv's DVR and subtitle model installs.

/// Free bytes on the filesystem holding `path`, or `None` when the path is
/// empty or this node cannot see it.
///
/// A non-owner node answering `None` is the common case and not a fault: the
/// DVR root is a mount the owner writes to, and a node that does not have it
/// has nothing honest to say about its free space.
///
/// The DVR root is usually network storage, so the query runs on the
/// media-I/O pool: a hung mount parks the caller, not a runtime worker.
pub(crate) async fn free_space_bytes(path: &str) -> Option<u64> {
    if path.trim().is_empty() {
        return None;
    }
    let path = path.to_owned();
    plurx_core::media_io::blocking(move || free_space_bytes_blocking(&path))
        .await
        .ok()
        .flatten()
}

#[cfg(unix)]
fn free_space_bytes_blocking(path: &str) -> Option<u64> {
    if path.trim().is_empty() {
        return None;
    }
    let raw = std::ffi::CString::new(path).ok()?;
    // SAFETY: `statvfs` reads through the NUL-terminated path and writes only
    // into the zeroed struct below; both live for the duration of the call.
    let stats = unsafe {
        let mut stats = std::mem::zeroed::<libc::statvfs>();
        if libc::statvfs(raw.as_ptr(), &mut stats) != 0 {
            return None;
        }
        stats
    };
    Some((stats.f_bsize as u64).saturating_mul(stats.f_bavail as u64))
}

#[cfg(windows)]
fn free_space_bytes_blocking(path: &str) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt as _;

    let mut path = std::ffi::OsStr::new(path).encode_wide().collect::<Vec<_>>();
    if path.is_empty() || path.contains(&0) {
        return None;
    }
    path.push(0);
    let mut available = 0u64;
    // SAFETY: the path is NUL-terminated and `available` is writable for the
    // duration of the read-only filesystem query.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            path.as_ptr(),
            &raw mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(available)
}
