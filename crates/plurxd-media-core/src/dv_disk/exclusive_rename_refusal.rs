//! Test support: a folder whose filesystem refuses an exclusive rename, as the
//! Linux NFS client is expected to.
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static FOLDERS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Every exclusive rename out of `folder` and below fails with EINVAL until
/// this is dropped.
pub struct RefusedExclusiveRenames(PathBuf);

impl RefusedExclusiveRenames {
    pub fn below(folder: &Path) -> Self {
        let folder = folder.canonicalize().expect("folder");
        FOLDERS.lock().expect("folders").push(folder.clone());
        Self(folder)
    }
}

impl Drop for RefusedExclusiveRenames {
    fn drop(&mut self) {
        FOLDERS
            .lock()
            .expect("folders")
            .retain(|folder| folder != &self.0);
    }
}

pub(super) fn applies_to(directory: i32) -> io::Result<bool> {
    let folders = FOLDERS.lock().expect("folders");
    if folders.is_empty() {
        return Ok(false);
    }
    let path = path_of(directory)?;
    Ok(folders.iter().any(|folder| path.starts_with(folder)))
}

#[cfg(target_os = "linux")]
fn path_of(directory: i32) -> io::Result<PathBuf> {
    std::fs::read_link(format!("/proc/self/fd/{directory}"))
}

#[cfg(not(target_os = "linux"))]
fn path_of(directory: i32) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut path = [0_u8; libc::PATH_MAX as usize];
    if unsafe { libc::fcntl(directory, libc::F_GETPATH, path.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let length = path.iter().position(|byte| *byte == 0).unwrap_or(0);
    PathBuf::from(std::ffi::OsStr::from_bytes(&path[..length])).canonicalize()
}
