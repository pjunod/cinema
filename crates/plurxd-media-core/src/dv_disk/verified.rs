//! What may still be decided about a finished conversion before its
//! publication moves anything, and where its original is once it has.
use super::*;

/// The current F+ fit a conversion of an FEL film was made under.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct FitBasis {
    pub curve_digest: String,
    pub helper_identity: String,
}

/// A `verified` conversion as its manifest and scratch describe it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedConversion {
    /// Publication has moved nothing: the film is not staged and the
    /// replacement has not left the scratch.
    pub untouched: bool,
    pub keep_original: bool,
    /// Written by a build whose publication was shown to complete.
    pub publication_checked: bool,
    pub fit: Option<FitBasis>,
    /// The scratch holds the RPUs authored from an F+ fit. A conversion that
    /// applied none, or that an older build made before fits, leaves none.
    pub fitted_rpu: bool,
    /// When the replacement was last written, in Unix seconds.
    pub replacement_written: i64,
}

async fn describe(scratch: &OwnedScratch) -> Result<VerifiedConversion, String> {
    let owner = &scratch.owner;
    let replacement = owner
        .replacement
        .as_ref()
        .ok_or_else(|| "owned scratch has no verified replacement identity".to_owned())?;
    let keep_original = owner
        .keep_original
        .ok_or_else(|| "owned scratch has no persisted retention decision".to_owned())?;
    let mut untouched = !owner.discard_pending
        && owner.rollback_reason.is_none()
        && child_exists(&scratch.directory, "replacement.mkv").await?;
    for name in [
        "source.p7.original",
        DISCARD_PENDING_FILE,
        FAILED_PUBLISHED_FILE,
    ] {
        untouched = untouched && !logical_child_exists(&scratch.directory, name).await?;
    }
    Ok(VerifiedConversion {
        untouched,
        keep_original,
        publication_checked: owner.publication_checked,
        fit: owner.fit.clone(),
        fitted_rpu: child_exists(&scratch.directory, "RPU.fitted.bin").await?,
        replacement_written: replacement.local.identity.modified_seconds,
    })
}

/// Read the state of a `verified` conversion. This changes nothing.
pub async fn verified_conversion(file: &MediaFile) -> Result<VerifiedConversion, String> {
    let paths = ConversionPaths::for_file(file)?;
    describe(&require_owned_scratch(&paths, file, None).await?).await
}

