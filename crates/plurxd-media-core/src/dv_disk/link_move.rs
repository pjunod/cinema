//! Moves of films where the filesystem has no exclusive rename, as over Linux
//! NFS.
//!
//! A move links the film under its new name, which the server does in one step
//! and only if that name is free, and then renames the old name to a new
//! unique one in the scratch: it is parked. No name is deleted or replaced on
//! the way, so whatever a client's cache answers, a film keeps a link. What is
//! cached can be wrong here: another node may have moved the film since.
//!
//! Asking the server for a directory's attributes does not make its client
//! read the directory again if the other node's change left its time as it was,
//! and NFSv3 has nothing else to tell by. Seen with a real client: the old
//! listing, and the old answer for a name, then stay for good. A change by
//! this node itself always makes it read again, so every listing here follows
//! one ([`renew`]). Even then a name that was moved away can still be opened.
//! So only such a listing says whether a name exists and which file it leads
//! to, and what is opened by the name must be that file ([`find`]).
//!
//! The move is recorded before its link. Only that record says after a stop
//! that two names are one unfinished move; equal inodes never do.
//!
//! A node that wakes up after its lease was taken over can still park a name
//! that is not its own any more. It looks once more just before, and puts back
//! what it should not have taken. If it dies in between, the parked name says
//! where it was, and a later pass puts it back ([`Films::return_parked`]).
//!
//! Once the film is seen to have its other name, the parked one has done its
//! work and is renamed again: it is settled. Nothing is ever put back from a
//! settled name, so a film that its user then deletes stays deleted.
//!
//! These two are the only links of a film that are ever deleted, during
//! cleanup, by [`drop_parked`].
use super::exclusive_rename::{blocking, REHEARSAL};
use super::*;

const PARKED: &str = ".plurx-parked-";
const SETTLED: &str = ".plurx-settled-";
/// Every record has a name of its own, so a node can only clear its own.
const RECORD: &str = ".plurx-move.";
const RECORD_DRAFT: &str = ".plurx-move-draft.";
const MAX_RECORD_BYTES: u64 = 4096;
/// An empty file that only exists to change its directory; see [`renew`].
const RENEWAL: &str = ".plurx-renewal-";
/// How often a name is listed again if it leads to another file by the time
/// that it is opened.
const FINDS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Facts {
    pub(super) inode: u64,
    pub(super) links: u64,
}

/// A move that was about to begin. Inode numbers of one server are the same
/// on every node; device numbers are not.
#[derive(Debug, Deserialize, Serialize)]
struct MoveRecord {
    from_scratch: bool,
    from: String,
    to_scratch: bool,
    to: String,
    inode: u64,
}

fn c(name: &str) -> io::Result<CString> {
    CString::new(name).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "name has NUL"))
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// What the server says now about an open file, or directory. The name it was
/// opened by may have been answered from a cache; this is not.
#[cfg(target_os = "linux")]
fn fresh(fd: i32) -> io::Result<Facts> {
    let mut facts = std::mem::MaybeUninit::<libc::statx>::zeroed();
    let wanted = libc::STATX_INO | libc::STATX_NLINK | libc::STATX_CTIME;
    check(unsafe {
        libc::statx(
            fd,
            c"".as_ptr(),
            libc::AT_EMPTY_PATH | libc::AT_STATX_FORCE_SYNC,
            wanted,
            facts.as_mut_ptr(),
        )
    })?;
    let facts = unsafe { facts.assume_init() };
    if facts.stx_mask & wanted != wanted {
        return Err(io::Error::from_raw_os_error(libc::ENOTSUP));
    }
    seam::counted(
        fd,
        Facts {
            inode: facts.stx_ino,
            links: facts.stx_nlink.into(),
        },
    )
}

#[cfg(not(target_os = "linux"))]
fn fresh(fd: i32) -> io::Result<Facts> {
    let mut facts = std::mem::MaybeUninit::<libc::stat>::uninit();
    check(unsafe { libc::fstat(fd, facts.as_mut_ptr()) })?;
    let facts = unsafe { facts.assume_init() };
    seam::counted(
        fd,
        Facts {
            inode: facts.st_ino,
            links: facts.st_nlink.into(),
        },
    )
}

/// Where a parked film was, for its parked name. A replacement on trial beside
/// the film belongs to the scratch.
fn origin(in_scratch: bool, name: &str) -> &'static str {
    if in_scratch || name.ends_with(REHEARSAL) {
        "scratch"
    } else if name.ends_with(RETAINED) {
        "retained"
    } else {
        "film"
    }
}

