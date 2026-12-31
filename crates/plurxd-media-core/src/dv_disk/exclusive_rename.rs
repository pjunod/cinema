//! Whether a library's filesystem lets a publication move its films, and what
//! is done where it does not.
use super::*;

/// How long a refused publication waits before its move is tried out again.
const REFUSAL_REST_MS: i64 = 60 * 60 * 1000;

/// The replacement could not take the film's place, and the film went back.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub(super) struct PublicationRefusal {
    pub(super) reason: String,
    pub(super) at_ms: i64,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

#[cfg(unix)]
pub(super) async fn blocking<T: Send + 'static>(
    role: &'static str,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| format!("joining {role}: {error}"))?
        .map_err(|error| format!("{role}: {error}"))
}

#[cfg(unix)]
fn unlink_if_present(folder: i32, name: &CString, flags: i32) -> io::Result<()> {
    if unsafe { libc::unlinkat(folder, name.as_ptr(), flags) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.kind() {
        io::ErrorKind::NotFound => Ok(()),
        _ => Err(error),
    }
}

#[cfg(unix)]
fn open_at(folder: i32, name: &CString, flags: i32) -> io::Result<OwnedFd> {
    let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let raw = unsafe { libc::openat(folder, name.as_ptr(), flags, 0o600) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

/// The mounted filesystem a film is on, without writing to it. A filesystem
/// mounted below a library's folder has its own.
pub async fn film_filesystem(file: &MediaFile) -> Result<u64, String> {
    let folder = file.path.parent().ok_or("source has no parent directory")?;
    #[cfg(all(unix, any(test, feature = "test-support")))]
    if let Some(id) = exclusive_rename_refusal::separate_filesystem(folder) {
        return Ok(id);
    }
    let metadata = tokio::fs::metadata(folder)
        .await
        .map_err(|error| format!("checking the film's folder: {error}"))?;
    #[cfg(unix)]
    return Ok(std::os::unix::fs::MetadataExt::dev(&metadata));
    #[cfg(not(unix))]
    {
        let _ = metadata;
        Ok(0)
    }
}

/// How a film can get another name without ever replacing one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilmMoves {
    ByRename,
    /// By a link and a parked name; see [`link_move`]. The original is always
    /// kept then: its deletion relies on the exclusive rename.
    ByLinks,
    Refused,
}

/// Whether an operation failed because the filesystem does not have it.
#[cfg(unix)]
pub(super) fn is_refusal(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::Unsupported
        || matches!(
            error.raw_os_error(),
            Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP)
        )
}

/// How films move on this library's filesystem, which every step of a
/// publication needs. An empty file of our own
/// makes the film's way: from its folder into the working directory and back.
/// Before a conversion has one, an empty directory stands in for it. No film
/// is moved or read. The caller holds the file's lease.
#[cfg(unix)]
pub async fn how_films_move(
    file: &MediaFile,
    loss: &CancellationToken,
) -> Result<FilmMoves, String> {
    let paths = ConversionPaths::for_file(file)?;
    let folder = open_parent(&file.path, "media source").await?;
    let scratch = require_owned_scratch(&paths, file, None).await.ok();
    if loss.is_cancelled() {
        return Err("conversion lease was lost before asking for an exclusive rename".to_owned());
    }
    let film = path_child_name(&file.path, "media source")?;
    blocking("checking for exclusive renames", move || {
        let folder = folder.raw_fd();
        let outside = CString::new(format!("{}.probe", paths.directory_name))?;
        let stand_in = CString::new(format!("{}.probe-directory", paths.directory_name))?;
        let inside = CString::new(RENAME_PROBE_FILE)?;
        let opened;
        let directory = match &scratch {
            Some(scratch) => scratch.directory.raw_fd(),
            None => {
                if unsafe { libc::mkdirat(folder, stand_in.as_ptr(), 0o700) } != 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::AlreadyExists {
                        return Err(error);
                    }
                }
                opened = open_at(folder, &stand_in, libc::O_RDONLY | libc::O_DIRECTORY)?;
                opened.as_raw_fd()
            }
        };
        // A stop can have left the file at either end.
        unlink_if_present(directory, &inside, 0)?;
        let answer = open_at(folder, &outside, libc::O_WRONLY | libc::O_CREAT).and_then(|_| {
            let there = rename_noreplace_raw(folder, &outside, directory, &inside)?;
            let back = there && rename_noreplace_raw(directory, &inside, folder, &outside)?;
            back.then_some(())
                .ok_or_else(|| io::Error::other("another file has the name of the empty one"))
        });
        let answer = match answer {
            Err(error) if is_refusal(&error) => CString::new(film)
                .map_err(io::Error::from)
                .and_then(|film| {
                    Ok(link_move::applies(folder, &error)?
                        && link_move::probe(folder, &outside, directory, &inside, &film)?)
                })
                .map(|by_links| {
                    if by_links {
                        FilmMoves::ByLinks
                    } else {
                        FilmMoves::Refused
                    }
                }),
            answer => answer.map(|()| FilmMoves::ByRename),
        };
        unlink_if_present(directory, &inside, 0)?;
        unlink_if_present(folder, &outside, 0)?;
        if scratch.is_none() {
            unlink_if_present(folder, &stand_in, libc::AT_REMOVEDIR)?;
        }
        answer
    })
    .await
}

