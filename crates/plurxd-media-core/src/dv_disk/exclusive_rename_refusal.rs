//! Test support: a folder whose filesystem refuses an exclusive rename, as the
//! Linux NFS client is expected to.
use std::ffi::CStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A folder, and the names a refused rename moves from and to, if not all.
type Refusal = (PathBuf, Option<&'static str>, Option<&'static str>);

static REFUSALS: Mutex<Vec<Refusal>> = Mutex::new(Vec::new());

/// Exclusive renames out of a folder and all below it fail with EINVAL until
/// this is dropped.
pub struct RefusedExclusiveRenames(Refusal);

impl RefusedExclusiveRenames {
    pub fn below(folder: &Path) -> Self {
        Self::between(folder, None, None)
    }

    /// Refuse only the renames from the name `from` and to the name `to`.
    pub fn between(folder: &Path, from: Option<&'static str>, to: Option<&'static str>) -> Self {
        let refusal = (folder.canonicalize().expect("folder"), from, to);
        REFUSALS.lock().expect("refusals").push(refusal.clone());
        Self(refusal)
    }
}

impl Drop for RefusedExclusiveRenames {
    fn drop(&mut self) {
        REFUSALS
            .lock()
            .expect("refusals")
            .retain(|refusal| refusal != &self.0);
    }
}

pub(super) fn applies_to(directory: i32, from: &CStr, to: &CStr) -> io::Result<bool> {
    let refusals = REFUSALS.lock().expect("refusals");
    if refusals.is_empty() {
        return Ok(false);
    }
    let path = path_of(directory)?;
    let named = |name: Option<&str>, actual: &CStr| {
        name.is_none_or(|name| name.as_bytes() == actual.to_bytes())
    };
    Ok(refusals
        .iter()
        .any(|(folder, a, b)| path.starts_with(folder) && named(*a, from) && named(*b, to)))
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
