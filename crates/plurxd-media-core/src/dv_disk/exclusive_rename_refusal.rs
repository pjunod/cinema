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

type Stop = (PathBuf, usize, tokio_util::sync::CancellationToken, bool);

static STOPS: Mutex<Vec<Stop>> = Mutex::new(Vec::new());

/// A folder in which a worker dies ahead of an exclusive rename.
pub struct StoppedRenames(PathBuf);

impl StoppedRenames {
    /// `loss` is cancelled at the rename after this many, and no other is made.
    pub fn below(
        folder: &Path,
        renames: usize,
        loss: &tokio_util::sync::CancellationToken,
    ) -> Self {
        let folder = folder.canonicalize().expect("folder");
        let stop = (folder.clone(), renames, loss.clone(), false);
        STOPS.lock().expect("stops").push(stop);
        Self(folder)
    }

    /// Whether it died.
    pub fn stopped(self) -> bool {
        let stops = STOPS.lock().expect("stops");
        stops.iter().any(|stop| stop.0 == self.0 && stop.3)
    }
}

impl Drop for StoppedRenames {
    fn drop(&mut self) {
        let mut stops = STOPS.lock().expect("stops");
        stops.retain(|stop| stop.0 != self.0);
    }
}

fn stops_at(directory: i32) -> io::Result<bool> {
    let mut stops = STOPS.lock().expect("stops");
    if stops.is_empty() {
        return Ok(false);
    }
    let path = path_of(directory)?;
    let Some(stop) = stops.iter_mut().find(|stop| path.starts_with(&stop.0)) else {
        return Ok(false);
    };
    if stop.1 == 0 {
        stop.2.cancel();
        stop.3 = true;
    } else {
        stop.1 -= 1;
    }
    Ok(stop.3)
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
    if stops_at(directory)? {
        return Ok(true);
    }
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
        let watched = Self::watched(folder);
        watched.with(|folder| folder.allowed = true);
        watched
    }

    /// Whether films may be moved by links here is left to the filesystem.
    pub fn watched(folder: &Path) -> Self {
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
        self.remember_until(name, now, listings, false);
    }

    /// As a real NFSv3 client did whose directory's time did not change: also a
    /// listing is old, until this node itself changes the folder. The next one
    /// is right, and so is then what a name that it has leads to, even if the
    /// file that it led to lives on elsewhere. A name that it does not have
    /// still opens the file that `now` is, whatever this node changes.
    pub fn remember_until_own_change(&self, name: &Path, now: Option<&Path>) {
        self.remember_until(name, now, true, true);
    }

    fn remember_until(&self, name: &Path, now: Option<&Path>, listings: bool, own_change: bool) {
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
                own_change,
            })
        });
    }

    pub fn forget(&self) {
        self.with(|folder| {
            folder.stale.clear();
            folder.counts.clear();
            folder.refused_links.clear();
            folder.lost_answer = None;
        });
    }

    /// `meanwhile` happens at the step after this many, while the worker that
    /// got there stands still.
    pub fn meanwhile(&self, steps: usize, meanwhile: impl FnOnce() + Send + 'static) {
        self.with(|folder| folder.meanwhile = Some((steps, Box::new(meanwhile))));
    }

    /// This happens in the middle of the next renewal of a folder: its file is
    /// made and not deleted yet.
    pub fn during_renewal(&self, meanwhile: impl FnOnce() + Send + 'static) {
        self.with(|folder| folder.during_renewal = Some(Box::new(meanwhile)));
    }

    /// The folders that were renewed for a new listing since this was last
    /// asked, in order.
    pub fn renewals(&self) -> Vec<PathBuf> {
        self.with(|folder| std::mem::take(&mut folder.renewals))
    }

    /// Whether [`Self::meanwhile`] has happened.
    pub fn happened(&self) -> bool {
        self.with(|folder| folder.meanwhile.is_none())
    }

    /// Until `forget`, nothing may be linked under this name, as with another
    /// user's film.
    pub fn refuse_link(&self, name: &Path) {
        let folder = name.parent().expect("folder").canonicalize();
        let name = folder
            .expect("folder")
            .join(name.file_name().expect("name"));
        self.with(|folder| folder.refused_links.push(name));
    }

    /// Until `forget`, the server's link count of a file is this one.
    pub fn miscount(&self, inode: u64, links: u64) {
        self.with(|folder| folder.counts.push((inode, links)));
    }

    /// The server makes the link or rename after this many, but answers with
    /// this error.
    pub fn lose_answer(&self, operation: &'static str, after: usize, error: i32) {
        self.with(|folder| folder.lost_answer = Some((operation, after, error)));
    }

    /// Whether an answer was lost.
    pub fn answer_was_lost(&self) -> bool {
        self.with(|folder| folder.lost_answer.is_none())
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
    use super::super::link_move::Facts;
    use super::*;
    use std::ffi::{CString, OsStr};
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;

    pub(super) static FOLDERS: Mutex<Vec<Folder>> = Mutex::new(Vec::new());

    pub(super) struct Stale {
        pub(super) name: PathBuf,
        pub(super) now: Option<(OwnedFd, CString)>,
        pub(super) listings: bool,
        /// The next listing after a change by this node is right.
        pub(super) own_change: bool,
    }

    pub(super) struct Folder {
        pub(super) path: PathBuf,
        pub(super) allowed: bool,
        pub(super) stop: Option<(usize, tokio_util::sync::CancellationToken)>,
        pub(super) stopped: bool,
        pub(super) stale: Vec<Stale>,
        pub(super) meanwhile: Option<(usize, Box<dyn FnOnce() + Send>)>,
        pub(super) during_renewal: Option<Box<dyn FnOnce() + Send>>,
        pub(super) counts: Vec<(u64, u64)>,
        pub(super) refused_links: Vec<PathBuf>,
        pub(super) lost_answer: Option<(&'static str, usize, i32)>,
        /// The folders that were renewed for a new listing, in order.
        pub(super) renewals: Vec<PathBuf>,
    }

    impl Folder {
        pub(super) fn new(path: PathBuf) -> Self {
            Self {
                path,
                allowed: false,
                stop: None,
                stopped: false,
                stale: Vec::new(),
                meanwhile: None,
                during_renewal: None,
                counts: Vec::new(),
                refused_links: Vec::new(),
                lost_answer: None,
                renewals: Vec::new(),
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
        Ok(within(directory, |folder, _| folder.allowed)? == Some(true)
            || super::super::link_move::on_nfs(directory)?)
    }

    pub(in super::super) fn may_link(directory: i32, name: &CString) -> io::Result<()> {
        let refused = within(directory, |folder, path| {
            let path = path.join(OsStr::from_bytes(name.to_bytes()));
            folder.refused_links.contains(&path)
        })?;
        match refused {
            Some(true) => Err(io::Error::from_raw_os_error(libc::EPERM)),
            _ => Ok(()),
        }
    }

    pub(in super::super) fn counted(file: i32, facts: Facts) -> io::Result<Facts> {
        let links = within(file, |folder, _| {
            let count = folder
                .counts
                .iter()
                .find(|(inode, _)| *inode == facts.inode);
            count.map(|(_, links)| *links)
        });
        // A file whose last name is gone has no path to be looked up by.
        let links = links.ok().flatten().flatten().unwrap_or(facts.links);
        Ok(Facts { links, ..facts })
    }

    pub(in super::super) fn answer(
        directory: i32,
        operation: &str,
        answer: io::Result<()>,
    ) -> io::Result<()> {
        let lost = within(directory, |folder, _| match &mut folder.lost_answer {
            Some((lost, 0, error)) if *lost == operation => {
                let error = *error;
                folder.lost_answer = None;
                Some(error)
            }
            Some((lost, after, _)) if *lost == operation => {
                *after -= 1;
                None
            }
            _ => None,
        })?;
        match lost.flatten() {
            Some(error) if answer.is_ok() => Err(io::Error::from_raw_os_error(error)),
            _ => answer,
        }
    }

    pub(in super::super) fn step(directory: i32) -> io::Result<()> {
        let meanwhile = within(directory, |folder, _| match &mut folder.meanwhile {
            Some((0, _)) => folder.meanwhile.take().map(|(_, meanwhile)| meanwhile),
            Some((left, _)) => {
                *left -= 1;
                None
            }
            None => None,
        })?;
        if let Some(meanwhile) = meanwhile.flatten() {
            meanwhile();
        }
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
    pub(in super::super) fn remembered(directory: i32, name: &CString) -> Option<bool> {
        within(directory, |folder, path| {
            let path = path.join(OsStr::from_bytes(name.to_bytes()));
            let stale = folder.stale.iter().find(|stale| stale.name == path)?;
            Some(stale.now.is_some())
        })
        .ok()
        .flatten()
        .flatten()
    }

    pub(in super::super) fn renewing(directory: i32) -> io::Result<()> {
        let meanwhile = within(directory, |folder, path| {
            folder.renewals.push(path.to_owned());
            folder.during_renewal.take()
        })?;
        if let Some(meanwhile) = meanwhile.flatten() {
            meanwhile();
        }
        Ok(())
    }

    pub(in super::super) fn renewed(directory: i32) -> io::Result<()> {
        within(directory, |folder, path| {
            let here = |stale: &&mut Stale| stale.own_change && stale.name.parent() == Some(path);
            for stale in folder.stale.iter_mut().filter(here) {
                stale.listings = false;
            }
        })
        .map(|_| ())
    }

    pub(in super::super) fn listed(
        directory: i32,
        names: &mut Vec<(String, u64)>,
    ) -> io::Result<()> {
        within(directory, |folder, path| {
            use std::os::unix::fs::MetadataExt;
            folder.stale.retain(|stale| {
                let is_listed = names.iter().any(|(name, _)| path.join(name) == stale.name);
                !(stale.own_change && !stale.listings && is_listed)
            });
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