#[cfg(not(unix))]
pub async fn how_films_move(
    _file: &MediaFile,
    _loss: &CancellationToken,
) -> Result<FilmMoves, String> {
    Ok(FilmMoves::ByRename)
}

#[cfg(not(unix))]
pub async fn original_only_aside(_file: &MediaFile) -> Option<OriginalPlace> {
    None
}

#[cfg(not(unix))]
pub(super) async fn find_original_only_aside(_file: &MediaFile) -> Result<Option<PathBuf>, String> {
    Ok(None)
}

#[cfg(not(unix))]
pub(super) async fn original_last_seen(_file: &MediaFile) -> Result<Option<PathBuf>, String> {
    Ok(None)
}

#[cfg(not(unix))]
pub async fn finish_interrupted_move(
    _file: &MediaFile,
    _loss: &CancellationToken,
) -> Result<(), String> {
    Ok(())
}

/// How the name of a replacement ends while it is tried out beside the film.
pub(super) const REHEARSAL: &str = ".rehearsal";

fn rehearsal_name(paths: &ConversionPaths) -> String {
    format!("{}{REHEARSAL}", paths.directory_name)
}

/// Why an untouched conversion is not published again yet: an earlier attempt
/// had to put the film back. Before the film is moved again, the replacement
/// itself must make the refused move, to a hidden name beside the film, and
/// return. `None` when nothing speaks against publishing.
pub async fn publication_refusal(
    file: &MediaFile,
    node_id: &str,
    loss: &CancellationToken,
) -> Result<Option<String>, String> {
    let paths = ConversionPaths::for_file(file)?;
    let mut scratch = require_owned_scratch(&paths, file, None).await?;
    let Some(refusal) = scratch.owner.publication_refused.clone() else {
        return Ok(None);
    };
    // A clock that was set back does not prolong the wait.
    if (0..REFUSAL_REST_MS).contains(&(now_ms() - refusal.at_ms)) {
        return Ok(Some(refusal.reason));
    }
    let folder = open_parent(&file.path, "media source").await?;
    let name = rehearsal_name(&paths);
    let replacement = child_identity(&scratch.directory, "replacement.mkv").await?;
    if loss.is_cancelled() {
        return Err("conversion lease was lost before trying the refused move".to_owned());
    }
    match rename_expected_noreplace_between(
        &scratch.directory,
        "replacement.mkv",
        &replacement,
        &folder,
        &name,
        loss,
    )
    .await
    {
        Ok(Some(_)) => {}
        Ok(None) => return Err(format!("another file has the hidden name {name}")),
        Err(error) => {
            tracing::debug!(file_id = file.id, %error, "the refused Dolby Vision move is still refused");
            scratch.owner.publication_refused = Some(PublicationRefusal {
                reason: refusal.reason.clone(),
                at_ms: now_ms(),
            });
            write_scratch_owner(&scratch.directory, &scratch.owner).await?;
            return Ok(Some(refusal.reason));
        }
    }
    return_rehearsed_replacement(
        &paths,
        &mut scratch,
        &folder,
        Some(&replacement),
        node_id,
        loss,
    )
    .await?;
    scratch.owner.publication_refused = None;
    write_scratch_owner(&scratch.directory, &scratch.owner).await?;
    Ok(None)
}

