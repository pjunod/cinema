//! Moves of films where the filesystem has no exclusive rename, as over Linux
//! NFS.
//!
//! A move links the film under its new name, which the server does in one step
//! and only if that name is free, and then renames the old name to a new
//! unique one in the scratch: it is parked. No name is deleted or replaced on
//! the way, so whatever a client's cache answers, a film keeps a link. What is
//! cached can be wrong here: another node may have moved the film since.
//!
//! The move is recorded before its link. Only that record says after a stop
//! that two names are one unfinished move; equal inodes never do.
//!
//! A parked name is the only link of a film that is ever deleted, during
//! cleanup, by [`drop_parked`].
use super::exclusive_rename::blocking;
use super::*;

const PARKED: &str = ".plurx-parked-";
const MOVE_RECORD: &str = ".plurx-move.json";
const MAX_RECORD_BYTES: u64 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Facts {
    inode: u64,
    links: u64,
    size: u64,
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
    let wanted = libc::STATX_INO | libc::STATX_NLINK | libc::STATX_SIZE | libc::STATX_CTIME;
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
    Ok(Facts {
        inode: facts.stx_ino,
        links: facts.stx_nlink.into(),
        size: facts.stx_size,
    })
}

#[cfg(not(target_os = "linux"))]
fn fresh(fd: i32) -> io::Result<Facts> {
    let mut facts = std::mem::MaybeUninit::<libc::stat>::uninit();
    check(unsafe { libc::fstat(fd, facts.as_mut_ptr()) })?;
    let facts = unsafe { facts.assume_init() };
    Ok(Facts {
        inode: facts.st_ino,
        links: facts.st_nlink.into(),
        size: facts.st_size.max(0) as u64,
    })
}

fn open(directory: i32, name: &CString) -> io::Result<Option<OwnedFd>> {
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

/// The file behind a name. Its facts are current; that the name still leads to
/// it is not certain.
fn look(directory: i32, name: &CString) -> io::Result<Option<Facts>> {
    let Some(file) = open(directory, name)? else {
        return Ok(None);
    };
    match fresh(file.as_raw_fd()) {
        Err(error) if error.raw_os_error() == Some(libc::ESTALE) => Ok(None),
        facts => facts.map(Some),
    }
}

/// The names in a directory and the inode of each. Asking for the directory's
/// attributes first lets the client notice that its listing is out of date.
fn list(directory: i32) -> io::Result<Vec<(String, u64)>> {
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
    Ok(names)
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
    match check(result) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

/// Take the film's old name out of the way, now that it has its new one. The
/// new parked name is unique, so this replaces nothing.
fn park(scratch: i32, from: i32, name: &CString, inode: u64) -> io::Result<()> {
    let parked = format!("{PARKED}{}", uuid::Uuid::new_v4());
    let parked_name = c(&parked)?;
    let renamed =
        check(unsafe { libc::renameat(from, name.as_ptr(), scratch, parked_name.as_ptr()) });
    seam::step(scratch)?;
    let found = match (listed(&list(scratch)?, &parked), renamed) {
        // A repeated request no longer finds the old name.
        (Some(found), _) => found,
        (None, Err(error)) => return Err(error),
        (None, Ok(())) => return Err(io::Error::other("the parked film cannot be found")),
    };
    if found == inode {
        return Ok(());
    }
    // Somebody had put another film there. It goes back unless there is a
    // third one; either way it keeps this name.
    let other = open(scratch, &parked_name)?.ok_or(io::ErrorKind::NotFound)?;
    if link(&other, scratch, &parked_name, from, name)? {
        return Err(io::Error::other(
            "the film was replaced while it was moved; the newer one was put back",
        ));
    }
    Err(io::Error::other(format!(
        "the film was replaced while it was moved, twice; the first of the newer ones is in the working directory as {parked}"
    )))
}

fn write_record(scratch: i32, record: &MoveRecord) -> io::Result<()> {
    use std::io::Write;
    let draft = c(&format!("{MOVE_RECORD}.{}", uuid::Uuid::new_v4()))?;
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC;
    let raw = unsafe { libc::openat(scratch, draft.as_ptr(), flags, 0o600) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(raw) });
    let name = c(MOVE_RECORD)?;
    let written = file
        .write_all(&serde_json::to_vec(record)?)
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            // Never over the record of another unfinished move.
            check(unsafe { libc::linkat(scratch, draft.as_ptr(), scratch, name.as_ptr(), 0) })
        })
        .and_then(|()| check(unsafe { libc::fsync(scratch) }));
    unsafe { libc::unlinkat(scratch, draft.as_ptr(), 0) };
    written.map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => io::Error::other("an earlier move is not finished"),
        _ => error,
    })
}

