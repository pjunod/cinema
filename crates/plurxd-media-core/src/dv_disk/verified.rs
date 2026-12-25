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
    let names = Names::of(&scratch.directory).await?;
    let mut untouched = !owner.discard_pending
        && owner.rollback_reason.is_none()
        && names.has("replacement.mkv").await?;
    for name in [
        "source.p7.original",
        DISCARD_PENDING_FILE,
        FAILED_PUBLISHED_FILE,
    ] {
        untouched = untouched && !names.has_file(name).await?;
    }
    Ok(VerifiedConversion {
        untouched,
        keep_original,
        publication_checked: owner.publication_checked,
        fit: owner.fit.clone(),
        fitted_rpu: names.has("RPU.fitted.bin").await?,
        replacement_written: replacement.local.identity.modified_seconds,
    })
}

/// Read the state of a `verified` conversion. No film and no record changes; on
/// NFS the working directory gets, and loses again, an empty file for each new
/// listing.
pub async fn verified_conversion(file: &MediaFile) -> Result<VerifiedConversion, String> {
    let paths = ConversionPaths::for_file(file)?;
    describe(&require_owned_scratch(&paths, file, None).await?).await
}

/// Whether the film is in the scratch with nothing in its place.
pub(super) async fn original_is_only_staged(
    file: &MediaFile,
    scratch: &OwnedScratch,
) -> Result<bool, String> {
    let folder = open_parent(&file.path, "media source").await?;
    let film = path_child_name(&file.path, "media source")?;
    Ok(scratch.owner.rollback_reason.is_none()
        && !scratch.owner.discard_pending
        && child_exists(&scratch.directory, "source.p7.original").await?
        && !child_exists(&folder, &film).await?)
}

/// Put a film back that a stopped publication had moved into the scratch
/// while nothing is in its place, so that the publication is decided from the
/// start. A replacement that was out on trial goes back first. Whatever film that is goes back: a changed one is told by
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
    return_rehearsed_replacement(&paths, &mut scratch, &folder, None, node_id, loss).await?;
    if !original_is_only_staged(file, &scratch).await? {
        // A stop just before the film moved leaves a record of it.
        if scratch.owner.staged == Some(true)
            && scratch.owner.rollback_reason.is_none()
            && original_in_scratch(&paths, &directory).await?.is_none()
            && child_exists(&folder, &film).await?
            && bind_recorded_source(&mut scratch, &folder, &film, node_id, loss).await?
        {
            scratch.owner.staged = Some(false);
            write_scratch_owner(&directory, &scratch.owner).await?;
        }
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
        loss,
    )
    .await?
    .ok_or("another film appeared while the staged one was returned")?;
    let recorded = &scratch.owner.source.local;
    if recorded.node_id == node_id && recorded.identity == staged {
        scratch.owner.source.rebaseline(node_id, returned);
    }
    scratch.owner.staged = Some(false);
    write_scratch_owner(&directory, &scratch.owner).await?;
    Ok(true)
}

/// Whether the film at its path is the one that was converted.
async fn bind_recorded_source(
    scratch: &mut OwnedScratch,
    folder: &SecureDirectory,
    film: &str,
    node_id: &str,
    loss: &CancellationToken,
) -> Result<bool, String> {
    let expected = scratch.owner.source.clone();
    let role = "film at its path";
    let Some((source, rebound)) =
        bind_matching_content(None, folder, film, &expected, node_id, loss, role).await?
    else {
        return Ok(false);
    };
    if rebound {
        scratch.owner.source.rebaseline(node_id, source.local);
        write_scratch_owner(&scratch.directory, &scratch.owner).await?;
    }
    Ok(true)
}