/// Open what a name leads to. The answer can be outdated in every way; on its
/// own it says nothing about the name.
fn open(directory: i32, name: &CString) -> io::Result<Option<OwnedFd>> {
    // Enough for NFSv4, whose server counts a directory's changes.
    fresh(directory)?;
    let looked_up = seam::look_up(directory, name)?;
    let Some((directory, name)) = &looked_up else {
        return Ok(None);
    };
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
    let raw = unsafe { libc::openat(*directory, name.as_ptr(), flags) };
    if raw >= 0 {
        return Ok(Some(unsafe { OwnedFd::from_raw_fd(raw) }));
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::NotFound {
        Ok(None)
    } else {
        Err(error)
    }
}

/// The file behind a name, if it can be opened and is the listed one. `None`
/// does not say that there is no such name; [`find`] does.
fn open_listed(
    names: &[(String, u64)],
    directory: i32,
    name: &CString,
) -> io::Result<Option<(OwnedFd, Facts)>> {
    let Some(inode) = listed(names, &name.to_string_lossy()) else {
        return Ok(None);
    };
    let Some(file) = open(directory, name)? else {
        return Ok(None);
    };
    match fresh(file.as_raw_fd()) {
        Err(error) if error.raw_os_error() == Some(libc::ESTALE) => Ok(None),
        Err(error) => Err(error),
        Ok(facts) => Ok((facts.inode == inode).then_some((file, facts))),
    }
}

/// The file behind a name. `None` if a new listing does not have the name.
fn find(directory: i32, name: &CString) -> io::Result<Option<(OwnedFd, Facts)>> {
    for _ in 0..FINDS {
        let names = list(directory)?;
        if listed(&names, &name.to_string_lossy()).is_none() {
            return Ok(None);
        }
        // Another node can have changed the name since the listing.
        if let Some(found) = open_listed(&names, directory, name)? {
            return Ok(Some(found));
        }
    }
    Err(io::Error::other(format!(
        "{} is listed, but does not lead to the listed file",
        name.to_string_lossy()
    )))
}

/// Whether a name leads to this file.
fn leads_to(directory: i32, name: &CString, inode: u64) -> io::Result<bool> {
    Ok(find(directory, name)?.is_some_and(|(_, there)| there.inode == inode))
}

/// Change a directory on NFS, so that its client reads it again. Not by its
/// mode: the library may belong to another user, and that can clear the
/// set-group-ID bit. The name is only for this, so any node may delete it.
fn renew(directory: i32) -> io::Result<()> {
    if !seam::allowed(directory)? {
        return Ok(());
    }
    let name = c(&format!("{RENEWAL}{}", uuid::Uuid::new_v4()))?;
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC;
    let raw = unsafe { libc::openat(directory, name.as_ptr(), flags, 0o600) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // Closed first, or the client would only hide it.
    drop(unsafe { OwnedFd::from_raw_fd(raw) });
    seam::renewing(directory)?;
    // Another node may have taken it for a leftover, and deleted it.
    seam::answer(directory, "renewal", unlink(directory, &name))?;
    seam::renewed(directory)
}

/// Whether [`renew`] made this file: its exact name, and nothing in it. One
/// that is gone by now was another node's.
fn is_renewal(directory: i32, name: &str) -> bool {
    let is_name = name
        .strip_prefix(RENEWAL)
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id));
    let Some(name) = is_name.then(|| c(name).ok()).flatten() else {
        return false;
    };
    let mut facts = std::mem::MaybeUninit::<libc::stat>::uninit();
    let flags = libc::AT_SYMLINK_NOFOLLOW;
    match check(unsafe { libc::fstatat(directory, name.as_ptr(), facts.as_mut_ptr(), flags) }) {
        Ok(()) => {
            let facts = unsafe { facts.assume_init() };
            facts.st_mode & libc::S_IFMT == libc::S_IFREG && facts.st_size == 0
        }
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

/// The names in a directory and the inode of each, as they are on the server.
fn list(directory: i32) -> io::Result<Vec<(String, u64)>> {
    renew(directory)?;
    read(directory)
}

/// What the client says are the names in a directory.
fn read(directory: i32) -> io::Result<Vec<(String, u64)>> {
    fresh(directory)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
    let raw = unsafe { libc::openat(directory, c".".as_ptr(), flags) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    let stream = unsafe { libc::fdopendir(raw) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        drop(unsafe { OwnedFd::from_raw_fd(raw) });
        return Err(error);
    }
    let mut names = Vec::new();
    let result = loop {
        #[cfg(target_os = "linux")]
        let errno = unsafe { libc::__errno_location() };
        #[cfg(not(target_os = "linux"))]
        let errno = unsafe { libc::__error() };
        unsafe { *errno = 0 };
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            let error = io::Error::last_os_error();
            break match error.raw_os_error() {
                None | Some(0) => Ok(()),
                _ => Err(error),
            };
        }
        let (name, inode) = unsafe {
            (
                std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()),
                (*entry).d_ino,
            )
        };
        names.push((name.to_string_lossy().into_owned(), inode));
    };
    unsafe { libc::closedir(stream) };
    result?;
    seam::listed(directory, &mut names)?;
    // What a node left that died in between. Where it cannot be deleted, it
    // still is nothing that anybody asks for.
    names.retain(|(name, _)| {
        let is_renewal = is_renewal(directory, name);
        if is_renewal {
            let _ = c(name).and_then(|name| unlink(directory, &name));
        }
        !is_renewal
    });
    Ok(names)
}

/// Whether a new listing has the name, on NFS. `None` elsewhere: there a lookup
/// is as good.
pub(super) fn lists(directory: i32, name: &CString) -> io::Result<Option<bool>> {
    if !seam::allowed(directory)? {
        return Ok(None);
    }
    Ok(Some(
        listed(&list(directory)?, &name.to_string_lossy()).is_some(),
    ))
}

/// The names in a directory by a new listing, on NFS. Elsewhere `None`, or if
/// `anywhere` the listing that its client gives.
pub(super) fn names(directory: i32, anywhere: bool) -> io::Result<Option<Vec<String>>> {
    if !anywhere && !seam::allowed(directory)? {
        return Ok(None);
    }
    let names = list(directory)?;
    Ok(Some(names.into_iter().map(|(name, _)| name).collect()))
}

fn listed(names: &[(String, u64)], name: &str) -> Option<u64> {
    names
        .iter()
        .find_map(|(listed, inode)| (listed == name).then_some(*inode))
}

/// Give an open file another name. `false` if that name is taken.
fn link(
    held: &OwnedFd,
    from: i32,
    from_name: &CString,
    to: i32,
    to_name: &CString,
) -> io::Result<bool> {
    seam::may_link(to, to_name)?;
    // By the open file, not by the name it was found under.
    #[cfg(target_os = "linux")]
    let result = {
        let _ = (from, from_name);
        let held = c(&format!("/proc/self/fd/{}", held.as_raw_fd()))?;
        unsafe {
            libc::linkat(
                libc::AT_FDCWD,
                held.as_ptr(),
                to,
                to_name.as_ptr(),
                libc::AT_SYMLINK_FOLLOW,
            )
        }
    };
    #[cfg(not(target_os = "linux"))]
    let result = {
        let _ = held;
        let source = seam::look_up(from, from_name)?.ok_or(io::ErrorKind::NotFound)?;
        unsafe { libc::linkat(source.0, source.1.as_ptr(), to, to_name.as_ptr(), 0) }
    };
    match seam::answer(to, "link", check(result)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether this is a parked or a settled name.
fn is_aside(name: &str) -> bool {
    name.starts_with(PARKED) || name.starts_with(SETTLED)
}

fn names_aside(names: &[(String, u64)], inode: u64) -> u64 {
    let aside = names
        .iter()
        .filter(|(name, there)| *there == inode && is_aside(name));
    aside.count() as u64
}

/// Rename a film within the scratch from one unique name to another. The
/// server decides: `false` if another node was first.
fn rename_aside(scratch: i32, from: &str, to: &str) -> io::Result<bool> {
    let (from, new) = (c(from)?, c(to)?);
    let renamed = check(unsafe { libc::renameat(scratch, from.as_ptr(), scratch, new.as_ptr()) });
    if let Err(error) = seam::answer(scratch, "rename", renamed) {
        // A repeated request no longer finds the old name.
        if listed(&list(scratch)?, to).is_none() {
            return match error.kind() {
                io::ErrorKind::NotFound => Ok(false),
                _ => Err(error),
            };
        }
    }
    check(unsafe { libc::fsync(scratch) })?;
    Ok(true)
}

/// Settle a parked name whose film was seen under a name of its own. An
/// outdated answer may have shown that one, so the server must also count more
/// links than there are parked and settled names. Otherwise the name stays
/// parked, for a later pass.
fn settle(scratch: i32, name: &str) -> io::Result<()> {
    let names = list(scratch)?;
    let Some((_, facts)) = open_listed(&names, scratch, &c(name)?)? else {
        return Ok(());
    };
    if facts.links > names_aside(&names, facts.inode) {
        rename_aside(scratch, name, &name.replacen(PARKED, SETTLED, 1))?;
    }
    Ok(())
}

fn cancelled(loss: &CancellationToken) -> io::Result<()> {
    if loss.is_cancelled() {
        return Err(io::Error::other("the conversion lease was lost"));
    }
    Ok(())
}

/// One move: where from, where to, and of which film.
struct Move<'a> {
    scratch: i32,
    from: i32,
    from_name: &'a CString,
    origin: &'static str,
    to: i32,
    to_name: &'a CString,
    inode: u64,
}

/// Take the film's old name out of the way, now that it has its new one. The
/// parked name is unique, so this replaces nothing. An outer error leaves open
/// what became of the old name; an inner one says why the move did not end
/// well, although nothing of it is left to finish.
fn park(this: &Move, loss: &CancellationToken) -> io::Result<io::Result<()>> {
    let Move {
        scratch,
        from,
        from_name,
        inode,
        ..
    } = *this;
    let parked = format!("{PARKED}{}-{}", this.origin, uuid::Uuid::new_v4());
    let parked_name = c(&parked)?;
    // This node may have been stopped since it made the link, and another may
    // have published at the old name. The lease is asked last: the look waits
    // for the server.
    cancelled(loss)?;
    match find(from, from_name)? {
        None => return Ok(Ok(())),
        Some((_, there)) if there.inode != inode => {
            return Ok(Err(io::Error::other(
                "the film was replaced while it was moved; the newer one was left there",
            )))
        }
        Some(_) => cancelled(loss)?,
    }
    seam::step(scratch)?;
    let renamed =
        check(unsafe { libc::renameat(from, from_name.as_ptr(), scratch, parked_name.as_ptr()) });
    let renamed = seam::answer(from, "rename", renamed);
    seam::step(scratch)?;
    let found = match (listed(&list(scratch)?, &parked), renamed) {
        // A repeated request no longer finds the old name.
        (Some(found), _) => found,
        (None, Err(error)) => return Err(error),
        (None, Ok(())) => return Err(io::Error::other("the parked film cannot be found")),
    };
    let is_it = found == inode;
    // The count of links that settling needs may include some elsewhere, so
    // the new name itself must be seen.
    if is_it && leads_to(this.to, this.to_name, inode)? {
        settle(scratch, &parked)?;
        return Ok(Ok(()));
    }
    // Another node or a user had put a film there. It goes back unless there
    // is another one again; either way it keeps this name.
    let (other, _) = find(scratch, &parked_name)?.ok_or(io::ErrorKind::NotFound)?;
    let back = link(&other, scratch, &parked_name, from, from_name);
    if matches!(back, Ok(true)) {
        settle(scratch, &parked)?;
    }
    Ok(Err(io::Error::other(
        match back {
            Ok(true) if is_it => "the film was moved elsewhere meanwhile; its old name is back".to_owned(),
            Ok(true) => "the film was replaced while it was moved; the newer one was put back".to_owned(),
            // Not renamed back: over NFS that could replace yet another film.
            Ok(false) => format!(
                "the film was replaced while it was moved, twice; the first of the newer ones is in the working directory as {parked}"
            ),
            Err(error) => format!(
                "the film was replaced while it was moved, and the newer one could not be put back: {error}; it is in the working directory as {parked}"
            ),
        },
    )))
}

fn is_record(name: &str) -> bool {
    name.starts_with(RECORD)
}

/// Returns the name of the new record.
fn write_record(scratch: i32, record: &MoveRecord) -> io::Result<CString> {
    use std::io::Write;
    if list(scratch)?.iter().any(|(name, _)| is_record(name)) {
        return Err(io::Error::other("an earlier move is not finished"));
    }
    let id = uuid::Uuid::new_v4();
    let (draft, name) = (
        c(&format!("{RECORD_DRAFT}{id}"))?,
        c(&format!("{RECORD}{id}"))?,
    );
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC;
    let raw = unsafe { libc::openat(scratch, draft.as_ptr(), flags, 0o600) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(raw) });
    let written = file
        .write_all(&serde_json::to_vec(record)?)
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            check(unsafe { libc::renameat(scratch, draft.as_ptr(), scratch, name.as_ptr()) })
        })
        .and_then(|()| check(unsafe { libc::fsync(scratch) }));
    if let Err(error) = written {
        // Nothing has been moved. A record that did get its name is harmless.
        unsafe { libc::unlinkat(scratch, draft.as_ptr(), 0) };
        return Err(error);
    }
    Ok(name)
}