fn read_record(scratch: i32) -> io::Result<Option<MoveRecord>> {
    use std::io::Read;
    // The name of a finished record may still be cached; its file has no link.
    fresh(scratch)?;
    let Some(file) = open(scratch, &c(MOVE_RECORD)?)? else {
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

fn clear_record(scratch: i32) -> io::Result<()> {
    unlink(scratch, &c(MOVE_RECORD)?)?;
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
) -> io::Result<bool> {
    let marker = c(SCRATCH_OWNER_FILE)?;
    let from_scratch = raw_child_exists(from, &marker)?;
    let to_scratch = raw_child_exists(to, &marker)?;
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
    write_record(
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
    let linked = link(&held, from, from_name, to, to_name)?;
    seam::step(scratch)?;
    let after = fresh(held.as_raw_fd())?;
    let there = look(to, to_name)?.is_some_and(|there| there.inode == before.inode);
    // A repeated request finds the name that its first copy made.
    if !linked && !(there && after.links == before.links + 1) {
        clear_record(scratch)?;
        return Ok(false);
    }
    if !there || after.links <= before.links {
        return Err(io::Error::other(
            "the film's new name could not be confirmed; its old one stays",
        ));
    }
    sync_rename_parents_raw(from, to)?;
    let parked = park(scratch, from, from_name, before.inode);
    seam::step(scratch)?;
    sync_rename_parents_raw(from, scratch)?;
    // The film has its new name; what became of the old one is known.
    clear_record(scratch)?;
    seam::step(scratch)?;
    parked.map(|()| true)
}

/// Finish the move that a stop left. The record says which film was going
/// where. If the film is not where the record allows, nothing is done and the
/// conversion is held.
pub async fn finish_interrupted_move(
    file: &MediaFile,
    loss: &CancellationToken,
) -> Result<(), String> {
    let paths = ConversionPaths::for_file(file)?;
    let scratch = require_owned_scratch(&paths, file, None).await?.directory;
    let folder = open_parent(&file.path, "media source").await?;
    if loss.is_cancelled() {
        return Err("conversion lease was lost before finishing an interrupted move".to_owned());
    }
    blocking("finishing an interrupted move", move || {
        finish_interrupted_move_raw(scratch.raw_fd(), folder.raw_fd())
    })
    .await
}

fn finish_interrupted_move_raw(scratch: i32, folder: i32) -> io::Result<()> {
    let Some(record) = read_record(scratch)? else {
        return Ok(());
    };
    fresh(folder)?;
    let side = |in_scratch| if in_scratch { scratch } else { folder };
    let (from, to) = (side(record.from_scratch), side(record.to_scratch));
    let (from_name, to_name) = (c(&record.from)?, c(&record.to)?);
    let film = open(from, &from_name)?;
    let is_it = |facts: Option<Facts>| facts.is_some_and(|facts| facts.inode == record.inode);
    let still_there = match &film {
        Some(film) => is_it(Some(fresh(film.as_raw_fd())?)),
        None => false,
    };
    if still_there {
        let film = film.as_ref().expect("checked above");
        let linked = link(film, from, &from_name, to, &to_name)?;
        seam::step(scratch)?;
        if linked || is_it(look(to, &to_name)?) {
            sync_rename_parents_raw(from, to)?;
            let parked = park(scratch, from, &from_name, record.inode);
            seam::step(scratch)?;
            sync_rename_parents_raw(from, scratch)?;
            clear_record(scratch)?;
            return parked;
        }
        // Another file has the new name, so the move never happened.
    } else if !is_it(look(to, &to_name)?) {
        let parked = list(scratch)?
            .into_iter()
            .find(|(name, inode)| name.starts_with(PARKED) && *inode == record.inode)
            .map_or_else(
                || "it cannot be found".to_owned(),
                |(name, _)| format!("it is in the working directory as {name}"),
            );
        return Err(io::Error::other(format!(
            "a film was being moved from {} to {} and has neither name: {parked}",
            record.from, record.to
        )));
    }
    clear_record(scratch)
}

/// Why a scratch may hold a film by what this module left in it.
pub(super) async fn unsettled(directory: &SecureDirectory) -> Result<Option<String>, String> {
    let directory = directory.clone();
    blocking("listing the working directory", move || {
        let names = list(directory.raw_fd())?;
        if listed(&names, MOVE_RECORD).is_some() {
            return Ok(Some("a move of the film is not finished".to_owned()));
        }
        Ok(names
            .into_iter()
            .find(|(name, _)| name.starts_with(PARKED))
            .map(|(name, _)| format!("a film that was moved is also here, as {name}")))
    })
    .await
}

/// Delete the parked names of films that have another name. This is the only
/// place that deletes a link of a film.
///
/// The number of links comes from the server by the open file, not by a name,
/// so a link that is the last one stays whatever a cache says. That the film
/// is in the library, and not only linked from somewhere else, is read from a
/// new listing, and must also be true of the name when it is opened.
pub(super) async fn drop_parked(
    paths: &ConversionPaths,
    file: &MediaFile,
    scratch: &OwnedScratch,
    loss: &CancellationToken,
) -> Result<(), String> {
    if unsettled(&scratch.directory).await?.is_none() {
        return Ok(());
    }
    let folder = open_parent(&file.path, "media source").await?;
    let film = path_child_name(&file.path, "media source")?;
    let retained = path_child_name(&paths.retained_original, "retained original")?;
    let directory = scratch.directory.clone();
    // The replacement can be made again: it goes once there is a film.
    let replacement = scratch
        .owner
        .replacement
        .as_ref()
        .map(|replacement| replacement.local.identity.inode);
    let loss = loss.clone();
    blocking("freeing the names of moved films", move || {
        drop_parked_raw(
            directory.raw_fd(),
            folder.raw_fd(),
            &film,
            &retained,
            replacement,
            &loss,
        )
    })
    .await
}

fn drop_parked_raw(
    scratch: i32,
    folder: i32,
    film: &str,
    retained: &str,
    replacement: Option<u64>,
    loss: &CancellationToken,
) -> io::Result<()> {
    let parked = list(scratch)?;
    if listed(&parked, MOVE_RECORD).is_some() {
        return Ok(());
    }
    let library = list(folder)?;
    let in_library = |inode| -> io::Result<bool> {
        for name in [film, retained] {
            if listed(&library, name) == Some(inode)
                && look(folder, &c(name)?)?.is_some_and(|there| there.inode == inode)
            {
                return Ok(true);
            }
        }
        Ok(false)
    };
    for (name, inode) in parked.iter().filter(|(name, _)| name.starts_with(PARKED)) {
        let name = c(name)?;
        // Closed again before the name goes, or the client would only hide it.
        let Some(facts) = look(scratch, &name)? else {
            continue;
        };
        let has_another = facts.inode == *inode && facts.links >= 2 && in_library(*inode)?;
        let is_replaced = facts.inode == *inode
            && replacement == Some(*inode)
            && listed(&library, film).is_some_and(|there| there != *inode)
            && look(folder, &c(film)?)?.is_some_and(|there| there.inode != *inode);
        if loss.is_cancelled() {
            return Err(io::Error::other("the conversion lease was lost"));
        }
        if has_another || is_replaced {
            seam::step(scratch)?;
            unlink(scratch, &name)?;
        }
    }
    check(unsafe { libc::fsync(scratch) })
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
/// Only names that hold no original are deleted. With any other in it, the
/// directory and its manifest stay; the server refuses to remove a directory
/// that is not empty.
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
        let mut others = Vec::new();
        for (name, _) in list(scratch)? {
            if loss.is_cancelled() {
                return Err(io::Error::other("the conversion lease was lost"));
            }
            if DERIVED.contains(&name.as_str())
                || name == RENAME_PROBE_FILE
                || name.starts_with(&format!("{MOVE_RECORD}."))
            {
                unlink(scratch, &c(&name)?)?;
            } else if name == PRIVATE_DELETE_ANCHOR {
                check(unsafe { libc::unlinkat(scratch, c(&name)?.as_ptr(), libc::AT_REMOVEDIR) })?;
            } else if ![".", "..", SCRATCH_OWNER_FILE].contains(&name.as_str()) {
                others.push(name);
            }
        }
        if !others.is_empty() {
            return Err(io::Error::other(format!("it also holds {others:?}")));
        }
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
        let held = open(folder, outside)?.ok_or(io::ErrorKind::NotFound)?;
        let before = fresh(held.as_raw_fd())?;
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

#[cfg(not(any(test, feature = "test-support")))]
mod seam {
    use super::{io, CString};

    pub(super) fn allowed(_: i32) -> io::Result<bool> {
        Ok(cfg!(target_os = "linux"))
    }
    pub(super) fn step(_: i32) -> io::Result<()> {
        Ok(())
    }
    pub(super) fn look_up(directory: i32, name: &CString) -> io::Result<Option<(i32, &CString)>> {
        Ok(Some((directory, name)))
    }
    pub(super) fn listed(_: i32, _: &mut Vec<(String, u64)>) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(any(test, feature = "test-support"))]
use super::exclusive_rename_refusal::links as seam;