/// Whether this library's filesystem refuses a rename that never replaces a
/// name, which every step of a publication needs. Asked with an empty file of
/// our own in the scratch, so the film and its replacement are neither moved
/// nor read. The caller holds the file's lease.
#[cfg(unix)]
pub async fn exclusive_rename_refused(
    file: &MediaFile,
    loss: &CancellationToken,
) -> Result<bool, String> {
    let paths = ConversionPaths::for_file(file)?;
    let directory = require_owned_scratch(&paths, file, None).await?.directory;
    if loss.is_cancelled() {
        return Err("conversion lease was lost before asking for an exclusive rename".to_owned());
    }
    tokio::task::spawn_blocking(move || {
        let folder = directory.raw_fd();
        let from = CString::new(RENAME_PROBE_FILE)?;
        let to = CString::new(RENAME_PROBE_MOVED_FILE)?;
        let remove = |name: &CString| {
            if unsafe { libc::unlinkat(folder, name.as_ptr(), 0) } == 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            match error.kind() {
                io::ErrorKind::NotFound => Ok(()),
                _ => Err(error),
            }
        };
        // A stop can have left either name.
        remove(&to)?;
        let raw = unsafe {
            libc::openat(
                folder,
                from.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        drop(unsafe { OwnedFd::from_raw_fd(raw) });
        let renamed = rename_noreplace_raw(folder, &from, folder, &to);
        remove(&from)?;
        remove(&to)?;
        match renamed {
            Ok(_) => Ok(false),
            Err(error)
                if error.kind() == io::ErrorKind::Unsupported
                    || matches!(
                        error.raw_os_error(),
                        Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP)
                    ) =>
            {
                Ok(true)
            }
            Err(error) => Err(error),
        }
    })
    .await
    .map_err(|error| format!("joining the exclusive-rename check: {error}"))?
    .map_err(|error: io::Error| format!("checking for exclusive renames: {error}"))
}

#[cfg(not(unix))]
pub async fn exclusive_rename_refused(
    _file: &MediaFile,
    _loss: &CancellationToken,
) -> Result<bool, String> {
    Ok(false)
}

/// Put a film back that a stopped publication had moved into the scratch
/// before any replacement took its place, so that the publication is decided
/// from the start. Whatever film that is goes back: a changed one is told by
/// the check that follows. `false` when there is none.
pub async fn return_unpublished_original(
    file: &MediaFile,
    node_id: &str,
    loss: &CancellationToken,
) -> Result<bool, String> {
    let paths = ConversionPaths::for_file(file)?;
    let mut scratch = require_owned_scratch(&paths, file, None).await?;
    let directory = scratch.directory.clone();
    let folder = open_parent(&file.path, "media source").await?;
    let film = path_child_name(&file.path, "media source")?;
    if scratch.owner.rollback_reason.is_some()
        || scratch.owner.discard_pending
        || !child_exists(&directory, "source.p7.original").await?
        || !child_exists(&directory, "replacement.mkv").await?
        || child_exists(&folder, &film).await?
    {
        return Ok(false);
    }
    let staged = child_identity(&directory, "source.p7.original").await?;
    if loss.is_cancelled() {
        return Err("conversion lease was lost before returning the staged film".to_owned());
    }
    let returned = rename_expected_noreplace_between(
        &directory,
        "source.p7.original",
        &staged,
        &folder,
        &film,
    )
    .await?
    .ok_or("another film appeared while the staged one was returned")?;
    let recorded = &scratch.owner.source.local;
    if recorded.node_id == node_id && recorded.identity == staged {
        scratch.owner.source.rebaseline(node_id, returned);
        write_scratch_owner(&directory, &scratch.owner).await?;
    }
    Ok(true)
}

/// What the catalogue must say about a film that a rollback put back.
pub struct RolledBackFilm {
    pub size: i64,
    pub mtime: i64,
    pub probe: ProbeResult,
}

/// Describe the restored film, or `None` when `described`, its catalogue row,
/// already does. The row describes the replacement if the rollback came after
/// the catalogue update.
pub async fn rolled_back_film(
    capacity: &dyn DvDiskCapacity,
    file: &MediaFile,
    described: &MediaFile,
    node_id: &str,
    loss: &CancellationToken,
) -> Result<Option<RolledBackFilm>, String> {
    let paths = ConversionPaths::for_file(file)?;
    let owner = require_owned_scratch(&paths, file, None).await?.owner;
    let restored = owner
        .rollback_restore
        .ok_or("the manifest names no restored film")?;
    let folder = open_parent(&file.path, "media source").await?;
    let name = path_child_name(&file.path, "media source")?;
    let (film, _) = bind_expected_content(
        None,
        &folder,
        &name,
        &restored,
        node_id,
        loss,
        "restored film",
    )
    .await?;
    let size = i64::try_from(film.content.size).map_err(|_| "film is too large".to_owned())?;
    let mtime = film.local.modified_seconds;
    if described.size == size
        && described.mtime == mtime
        && described.dolby_vision.profile != Some(8)
    {
        return Ok(None);
    }
    let probe = probe_bound(
        &film,
        &file.path,
        "restored film",
        loss,
        try_admit_probe(capacity).await,
    )
    .await?;
    if loss.is_cancelled() {
        return Err("conversion lease was lost while describing the restored film".to_owned());
    }
    Ok(Some(RolledBackFilm { size, mtime, probe }))
}

/// Why the film is no longer the one an untouched conversion was made from,
/// or `None` while it is. An error means that this could not be told now: only
/// a different object, size or content is an answer.
pub async fn verified_source_change(
    file: &MediaFile,
    node_id: &str,
    loss: &CancellationToken,
) -> Result<Option<String>, String> {
    let paths = ConversionPaths::for_file(file)?;
    let mut scratch = require_owned_scratch(&paths, file, None).await?;
    match crate::source_fence::open_source_fence_classified(file, None).await {
        Ok(_) => {}
        Err(crate::source_fence::SourceFenceError::Changed(reason)) => return Ok(Some(reason)),
        Err(crate::source_fence::SourceFenceError::Unreachable(reason)) => return Err(reason),
    }
    let parent = open_parent(&file.path, "media source").await?;
    let name = path_child_name(&file.path, "media source")?;
    let Some((source, rebound)) = bind_matching_content(
        None,
        &parent,
        &name,
        &scratch.owner.source,
        node_id,
        loss,
        "film before publication",
    )
    .await?
    else {
        return Ok(Some(
            "the film's bytes are not the ones that were converted".to_owned(),
        ));
    };
    if rebound {
        scratch.owner.source.rebaseline(node_id, source.local);
        write_scratch_owner(&scratch.directory, &scratch.owner).await?;
    }
    Ok(None)
}

/// Record that an untouched conversion keeps its original after all. There is
/// no way back: the reverse would delete a film on a decision nobody recorded.
pub async fn keep_verified_original(
    file: &MediaFile,
    loss: &CancellationToken,
) -> Result<(), String> {
    let paths = ConversionPaths::for_file(file)?;
    let mut scratch = require_owned_scratch(&paths, file, None).await?;
    if !describe(&scratch).await?.untouched {
        return Err("publication already moved the film; its recorded choice stands".to_owned());
    }
    if loss.is_cancelled() {
        return Err("conversion lease was lost before recording the kept original".to_owned());
    }
    scratch.owner.keep_original = Some(true);
    scratch.owner.recovery_guard_id = None;
    write_scratch_owner(&scratch.directory, &scratch.owner).await
}

/// Where the original of an unfinished publication is while it is not at the
/// film's own path.
pub async fn held_original(file: &MediaFile) -> Option<PathBuf> {
    let paths = ConversionPaths::for_file(file).ok()?;
    let scratch = require_owned_scratch(&paths, file, None).await.ok()?;
    for name in ["source.p7.original", DISCARD_PENDING_FILE] {
        for name in [
            name.to_owned(),
            delete_quarantine_name(name),
            final_delete_quarantine_name(name),
        ] {
            if child_exists(&scratch.directory, &name).await.ok()? {
                return Some(paths.directory.join(name));
            }
        }
        if logical_child_exists(&scratch.directory, name).await.ok()? {
            return Some(paths.directory.join(PRIVATE_DELETE_ANCHOR));
        }
    }
    (scratch.owner.keep_original == Some(true)
        && scratch.owner.rollback_reason.is_none()
        && !child_exists(&scratch.directory, "replacement.mkv")
            .await
            .ok()?
        && path_entry_exists(&paths.retained_original).await.ok()?)
    .then_some(paths.retained_original)
}

/// Undo the quarantine of an original whose deletion has not begun, so that a
/// rollback can restore it. Its bytes are checked before it moves. `false`
/// when there is none.
pub(super) async fn unquarantine_original(
    context: &mut PublicationContext,
    loss: &CancellationToken,
) -> Result<bool, String> {
    let directory = context.scratch.directory.clone();
    if !child_exists(&directory, DISCARD_PENDING_FILE).await? {
        return Ok(false);
    }
    let pending = context
        .bind_source(
            &directory,
            DISCARD_PENDING_FILE,
            loss,
            "quarantined original for rollback",
        )
        .await?;
    if loss.is_cancelled() {
        return Err("conversion lease was lost before restoring the quarantined original".into());
    }
    let staged = rename_expected_noreplace_between(
        &directory,
        DISCARD_PENDING_FILE,
        &pending.local,
        &directory,
        "source.p7.original",
    )
    .await?
    .ok_or("a staged original appeared beside the quarantined one")?;
    context.scratch.owner.discard_pending = false;
    context.rebaseline_source(staged).await?;
    Ok(true)
}