fn read_record(scratch: i32, name: &CString) -> io::Result<Option<MoveRecord>> {
    use std::io::Read;
    // Another node may have cleared it since it was listed, and its name still
    // be cached; its file has no link.
    let Some(file) = open(scratch, name)? else {
        return Ok(None);
    };
    match fresh(file.as_raw_fd()) {
        Ok(Facts { links: 0, .. }) => return Ok(None),
        Err(error) if error.raw_os_error() == Some(libc::ESTALE) => return Ok(None),
        facts => facts?,
    };
    let mut bytes = Vec::new();
    std::fs::File::from(file)
        .take(MAX_RECORD_BYTES)
        .read_to_end(&mut bytes)?;
    Ok(Some(serde_json::from_slice(&bytes)?))
}

fn clear_record(scratch: i32, name: &CString) -> io::Result<()> {
    unlink(scratch, name)?;
    check(unsafe { libc::fsync(scratch) })
}

fn unlink(directory: i32, name: &CString) -> io::Result<()> {
    match check(unsafe { libc::unlinkat(directory, name.as_ptr(), 0) }) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Whether films may be moved by links from here, once the filesystem refused
/// an exclusive rename with this error.
pub(super) fn applies(directory: i32, refusal: &io::Error) -> io::Result<bool> {
    Ok(exclusive_rename::is_refusal(refusal) && seam::allowed(directory)?)
}

/// Move the film that `held` was opened as. One of the two directories is the
/// conversion's scratch. `false` if the new name is taken.
pub(super) fn link_move(
    held: &std::fs::File,
    from: i32,
    from_name: &CString,
    to: i32,
    to_name: &CString,
    loss: &CancellationToken,
) -> io::Result<bool> {
    // By a lookup, although that can be outdated: the marker is there before
    // the first move and until the last, and never in a library. A wrong
    // `false` only refuses the move.
    let marker = c(SCRATCH_OWNER_FILE)?;
    let from_scratch = raw_child_looked_up(from, &marker)?;
    let to_scratch = raw_child_looked_up(to, &marker)?;
    let scratch = match (from_scratch, to_scratch) {
        (true, _) => from,
        (_, true) => to,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "a move by links needs the conversion's working directory",
            ))
        }
    };
    let held: OwnedFd = held.try_clone()?.into();
    let before = fresh(held.as_raw_fd())?;
    let text = |name: &CString| name.to_string_lossy().into_owned();
    let this = Move {
        scratch,
        from,
        from_name,
        origin: origin(from_scratch, &text(from_name)),
        to,
        to_name,
        inode: before.inode,
    };
    let record = write_record(
        scratch,
        &MoveRecord {
            from_scratch,
            from: text(from_name),
            to_scratch,
            to: text(to_name),
            inode: before.inode,
        },
    )?;
    seam::step(scratch)?;
    // This node may have been stopped, and another have moved the film since.
    let is_there = leads_to(from, from_name, before.inode)?;
    if let Err(error) = cancelled(loss).and_then(|()| {
        is_there
            .then_some(())
            .ok_or_else(|| io::Error::other("the film was moved or replaced meanwhile"))
    }) {
        clear_record(scratch, &record)?;
        return Err(error);
    }
    let linked = link(&held, from, from_name, to, to_name)?;
    seam::step(scratch)?;
    let after = fresh(held.as_raw_fd())?;
    let at_new_name = find(to, to_name)?.map(|(_, there)| there.inode);
    let there = at_new_name == Some(before.inode);
    if !linked && !there && after.links == before.links {
        clear_record(scratch, &record)?;
        // Taken by whom? The refusal may have come from a cache.
        return at_new_name.map(|_| false).ok_or_else(|| {
            io::Error::other("the film's new name was refused as taken, but is not listed")
        });
    }
    // A repeated request finds the name that its first copy made. Without
    // proof of a new link the record stays, for the next pass to finish.
    if !there || after.links <= before.links {
        return Err(io::Error::other(
            "the film's new name could not be confirmed; its old one stays",
        ));
    }
    sync_rename_parents_raw(from, to)?;
    let parked = park(&this, loss)?;
    seam::step(scratch)?;
    sync_rename_parents_raw(from, scratch)?;
    // The film has its new name; what became of the old one is known.
    clear_record(scratch, &record)?;
    seam::step(scratch)?;
    // Without its lease this node must not describe the move in the manifest,
    // which another one may have written since.
    cancelled(loss)?;
    parked.map(|()| true)
}

