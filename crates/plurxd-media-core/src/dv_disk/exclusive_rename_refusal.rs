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

static SEPARATE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// A folder that stands for a mount point of its own, until this is dropped.
pub struct SeparateFilesystem(PathBuf);

impl SeparateFilesystem {
    pub fn at(folder: &Path) -> Self {
        let folder = folder.canonicalize().expect("folder");
        SEPARATE.lock().expect("mounts").push(folder.clone());
        Self(folder)
    }
}

impl Drop for SeparateFilesystem {
    fn drop(&mut self) {
        SEPARATE
            .lock()
            .expect("mounts")
            .retain(|folder| folder != &self.0);
    }
}

pub(super) fn separate_filesystem(folder: &Path) -> Option<u64> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mounts = SEPARATE.lock().expect("mounts");
    if mounts.is_empty() {
        return None;
    }
    let folder = folder.canonicalize().ok()?;
    let mount = mounts
        .iter()
        .filter(|mount| folder.starts_with(mount))
        .max_by_key(|mount| mount.as_os_str().len())?;
    let mut hasher = DefaultHasher::new();
    mount.hash(&mut hasher);
    Some(hasher.finish())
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

/// A refusing folder in which films may be moved by links instead.
pub struct LinkingFilesystem(PathBuf);

impl LinkingFilesystem {
    pub fn below(folder: &Path) -> Self {
        let folder = folder.canonicalize().expect("folder");
        links::FOLDERS
            .lock()
            .expect("folders")
            .push(links::Folder::new(folder.clone()));
        Self(folder)
    }

    /// The worker dies, and `loss` is cancelled, at the step after this many.
    pub fn stop_after(&self, steps: usize, loss: &tokio_util::sync::CancellationToken) {
        self.with(|folder| folder.stop = Some((steps, loss.clone())));
    }

    /// Another worker goes on. Returns whether the first one was stopped.
    pub fn take_over(&self) -> bool {
        self.with(|folder| {
            folder.stop = None;
            std::mem::take(&mut folder.stopped)
        })
    }

    /// Until `forget`, looking up `name` finds the file that `now` is in truth,
    /// or nothing; so does listing its folder, if `listings` are old as well.
    pub fn remember(&self, name: &Path, now: Option<&Path>, listings: bool) {
        use std::os::fd::OwnedFd;
        let split = |path: &Path| {
            (
                path.parent()
                    .expect("folder")
                    .canonicalize()
                    .expect("folder"),
                path.file_name()
                    .expect("name")
                    .to_str()
                    .expect("UTF-8")
                    .to_owned(),
            )
        };
        let (folder, name) = split(name);
        let now = now.map(|now| {
            let (folder, name) = split(now);
            let folder = OwnedFd::from(std::fs::File::open(folder).expect("folder"));
            (folder, std::ffi::CString::new(name).expect("name"))
        });
        self.with(|state| {
            state.stale.push(links::Stale {
                name: folder.join(name),
                now,
                listings,
            })
        });
    }

    pub fn forget(&self) {
        self.with(|folder| folder.stale.clear());
    }

    fn with<T>(&self, use_folder: impl FnOnce(&mut links::Folder) -> T) -> T {
        let mut folders = links::FOLDERS.lock().expect("folders");
        let folder = folders.iter_mut().find(|folder| folder.path == self.0);
        use_folder(folder.expect("registered"))
    }
}

impl Drop for LinkingFilesystem {
    fn drop(&mut self) {
        links::FOLDERS
            .lock()
            .expect("folders")
            .retain(|folder| folder.path != self.0);
    }
}

/// What [`super::link_move`] asks for in a test.
pub(super) mod links {
    use super::*;
    use std::ffi::{CString, OsStr};
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;

    pub(super) static FOLDERS: Mutex<Vec<Folder>> = Mutex::new(Vec::new());

    pub(super) struct Stale {
        pub(super) name: PathBuf,
        pub(super) now: Option<(OwnedFd, CString)>,
        pub(super) listings: bool,
    }

    pub(super) struct Folder {
        pub(super) path: PathBuf,
        pub(super) stop: Option<(usize, tokio_util::sync::CancellationToken)>,
        pub(super) stopped: bool,
        pub(super) stale: Vec<Stale>,
    }

    impl Folder {
        pub(super) fn new(path: PathBuf) -> Self {
            Self {
                path,
                stop: None,
                stopped: false,
                stale: Vec::new(),
            }
        }
    }

    fn within<T>(
        directory: i32,
        use_folder: impl FnOnce(&mut Folder, &Path) -> T,
    ) -> io::Result<Option<T>> {
        let mut folders = FOLDERS.lock().expect("folders");
        if folders.is_empty() {
            return Ok(None);
        }
        let path = path_of(directory)?;
        Ok(folders
            .iter_mut()
            .find(|folder| path.starts_with(&folder.path))
            .map(|folder| use_folder(folder, &path)))
    }

    pub(in super::super) fn allowed(directory: i32) -> io::Result<bool> {
        Ok(within(directory, |_, _| ())?.is_some()
            || cfg!(target_os = "linux") && !applies_to(directory, c"", c"")?)
    }

    pub(in super::super) fn step(directory: i32) -> io::Result<()> {
        let stopped = within(directory, |folder, _| {
            if let Some((left, loss)) = &mut folder.stop {
                if *left == 0 {
                    loss.cancel();
                    folder.stopped = true;
                } else {
                    *left -= 1;
                }
            }
            folder.stopped
        })?;
        match stopped {
            Some(true) => Err(io::Error::other("the test stopped the worker here")),
            _ => Ok(()),
        }
    }

    pub(in super::super) fn look_up(
        directory: i32,
        name: &CString,
    ) -> io::Result<Option<(i32, CString)>> {
        let stale = within(directory, |folder, path| {
            let path = path.join(OsStr::from_bytes(name.to_bytes()));
            let stale = folder.stale.iter().find(|stale| stale.name == path)?;
            Some(
                stale
                    .now
                    .as_ref()
                    .map(|(folder, name)| (folder.as_raw_fd(), name.clone())),
            )
        })?;
        Ok(match stale.flatten() {
            Some(answer) => answer,
            None => Some((directory, name.clone())),
        })
    }

    /// The outdated answer to whether a name exists, if there is one.
    pub(in super::super) fn remembered(directory: i32, name: &str) -> Option<bool> {
        within(directory, |folder, path| {
            let path = path.join(name);
            let stale = folder.stale.iter().find(|stale| stale.name == path)?;
            Some(stale.now.is_some())
        })
        .ok()
        .flatten()
        .flatten()
    }

    pub(in super::super) fn listed(
        directory: i32,
        names: &mut Vec<(String, u64)>,
    ) -> io::Result<()> {
        within(directory, |folder, path| {
            use std::os::unix::fs::MetadataExt;
            for stale in folder.stale.iter().filter(|stale| stale.listings) {
                if stale.name.parent() != Some(path) {
                    continue;
                }
                let name = stale.name.file_name().and_then(OsStr::to_str);
                let name = name.expect("UTF-8").to_owned();
                names.retain(|(listed, _)| *listed != name);
                if let Some((folder, now)) = &stale.now {
                    let now = path_of(folder.as_raw_fd())?.join(OsStr::from_bytes(now.to_bytes()));
                    names.push((name, std::fs::metadata(now)?.ino()));
                }
            }
            Ok(())
        })?
        .unwrap_or(Ok(()))
    }
}