/// Bring the replacement back from the hidden name of a rehearsal, also of one
/// that was stopped. `before` is its identity ahead of the rehearsal, if known.
pub(super) async fn return_rehearsed_replacement(
    paths: &ConversionPaths,
    scratch: &mut OwnedScratch,
    folder: &SecureDirectory,
    before: Option<&LocalMediaIdentity>,
    node_id: &str,
    loss: &CancellationToken,
) -> Result<(), String> {
    let name = rehearsal_name(paths);
    if !child_exists(folder, &name).await?
        || child_exists(&scratch.directory, "replacement.mkv").await?
    {
        return Ok(());
    }
    let rehearsed = child_identity(folder, &name).await?;
    if loss.is_cancelled() {
        return Err("conversion lease was lost before returning the replacement".to_owned());
    }
    let returned = rename_expected_noreplace_between(
        folder,
        &name,
        &rehearsed,
        &scratch.directory,
        "replacement.mkv",
        loss,
    )
    .await?
    .ok_or("another replacement appeared while the tried one was returned")?;
    // Without this the publication would read the whole film again.
    if let Some(recorded) = scratch.owner.replacement.as_mut() {
        if recorded.local.node_id == node_id && Some(&recorded.local.identity) == before {
            recorded.rebaseline(node_id, returned);
            write_scratch_owner(&scratch.directory, &scratch.owner).await?;
        }
    }
    Ok(())
}

/// The replacement did not reach the film's place. If the film was already
/// moved aside, remember the refusal, so that no later pass moves the film
/// again at once, and put it back now. Returns why the row is held.
pub(super) async fn undo_placement(
    file: &MediaFile,
    paths: &ConversionPaths,
    node_id: &str,
    error: String,
    loss: &CancellationToken,
) -> String {
    let undone = async {
        if loss.is_cancelled() {
            return Ok(None);
        }
        // Somebody's newer film may have been taken from the path; the old one
        // must not get it.
        finish_interrupted_move(file, loss).await?;
        let mut scratch = require_owned_scratch(paths, file, None).await?;
        if !original_is_only_staged(file, &scratch).await? {
            return Ok(None);
        }
        let reason = format!(
            "Finished, but not published: the replacement could not take the film's place, so the film was put back: {error}"
        );
        scratch.owner.publication_refused = Some(PublicationRefusal {
            reason: reason.clone(),
            at_ms: now_ms(),
        });
        let recorded = write_scratch_owner(&scratch.directory, &scratch.owner).await;
        // The film goes back even if that could not be recorded.
        return_unpublished_original(file, node_id, loss).await?;
        recorded?;
        Ok::<_, String>(Some(reason))
    };
    match undone.await {
        Ok(Some(reason)) => reason,
        Ok(None) => error,
        Err(undo) => format!("{error}; putting the film back: {undo}"),
    }
}

/// Free the large files of a conversion that has ended, where its working
/// directory cannot be removed: that too needs the exclusive rename. Nothing is
/// deleted while an original may be among them.
pub async fn drop_large_files(file: &MediaFile, loss: &CancellationToken) -> Result<(), String> {
    let paths = ConversionPaths::for_file(file)?;
    let scratch = require_owned_scratch(&paths, file, None).await?;
    #[cfg(unix)]
    link_move::drop_parked(&paths, file, &scratch, false, loss).await?;
    if let Some(why) = may_hold_original(&paths, file, &scratch).await? {
        return Err(format!("the working files are kept: {why}"));
    }
    let directory = scratch.directory;
    if loss.is_cancelled() {
        return Err("conversion lease was lost before freeing the working files".to_owned());
    }
    #[cfg(unix)]
    blocking("freeing the working files", move || {
        for name in link_move::DERIVED {
            unlink_if_present(directory.raw_fd(), &CString::new(name)?, 0)?;
        }
        Ok(())
    })
    .await?;
    #[cfg(not(unix))]
    drop(directory);
    Ok(())
}