/// Whether the replacement disappeared before it was published, with the film
/// at its path: `returned` just now, or by an earlier pass that then stopped.
pub async fn replacement_is_lost(
    file: &MediaFile,
    node_id: &str,
    returned: bool,
    loss: &CancellationToken,
) -> Result<bool, String> {
    let paths = ConversionPaths::for_file(file)?;
    let mut scratch = require_owned_scratch(&paths, file, None).await?;
    if scratch.owner.rollback_reason.is_some()
        || scratch.owner.discard_pending
        || child_exists(&scratch.directory, "replacement.mkv").await?
        || original_in_scratch(&paths, &scratch.directory)
            .await?
            .is_some()
    {
        return Ok(false);
    }
    let folder = open_parent(&file.path, "media source").await?;
    let film = path_child_name(&file.path, "media source")?;
    Ok(child_exists(&folder, &film).await?
        && (returned || bind_recorded_source(&mut scratch, &folder, &film, node_id, loss).await?))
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

/// Why a recorded rollback can never be carried out: the film's path holds
/// neither the film to restore nor the replacement to take away, so somebody
/// put another one there. An error means that this could not be told now.
pub async fn replaced_after_rollback(
    file: &MediaFile,
    node_id: &str,
    loss: &CancellationToken,
) -> Result<Option<String>, String> {
    let paths = ConversionPaths::for_file(file)?;
    let mut scratch = require_owned_scratch(&paths, file, None).await?;
    let (Some(rolled_back), Some(restore), Some(replacement)) = (
        scratch.owner.rollback_reason.clone(),
        scratch.owner.rollback_restore.clone(),
        scratch.owner.replacement.clone(),
    ) else {
        return Ok(None);
    };
    let folder = open_parent(&file.path, "media source").await?;
    let name = path_child_name(&file.path, "media source")?;
    if !child_exists(&folder, &name).await? {
        return Ok(None);
    }
    for (mut expected, is_restore) in [(restore, true), (replacement, false)] {
        let role = "film after a rollback";
        let Some((film, rebound)) =
            bind_matching_content(None, &folder, &name, &expected, node_id, loss, role).await?
        else {
            continue;
        };
        if rebound {
            // The rollback that follows need not read the whole film again.
            expected.rebaseline(node_id, film.local);
            if is_restore {
                scratch.owner.rollback_restore = Some(expected);
            } else {
                scratch.owner.replacement = Some(expected);
            }
            write_scratch_owner(&scratch.directory, &scratch.owner).await?;
        }
        return Ok(None);
    }
    let mut reason =
        format!("{rolled_back}. The film was replaced since, and the new one is left as it is");
    if scratch.owner.keep_original == Some(true)
        && path_entry_exists(&paths.retained_original).await?
    {
        let retained = paths.retained_original.display();
        reason = format!("{reason}, as is {retained}");
    }
    Ok(Some(reason))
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

/// The original inside a scratch, under any name its deletion could give it.
pub(super) async fn original_in_scratch(
    paths: &ConversionPaths,
    directory: &SecureDirectory,
) -> Result<Option<PathBuf>, String> {
    let names = Names::of(directory).await?;
    for name in ["source.p7.original", DISCARD_PENDING_FILE] {
        for name in [
            name.to_owned(),
            delete_quarantine_name(name),
            final_delete_quarantine_name(name),
        ] {
            if names.has(&name).await? {
                return Ok(Some(paths.directory.join(name)));
            }
        }
        if names.has_file(name).await? {
            return Ok(Some(paths.directory.join(PRIVATE_DELETE_ANCHOR)));
        }
    }
    Ok(None)
}

async fn original_seen_or_recorded(
    paths: &ConversionPaths,
    scratch: &OwnedScratch,
) -> Result<Option<String>, String> {
    if let Some(original) = original_in_scratch(paths, &scratch.directory).await? {
        return Ok(Some(format!("the original is at {}", original.display())));
    }
    #[cfg(unix)]
    if let Some(why) = link_move::left_behind(paths, &scratch.directory).await? {
        return Ok(Some(why));
    }
    let owner = &scratch.owner;
    // An older manifest does not say whether its rollback was completed.
    let staged = owner.staged.unwrap_or(owner.rollback_reason.is_some());
    Ok((staged || owner.discard_pending)
        .then(|| "by its record the original may still be here".to_owned()))
}

/// Why nothing of a scratch whose row is gone may be deleted, if so. Its row
/// can go at any moment, also while the film is staged: removing a library
/// asks nothing. A film missing from its path says nothing here, as it is
/// normally why the row went. An original found at that path settles what an
/// interrupted staging or an older rollback left open.
pub(super) async fn orphan_may_hold_original(
    paths: &ConversionPaths,
    scratch: &OwnedScratch,
    source: &Path,
    node_id: &str,
    loss: &CancellationToken,
) -> Result<Option<String>, String> {
    let Some(why) = original_seen_or_recorded(paths, scratch).await? else {
        return Ok(None);
    };
    if original_in_scratch(paths, &scratch.directory)
        .await?
        .is_some()
    {
        return Ok(Some(why));
    }
    #[cfg(unix)]
    if link_move::left_behind(paths, &scratch.directory)
        .await?
        .is_some()
    {
        return Ok(Some(why));
    }
    let folder = open_parent(source, "media source").await?;
    let film = path_child_name(source, "media source")?;
    if !child_exists(&folder, &film).await? {
        return Ok(Some(why));
    }
    let owner = &scratch.owner;
    let original = owner.rollback_restore.as_ref().unwrap_or(&owner.source);
    let role = "film of an orphaned scratch";
    let found = bind_matching_content(None, &folder, &film, original, node_id, loss, role).await?;
    Ok(found.is_none().then_some(why))
}

/// Why nothing of a scratch may be deleted, if so. What is seen in it is not
/// enough: the manifest may say more, and a film that is not at its path may
/// be anywhere.
pub(super) async fn may_hold_original(
    paths: &ConversionPaths,
    file: &MediaFile,
    scratch: &OwnedScratch,
) -> Result<Option<String>, String> {
    if let Some(why) = original_seen_or_recorded(paths, scratch).await? {
        return Ok(Some(why));
    }
    let folder = open_parent(&file.path, "media source").await?;
    let film = path_child_name(&file.path, "media source")?;
    Ok((!child_exists(&folder, &film).await?).then(|| "the film is not at its path".to_owned()))
}

/// Where an original is, for the row and the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OriginalPlace {
    pub path: PathBuf,
    /// Not so if the folder could not be asked now; the path is then from what
    /// this node knew of it before.
    pub is_certain: bool,
}

impl std::fmt::Display for OriginalPlace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = self.path.display();
        if self.is_certain {
            write!(f, "The original is at {path}")
        } else {
            write!(
                f,
                "The original was last seen at {path}, but this could not be checked now"
            )
        }
    }
}