/// What the ledger says of a conversion whose parked films are looked at.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    /// A publication can still go on.
    Unfinished,
    Committed,
    /// It failed, or was rolled back.
    Ended,
}

/// Where the films of one conversion can be.
struct Films {
    scratch: SecureDirectory,
    folder: SecureDirectory,
    directory: PathBuf,
    film: String,
    retained: String,
    original: u64,
    replacement: Option<u64>,
    rolled_back: bool,
}

impl Films {
    async fn of(
        paths: &ConversionPaths,
        file: &MediaFile,
        scratch: &OwnedScratch,
    ) -> Result<Self, String> {
        let owner = &scratch.owner;
        Ok(Self {
            scratch: scratch.directory.clone(),
            folder: open_parent(&file.path, "media source").await?,
            directory: paths.directory.clone(),
            film: path_child_name(&file.path, "media source")?,
            retained: path_child_name(&paths.retained_original, "retained original")?,
            original: owner.source.local.identity.inode,
            replacement: owner
                .replacement
                .as_ref()
                .map(|replacement| replacement.local.identity.inode),
            rolled_back: owner.rollback_reason.is_some(),
        })
    }

    /// Whether the library has a film under its own or the original's name, by
    /// this new listing and by the name itself.
    fn in_library(&self, library: &[(String, u64)], inode: u64) -> io::Result<bool> {
        for name in [&self.film, &self.retained] {
            if listed(library, name) == Some(inode)
                && open_listed(library, self.folder.raw_fd(), &c(name)?)?.is_some()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Put a film back that only has parked names: its node died before it
    /// could. The link never replaces anything, so a wrong answer from a cache
    /// can at worst give a film a second name. While a publication can still
    /// go on, an original also goes back into the scratch, and a film that
    /// cannot be put back holds it. Settled names are left alone: if a film
    /// has no other, its user deleted it.
    fn return_parked(&self, row: Row, loss: &CancellationToken) -> io::Result<()> {
        let unfinished = row == Row::Unfinished;
        let (scratch, folder) = (self.scratch.raw_fd(), self.folder.raw_fd());
        let names = list(scratch)?;
        let mut parked: Vec<_> = names
            .iter()
            .filter(|(name, _)| name.starts_with(PARKED))
            .collect();
        if parked.is_empty() {
            return Ok(());
        }
        let library = list(folder)?;
        // A user's newer film goes first, and each to the library if it was there.
        let from = |name: &str| name[PARKED.len()..].split('-').next().map(str::to_owned);
        parked.sort_by_key(|(name, inode)| {
            (
                Some(*inode) == self.replacement,
                *inode == self.original,
                from(name).as_deref() == Some("scratch"),
            )
        });
        let mut has_name = Vec::new();
        for (_, inode) in &parked {
            // The client's name for a deleted file that is still open goes away.
            let in_scratch = names.iter().any(|(name, there)| {
                there == inode && !is_aside(name) && !name.starts_with(".nfs")
            });
            if in_scratch || self.in_library(&library, *inode)? {
                has_name.push(*inode);
            }
        }
        let mut why = None;
        for (name, inode) in &parked {
            let is_replacement = Some(*inode) == self.replacement;
            // After a rollback the replacement is only waste.
            if has_name.contains(inode) || is_replacement && self.rolled_back {
                continue;
            }
            let own = if is_replacement {
                "replacement.mkv"
            } else {
                "source.p7.original"
            };
            let place = match from(name).as_deref() {
                // The converted film belongs at the path by now.
                _ if row == Row::Committed && *inode == self.original => {
                    Some((folder, self.retained.as_str()))
                }
                Some("film") => Some((folder, self.film.as_str())),
                Some("retained") => Some((folder, self.retained.as_str())),
                _ => None,
            };
            let is_ours = is_replacement || *inode == self.original;
            let in_scratch = (unfinished && is_ours).then_some((scratch, own));
            let mut places = place.into_iter().chain(in_scratch).peekable();
            if places.peek().is_none() {
                continue;
            }
            // Another node may have settled it, and the user deleted the film,
            // since this node's listings. Only the server knows: whoever gets
            // to rename it puts it back.
            cancelled(loss)?;
            let kind = from(name).unwrap_or_default();
            let claimed = format!("{PARKED}{kind}-{}", uuid::Uuid::new_v4());
            if !rename_aside(scratch, name, &claimed)? {
                continue;
            }
            seam::step(scratch)?;
            let claimed_name = c(&claimed)?;
            let (held, facts) = find(scratch, &claimed_name)?.ok_or(io::ErrorKind::NotFound)?;
            if facts.inode != *inode {
                return Err(io::Error::other("a parked name led to another film"));
            }
            let mut is_back = false;
            for (directory, own) in places {
                cancelled(loss)?;
                match link(&held, scratch, &claimed_name, directory, &c(own)?) {
                    Ok(true) => {
                        check(unsafe { libc::fsync(directory) })?;
                        tracing::warn!(name = own, "put a parked film back");
                        is_back = true;
                        break;
                    }
                    Ok(false) => {}
                    Err(error) => why = Some(error),
                }
            }
            seam::step(scratch)?;
            // Its old name again, so that a held row names the same file.
            rename_aside(scratch, &claimed, name)?;
            if is_back {
                has_name.push(*inode);
            }
        }
        for (name, inode) in &parked {
            if has_name.contains(inode) {
                cancelled(loss)?;
                settle(scratch, name)?;
            }
        }
        for (name, inode) in parked {
            let held = !has_name.contains(inode) && Some(*inode) != self.replacement;
            if held && (unfinished || why.is_some()) {
                return Err(io::Error::other(format!(
                    "a film that was taken from its place could not be put back{}: it is {}",
                    why.map_or_else(String::new, |error| format!(" ({error})")),
                    self.directory.join(name).display()
                )));
            }
        }
        Ok(())
    }

    fn finish_moves(&self, loss: &CancellationToken) -> io::Result<()> {
        let scratch = self.scratch.raw_fd();
        for (name, _) in list(scratch)?.iter().filter(|(name, _)| is_record(name)) {
            let name = c(name)?;
            if let Some(record) = read_record(scratch, &name)? {
                self.finish(&record, loss)?.map_or_else(
                    |why| clear_record(scratch, &name).and(Err(why)),
                    |()| clear_record(scratch, &name),
                )?;
            }
        }
        Ok(())
    }

    /// Do what is left of a recorded move. The two errors are as in [`park`].
    fn finish(&self, record: &MoveRecord, loss: &CancellationToken) -> io::Result<io::Result<()>> {
        let (scratch, folder) = (self.scratch.raw_fd(), self.folder.raw_fd());
        let side = |in_scratch| if in_scratch { scratch } else { folder };
        let (from, to) = (side(record.from_scratch), side(record.to_scratch));
        let (from_name, to_name) = (c(&record.from)?, c(&record.to)?);
        let film = find(from, &from_name)?.filter(|(_, facts)| facts.inode == record.inode);
        if let Some((film, before)) = &film {
            cancelled(loss)?;
            let linked = link(film, from, &from_name, to, &to_name)?;
            seam::step(scratch)?;
            if !linked && !leads_to(to, &to_name, record.inode)? {
                // Another file has the new name, so the move never happened.
                return if fresh(film.as_raw_fd())?.links == before.links {
                    Ok(Ok(()))
                } else {
                    Err(io::Error::other(
                        "the film's new name could not be confirmed",
                    ))
                };
            }
            sync_rename_parents_raw(from, to)?;
            let parked = park(
                &Move {
                    scratch,
                    from,
                    from_name: &from_name,
                    origin: origin(record.from_scratch, &record.from),
                    to,
                    to_name: &to_name,
                    inode: record.inode,
                },
                loss,
            )?;
            seam::step(scratch)?;
            sync_rename_parents_raw(from, scratch)?;
            return Ok(parked);
        }
        // The move ended, or another node went on from there: then the film
        // has some name here, if only a parked one, which is dealt with next.
        if leads_to(to, &to_name, record.inode)?
            || list(scratch)?
                .iter()
                .any(|(_, inode)| *inode == record.inode)
            || self.in_library(&list(folder)?, record.inode)?
        {
            return Ok(Ok(()));
        }
        Err(io::Error::other(format!(
            "a film was being moved from {} to {} and cannot be found",
            record.from, record.to
        )))
    }

    /// Forget the moves that have moved nothing yet.
    fn call_off(&self, loss: &CancellationToken) -> io::Result<()> {
        let (scratch, folder) = (self.scratch.raw_fd(), self.folder.raw_fd());
        let side = |in_scratch| if in_scratch { scratch } else { folder };
        for (name, _) in list(scratch)?.iter().filter(|(name, _)| is_record(name)) {
            let name = c(name)?;
            let Some(record) = read_record(scratch, &name)? else {
                continue;
            };
            let (from, to) = (side(record.from_scratch), side(record.to_scratch));
            if leads_to(from, &c(&record.from)?, record.inode)?
                && !leads_to(to, &c(&record.to)?, record.inode)?
            {
                cancelled(loss)?;
                clear_record(scratch, &name)?;
            }
        }
        Ok(())
    }

    /// Forget a move whose film has arrived in the library and is nowhere else.
    fn clear_settled_records(&self, loss: &CancellationToken) -> io::Result<()> {
        let scratch = self.scratch.raw_fd();
        let names = list(scratch)?;
        for (name, _) in names.iter().filter(|(name, _)| is_record(name)) {
            let name = c(name)?;
            let Some(record) = read_record(scratch, &name)? else {
                continue;
            };
            let in_scratch = names
                .iter()
                .any(|(name, inode)| *inode == record.inode && !is_aside(name));
            if !in_scratch && self.in_library(&list(self.folder.raw_fd())?, record.inode)? {
                cancelled(loss)?;
                clear_record(scratch, &name)?;
            }
        }
        Ok(())
    }

    fn drop_parked(&self, loss: &CancellationToken) -> io::Result<()> {
        let (scratch, folder) = (self.scratch.raw_fd(), self.folder.raw_fd());
        let names = list(scratch)?;
        if names.iter().any(|(name, _)| is_record(name)) {
            return Ok(());
        }
        for (name, _) in names.iter().filter(|(name, _)| is_aside(name)) {
            // Asked again for each: another node may be cleaning up as well.
            let names = list(scratch)?;
            let library = list(folder)?;
            let name = c(name)?;
            // Closed again before the name goes, or the client would only hide it.
            let Some(facts) = open_listed(&names, scratch, &name)?.map(|(_, facts)| facts) else {
                continue;
            };
            let inode = facts.inode;
            let aside = names_aside(&names, inode);
            // If every cleaner deletes a different one of them, a link is left.
            let has_another = facts.links > aside && self.in_library(&library, inode)?;
            let is_replaced = self.replacement == Some(inode)
                && open_listed(&library, folder, &c(&self.film)?)?
                    .is_some_and(|(_, there)| there.inode != inode);
            cancelled(loss)?;
            if has_another || is_replaced {
                seam::step(scratch)?;
                unlink(scratch, &name)?;
            }
        }
        check(unsafe { libc::fsync(scratch) })
    }
}

/// Finish the moves that a stop left, and put back what a stopped node took
/// by mistake. If a film is not where a record allows, or cannot be put back,
/// the conversion is held.
pub async fn finish_interrupted_move(
    file: &MediaFile,
    loss: &CancellationToken,
) -> Result<(), String> {
    let paths = ConversionPaths::for_file(file)?;
    let scratch = require_owned_scratch(&paths, file, None).await?;
    if left_behind(&paths, &scratch.directory).await?.is_none() {
        return Ok(());
    }
    let films = Films::of(&paths, file, &scratch).await?;
    let loss = loss.clone();
    blocking("finishing an interrupted move", move || {
        // Also after an error: a film may be missing from its path.
        let finished = films.finish_moves(&loss);
        films.return_parked(Row::Unfinished, &loss).and(finished)
    })
    .await
}

/// The same for a conversion that nobody goes on with: a move that has moved
/// nothing is not made any more, and while the original is there, the converted
/// film is not brought to the path that the original goes back to.
pub(super) async fn settle_moves(
    paths: &ConversionPaths,
    file: &MediaFile,
    scratch: &OwnedScratch,
    loss: &CancellationToken,
) -> Result<(), String> {
    if left_behind(paths, &scratch.directory).await?.is_none() {
        return Ok(());
    }
    let mut films = Films::of(paths, file, scratch).await?;
    let loss = loss.clone();
    blocking("settling the moves of a removed film", move || {
        films.call_off(&loss)?;
        let finished = films.finish_moves(&loss);
        films.rolled_back |= list(films.scratch.raw_fd())?
            .iter()
            .any(|(_, inode)| *inode == films.original);
        films.return_parked(Row::Unfinished, &loss).and(finished)
    })
    .await
}

/// Whether all that is left of moved films are settled names: each was seen
/// under a name of its own since, so if it has none now, its user deleted it.
/// It may have one again, if another node does not know yet that it lost its
/// lease and rolled its publication back just now.
pub(super) async fn was_deleted_by_its_user(
    paths: &ConversionPaths,
    file: &MediaFile,
    scratch: &OwnedScratch,
) -> Result<bool, String> {
    let films = Films::of(paths, file, scratch).await?;
    blocking("looking for the name of a removed film", move || {
        let names = list(films.scratch.raw_fd())?;
        if names
            .iter()
            .any(|(name, _)| is_record(name) || name.starts_with(PARKED))
        {
            return Ok(false);
        }
        let settled: Vec<_> = names.iter().filter(|(name, _)| is_aside(name)).collect();
        // A look at the library changes it, so only if it matters.
        if settled.is_empty() {
            return Ok(false);
        }
        let library = list(films.folder.raw_fd())?;
        for (_, inode) in settled {
            if films.in_library(&library, *inode)? {
                return Ok(false);
            }
        }
        Ok(true)
    })
    .await
}

/// Delete the files of a conversion that hold no original.
pub(super) async fn drop_derived(
    directory: &SecureDirectory,
    loss: &CancellationToken,
) -> Result<(), String> {
    let (directory, loss) = (directory.clone(), loss.clone());
    blocking("freeing the working files", move || {
        for name in DERIVED {
            cancelled(&loss)?;
            unlink(directory.raw_fd(), &c(name)?)?;
        }
        Ok(())
    })
    .await
}

/// Why a scratch may hold a film by what this module left in it.
pub(super) async fn left_behind(
    paths: &ConversionPaths,
    directory: &SecureDirectory,
) -> Result<Option<String>, String> {
    let (path, directory) = (paths.directory.clone(), directory.clone());
    blocking("listing the working directory", move || {
        let names = list(directory.raw_fd())?;
        if names.iter().any(|(name, _)| is_record(name)) {
            return Ok(Some("a move of the film is not finished".to_owned()));
        }
        Ok(names
            .into_iter()
            .find(|(name, _)| is_aside(name))
            .map(|(name, _)| format!("a film that was moved is at {}", path.join(name).display())))
    })
    .await
}

/// Where the original is if the library no longer has it, because its user
/// deleted it there: the name in the scratch that is kept for that.
pub async fn original_only_aside(file: &MediaFile) -> Option<OriginalPlace> {
    OriginalPlace::told(file, find_original_only_aside(file).await).await
}

pub(super) async fn find_original_only_aside(file: &MediaFile) -> Result<Option<PathBuf>, String> {
    let paths = ConversionPaths::for_file(file)?;
    let scratch = require_owned_scratch(&paths, file, None).await?;
    let films = Films::of(&paths, file, &scratch).await?;
    let name = blocking("looking for the original", move || {
        let names = list(films.scratch.raw_fd())?;
        let is_original = |(_, inode): &&(String, u64)| *inode == films.original;
        let name = names
            .iter()
            .filter(is_original)
            .find(|(name, _)| is_aside(name));
        Ok(match name {
            Some((name, _))
                if !films.in_library(&list(films.folder.raw_fd())?, films.original)? =>
            {
                Some(name.clone())
            }
            _ => None,
        })
    });
    Ok(name.await?.map(|name| paths.directory.join(name)))
}

/// Where this client's own listings have the original, if not at the film's
/// path. They can be outdated, so this is only to be told, never acted on.
pub(super) async fn original_last_seen(file: &MediaFile) -> Result<Option<PathBuf>, String> {
    let paths = ConversionPaths::for_file(file)?;
    let scratch = require_owned_scratch(&paths, file, None).await?;
    let films = Films::of(&paths, file, &scratch).await?;
    blocking("reading where the original was", move || {
        // By its name too, like a look that is certain.
        let own = ["source.p7.original", DISCARD_PENDING_FILE];
        let is_original = |(name, inode): &&(String, u64)| {
            *inode == films.original || own.contains(&name.as_str())
        };
        let library = read(films.folder.raw_fd())?;
        if listed(&library, &films.film) == Some(films.original) {
            return Ok(None);
        }
        let name = read(films.scratch.raw_fd())?
            .iter()
            .find(is_original)
            .map(|(name, _)| films.directory.join(name));
        Ok(name.or_else(|| {
            (listed(&library, &films.retained) == Some(films.original))
                .then_some(paths.retained_original)
        }))
    })
    .await
}

/// Delete the parked and settled names of films that have another name, after a
/// film that has none was put back. This is the only place that deletes a link of a film.
///
/// The number of links comes from the server by the open file, not by a name.
/// That the film is in the library, and not only linked from somewhere else,
/// is read from a new listing, and must also be true of the name when it is
/// opened.
pub(super) async fn drop_parked(
    paths: &ConversionPaths,
    file: &MediaFile,
    scratch: &OwnedScratch,
    committed: bool,
    loss: &CancellationToken,
) -> Result<(), String> {
    if left_behind(paths, &scratch.directory).await?.is_none() {
        return Ok(());
    }
    let films = Films::of(paths, file, scratch).await?;
    let loss = loss.clone();
    let row = if committed {
        Row::Committed
    } else {
        Row::Ended
    };
    blocking("freeing the names of moved films", move || {
        films.return_parked(row, &loss)?;
        films.clear_settled_records(&loss)?;
        films.drop_parked(&loss)
    })
    .await
}

/// The files of a conversion that hold no original, whatever a cache says of
/// them: no film is ever moved to one of these names.
pub(super) const DERIVED: [&str; 9] = [
    "BL_RPU.hevc",
    "BL_RPU.p81.hevc",
    "RPU.bin",
    "RPU.timeline",
    "RPU.fitted.bin",
    "replacement.verify.hevc",
    "replacement.verify.rpu",
    "replacement.mkv",
    FAILED_PUBLISHED_FILE,
];

/// Remove a scratch in place, where it cannot first be renamed exclusively.
/// Only names that hold no original are deleted, and none of them if there is
/// any other. The server refuses to remove a directory that is not empty.
pub(super) async fn remove_scratch_in_place(
    parent: &SecureDirectory,
    paths: &ConversionPaths,
    scratch: &OwnedScratch,
    loss: &CancellationToken,
) -> Result<(), String> {
    let (parent, directory) = (parent.clone(), scratch.directory.clone());
    let root = paths.directory_name.clone();
    let loss = loss.clone();
    let removed = blocking("removing the working directory", move || {
        let scratch = directory.raw_fd();
        let mut names: Vec<_> = list(scratch)?.into_iter().map(|(name, _)| name).collect();
        names.retain(|name| ![".", "..", SCRATCH_OWNER_FILE].contains(&name.as_str()));
        // First, as the server refuses it if there still is something in it.
        names.sort_by_key(|name| name != PRIVATE_DELETE_ANCHOR);
        let others: Vec<_> = names
            .iter()
            .filter(|name| {
                *name != PRIVATE_DELETE_ANCHOR
                    && !DERIVED.contains(&name.as_str())
                    && *name != RENAME_PROBE_FILE
                    && !name.starts_with(RECORD_DRAFT)
            })
            .collect();
        if !others.is_empty() {
            return Err(io::Error::other(format!("it also holds {others:?}")));
        }
        for name in &names {
            cancelled(&loss)?;
            if name == PRIVATE_DELETE_ANCHOR {
                check(unsafe { libc::unlinkat(scratch, c(name)?.as_ptr(), libc::AT_REMOVEDIR) })?;
            } else {
                unlink(scratch, &c(name)?)?;
            }
        }
        cancelled(&loss)?;
        unlink(scratch, &c(SCRATCH_OWNER_FILE)?)?;
        let root = c(&root)?;
        Ok(
            check(unsafe { libc::unlinkat(parent.raw_fd(), root.as_ptr(), libc::AT_REMOVEDIR) })
                .err()
                .map(|error| error.to_string()),
        )
    })
    .await?;
    let Some(error) = removed else {
        return Ok(());
    };
    // Without its manifest nothing would know what is in it.
    write_scratch_owner(&scratch.directory, &scratch.owner).await?;
    Err(format!("removing the working directory: {error}"))
}

/// Whether an empty file of our own can make the way that a film would, and
/// everything that it depends on can be asked. `outside` exists; `inside` does
/// not. Both are left to the caller to remove.
pub(super) fn probe(
    folder: i32,
    outside: &CString,
    directory: i32,
    inside: &CString,
    film: &CString,
) -> io::Result<bool> {
    let tried = (|| {
        let (held, before) = find(folder, outside)?.ok_or(io::ErrorKind::NotFound)?;
        let linked = link(&held, folder, outside, directory, inside)?;
        let again = link(&held, folder, outside, directory, inside)?;
        let after = fresh(held.as_raw_fd())?;
        let name = inside.to_string_lossy();
        // Linux lets only its owner link a file that one may not write.
        let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
        let status = unsafe {
            libc::fstatat(
                folder,
                film.as_ptr(),
                metadata.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        let own = status != 0
            || unsafe { metadata.assume_init() }.st_uid == unsafe { libc::geteuid() }
            || unsafe {
                libc::faccessat(
                    folder,
                    film.as_ptr(),
                    libc::R_OK | libc::W_OK,
                    libc::AT_EACCESS,
                )
            } == 0;
        Ok(own
            && linked
            && !again
            && after.links == before.links + 1
            && listed(&list(directory)?, &name) == Some(before.inode))
    })();
    match tried {
        Err(error)
            if exclusive_rename::is_refusal(&error)
                || matches!(
                    error.raw_os_error(),
                    Some(libc::EPERM | libc::EMLINK | libc::EXDEV)
                ) =>
        {
            Ok(false)
        }
        tried => tried,
    }
}

/// Whether a directory is on NFS. Only its client is known to refuse the
/// exclusive rename while the server makes a link in one step.
#[cfg(target_os = "linux")]
pub(super) fn on_nfs(directory: i32) -> io::Result<bool> {
    let mut filesystem = std::mem::MaybeUninit::<libc::statfs>::uninit();
    check(unsafe { libc::fstatfs(directory, filesystem.as_mut_ptr()) })?;
    // NFS_SUPER_MAGIC; the type of this field differs between C libraries.
    Ok(unsafe { filesystem.assume_init() }.f_type == 0x6969)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn on_nfs(_: i32) -> io::Result<bool> {
    Ok(false)
}

#[cfg(not(any(test, feature = "test-support")))]
mod seam {
    use super::{io, CString, Facts};

    pub(super) use super::on_nfs as allowed;
    pub(super) fn step(_: i32) -> io::Result<()> {
        Ok(())
    }
    pub(super) fn look_up(directory: i32, name: &CString) -> io::Result<Option<(i32, &CString)>> {
        Ok(Some((directory, name)))
    }
    pub(super) fn renewing(_: i32) -> io::Result<()> {
        Ok(())
    }
    pub(super) fn renewed(_: i32) -> io::Result<()> {
        Ok(())
    }
    pub(super) fn listed(_: i32, _: &mut Vec<(String, u64)>) -> io::Result<()> {
        Ok(())
    }
    pub(super) fn may_link(_: i32, _: &CString) -> io::Result<()> {
        Ok(())
    }
    pub(super) fn counted(_: i32, facts: Facts) -> io::Result<Facts> {
        Ok(facts)
    }
    pub(super) fn answer(_: i32, _: &str, answer: io::Result<()>) -> io::Result<()> {
        answer
    }
}

#[cfg(any(test, feature = "test-support"))]
use super::exclusive_rename_refusal::links as seam;

/// The parts of a move that the test on two real NFS clients uses alone.
#[cfg(test)]
pub(super) mod lab {
    use super::*;

    pub(in super::super) fn facts(file: i32) -> io::Result<(u64, u64)> {
        fresh(file).map(|facts| (facts.inode, facts.links))
    }

    pub(in super::super) fn names(directory: i32) -> io::Result<Vec<(String, u64)>> {
        list(directory)
    }

    pub(in super::super) fn names_without_renewal(
        directory: i32,
    ) -> io::Result<Vec<(String, u64)>> {
        read(directory)
    }

    pub(in super::super) fn link_held(
        held: &OwnedFd,
        directory: i32,
        from: &CString,
        to: &CString,
    ) -> io::Result<bool> {
        link(held, directory, from, directory, to)
    }

    pub(in super::super) fn record(directory: i32) -> io::Result<CString> {
        let record = MoveRecord {
            from_scratch: false,
            from: "from".to_owned(),
            to_scratch: true,
            to: "to".to_owned(),
            inode: 1,
        };
        write_record(directory, &record)
    }

    pub(in super::super) fn clear(directory: i32, name: &CString) -> io::Result<()> {
        clear_record(directory, name)
    }

    pub(in super::super) fn records(directory: i32) -> io::Result<usize> {
        let mut found = 0;
        for (name, _) in list(directory)?.iter().filter(|(name, _)| is_record(name)) {
            found += usize::from(read_record(directory, &c(name)?)?.is_some());
        }
        Ok(found)
    }
}