impl OriginalPlace {
    pub(super) async fn told(
        file: &MediaFile,
        found: Result<Option<PathBuf>, String>,
    ) -> Option<Self> {
        Self::known(file, found).await.ok().flatten()
    }

    /// An error if no place is known and that is not certain either.
    async fn known(
        file: &MediaFile,
        found: Result<Option<PathBuf>, String>,
    ) -> Result<Option<Self>, String> {
        let error = match found {
            Ok(path) => {
                return Ok(path.map(|path| Self {
                    path,
                    is_certain: true,
                }))
            }
            Err(error) => error,
        };
        tracing::debug!(file_id = file.id, %error, "looking for a held original");
        match original_last_seen(file).await {
            Ok(Some(path)) => Ok(Some(Self {
                path,
                is_certain: false,
            })),
            Ok(None) | Err(_) => Err(error),
        }
    }
}

/// Where the original of an unfinished publication is while it is not at the
/// film's own path. `Ok(None)` only if it is certain that it is nowhere else;
/// an error if that could not be asked and no earlier place is known.
pub async fn held_original(file: &MediaFile) -> Result<Option<OriginalPlace>, String> {
    OriginalPlace::known(file, find_held_original(file).await).await
}

pub(super) async fn find_held_original(file: &MediaFile) -> Result<Option<PathBuf>, String> {
    let paths = ConversionPaths::for_file(file)?;
    let scratch = require_owned_scratch(&paths, file, None).await?;
    if let Some(original) = original_in_scratch(&paths, &scratch.directory).await? {
        return Ok(Some(original));
    }
    let is_retained = scratch.owner.keep_original == Some(true)
        && scratch.owner.rollback_reason.is_none()
        && !child_exists(&scratch.directory, "replacement.mkv").await?
        && path_entry_exists(&paths.retained_original).await?;
    if is_retained {
        return Ok(Some(paths.retained_original));
    }
    find_original_only_aside(file).await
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
        loss,
    )
    .await?
    .ok_or("a staged original appeared beside the quarantined one")?;
    context.scratch.owner.discard_pending = false;
    context.scratch.owner.staged = Some(true);
    context.rebaseline_source(staged).await?;
    Ok(true)
}
