//! What a conversion left on the disk whose row was deleted with its film's.
//!
//! Nobody goes on with it, so the film goes back to its path if that is empty,
//! and the rest is waste. The database knows only the names; the manifest in
//! the working directory says which film is which, by its content.
use super::*;
use plurx_core::scan::removed::{probe_removed, root_listable, RemovedProbe, RemovedUnreadable};

/// As the deletion recorded it.
pub struct LostConversion<'a> {
    pub file_id: i64,
    pub source_path: &'a Path,
    pub library_paths: &'a [PathBuf],
    /// Another conversion goes on that uses the same names.
    pub is_live: bool,
    /// Its recovery guard is recorded, and removes the working directory.
    pub has_guard: bool,
    /// What an earlier try of this process said of the original.
    pub away: Option<&'a AwayOriginal>,
}

/// An original that was read in full and is the film's. As long as the file is
/// as it was, the next try need not read it again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AwayOriginal {
    local: LocalMediaIdentity,
    content: MediaContentIdentity,
}

/// Why something is left to be done.
#[derive(Debug, PartialEq, Eq)]
pub struct NotSettled {
    pub why: String,
    /// The film is known and its path is empty: only its move failed.
    pub away: Option<AwayOriginal>,
}

impl From<String> for NotSettled {
    fn from(why: String) -> Self {
        Self { why, away: None }
    }
}

impl From<&str> for NotSettled {
    fn from(why: &str) -> Self {
        why.to_owned().into()
    }
}

/// Put the film back, if it is away from its path, and remove the working
/// directory. `Ok` if nothing is left to be done; an error says what is in the
/// way, and then nothing was deleted that could be an original. No film is
/// ever replaced.
pub async fn settle_lost_conversion(
    lost: &LostConversion<'_>,
    node_id: &str,
    loss: &CancellationToken,
) -> Result<(), NotSettled> {
    let file = MediaFile {
        id: lost.file_id,
        path: lost.source_path.to_owned(),
        ..Default::default()
    };
    let paths = ConversionPaths::for_file(&file)?;
    if folder_is_gone(&paths, lost).await? {
        return Ok(());
    }
    let folder = open_parent(&file.path, "media source").await?;
    if !Names::of(&folder).await?.has(&paths.directory_name).await? {
        if lost.is_live || lost.has_guard {
            return Ok(());
        }
        // Its removal may have been stopped half-way.
        let names = reconcile_cleanup_quarantine(&paths, &file, loss).await?;
        if names.has_directory(&paths.directory_name).await?
            || names.has_directory(&paths.cleanup_name).await?
        {
            return Err("its working directory is not removed yet".into());
        }
        return Ok(());
    }
    if lost.is_live {
        return Err("another conversion of the film goes on".into());
    }
    let mut scratch = match read_scratch_owner(&paths).await {
        Ok(scratch) => scratch,
        // The manifest goes last. This removes nothing that is not empty.
        Err(error) => {
            return tokio::fs::remove_dir(&paths.directory)
                .await
                .map_err(|_| error.into())
        }
    };
    adopt(&paths, &file, &mut scratch, loss).await?;
    #[cfg(unix)]
    link_move::settle_moves(&paths, &file, &scratch, loss).await?;
    let film = path_child_name(&file.path, "media source")?;
    if !child_exists(&folder, &film).await? {
        put_back(
            &paths,
            &mut scratch,
            &folder,
            &film,
            lost.away,
            node_id,
            loss,
        )
        .await?;
    }
    return_rehearsed_replacement(&paths, &mut scratch, &folder, None, node_id, loss).await?;
    #[cfg(unix)]
    link_move::drop_parked(&paths, &file, &scratch, false, loss).await?;
    let has_film = child_exists(&folder, &film).await?;
    if let Some(why) = orphan_may_hold_original(&paths, &scratch, &file.path, node_id, loss).await?
    {
        #[cfg(unix)]
        if link_move::was_deleted_by_its_user(&paths, &file, &scratch).await?
            && original_in_scratch(&paths, &scratch.directory)
                .await?
                .is_none()
        {
            tracing::info!(directory = %paths.directory.display(), "a film was deleted by its user after its library let go of it; one name of it is kept here");
            return Ok(link_move::drop_derived(&scratch.directory, loss).await?);
        }
        if !is_kept_beside(&paths, &scratch, &folder, node_id, loss).await? {
            let place = paths.directory.display();
            return Err(if has_film {
                format!(
                    "a film is at its path already, and {why}; its working directory is {place}"
                )
            } else {
                format!("the film is not at its path, and {why}; its working directory is {place}")
            }
            .into());
        }
    }
    if loss.is_cancelled() {
        return Err("the lease was lost before the working directory was removed".into());
    }
    if scratch.owner.staged != Some(false) || scratch.owner.discard_pending {
        scratch.owner.staged = Some(false);
        scratch.owner.discard_pending = false;
        write_scratch_owner(&scratch.directory, &scratch.owner).await?;
    }
    if lost.has_guard {
        return Ok(());
    }
    let removed = if has_film {
        remove_owned_scratch(&paths, &file, None, false, loss).await
    } else {
        Err("the film is not at its path".to_owned())
    };
    // Also where nothing can be renamed exclusively, and for a film that its
    // user deleted. It deletes only names that never are an original's.
    #[cfg(unix)]
    if removed.is_err() && path_entry_exists(&paths.directory).await? {
        return Ok(link_move::remove_scratch_in_place(&folder, &paths, &scratch, loss).await?);
    }
    Ok(removed?)
}

/// Whether the film's folder is gone from a library that is there. One that is
/// empty or cannot be read, or whose folder above it is, may only not be
/// mounted: then nothing is known.
async fn folder_is_gone(
    paths: &ConversionPaths,
    lost: &LostConversion<'_>,
) -> Result<bool, String> {
    let directory = paths.directory.clone();
    let root = lost
        .library_paths
        .iter()
        .filter(|root| lost.source_path.starts_with(root))
        .max_by_key(|root| root.components().count())
        .cloned();
    let why = |why: RemovedUnreadable| {
        let folder = why.root.display();
        if why.empty_root {
            format!("{folder} is empty, as if something were not mounted there")
        } else {
            format!("{folder} cannot be read: {}", why.error)
        }
    };
    tokio::task::spawn_blocking(move || {
        let folder = directory.parent().unwrap_or(&directory);
        let is_missing = |folder: &Path| {
            std::fs::symlink_metadata(folder)
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        };
        if !is_missing(folder) {
            return root_listable(folder).map(|()| false).map_err(why);
        }
        let root = root.ok_or_else(|| {
            format!(
                "{} is missing, and its library's folder is not known",
                folder.display()
            )
        })?;
        let above = folder
            .ancestors()
            .take_while(|above| above.starts_with(&root))
            .find(|above| !is_missing(above))
            .unwrap_or(&root);
        root_listable(above).map_err(why)?;
        root_listable(&root).map_err(why)?;
        let probe = probe_removed(&root, &directory).map_err(why)?;
        Ok(matches!(probe, RemovedProbe::Absent { .. }))
    })
    .await
    .map_err(|error| format!("looking for the film's folder: {error}"))?
}

/// The name of a working directory has the film's own and its row's id. If its
/// manifest says the same but has the film in another folder, the database was
/// restored with other paths since.
async fn adopt(
    paths: &ConversionPaths,
    file: &MediaFile,
    scratch: &mut OwnedScratch,
    loss: &CancellationToken,
) -> Result<(), String> {
    let owner = &mut scratch.owner;
    if owner.owns_file(file) {
        return Ok(());
    }
    if owner.version != SCRATCH_OWNER_VERSION
        || owner.file_id != file.id
        || Path::new(&owner.source_path).file_name() != file.path.file_name()
    {
        return Err(format!(
            "the working directory {} has another conversion's manifest",
            paths.directory.display()
        ));
    }
    if loss.is_cancelled() {
        return Err("the lease was lost before the manifest was changed".to_owned());
    }
    owner.source_path = file
        .path
        .to_str()
        .ok_or("source path is not valid UTF-8")?
        .to_owned();
    write_scratch_owner(&scratch.directory, &scratch.owner).await
}

/// The film that was converted, or that a rollback was to restore, if this
/// name leads to it.
async fn original_at(
    scratch: &OwnedScratch,
    directory: &SecureDirectory,
    name: &str,
    known: Option<&AwayOriginal>,
    node_id: &str,
    loss: &CancellationToken,
) -> Result<Option<BoundMedia>, String> {
    let owner = &scratch.owner;
    let restore = owner
        .rollback_restore
        .as_ref()
        .filter(|restore| restore.content != owner.source.content);
    for expected in std::iter::once(&owner.source).chain(restore) {
        let role = "original of a removed film";
        let mut expected = expected.clone();
        if let Some(known) = known.filter(|known| known.content == expected.content) {
            if child_identity(directory, name).await? == known.local {
                expected.rebaseline(node_id, known.local.clone());
            }
        }
        if let Some((original, _)) =
            bind_matching_content(None, directory, name, &expected, node_id, loss, role).await?
        {
            return Ok(Some(original));
        }
    }
    Ok(None)
}

/// The original could not be moved, but it is there and the path is empty. A
/// try can change when the file was last changed, but not its bytes.
async fn still_away(
    why: String,
    original: &BoundMedia,
    folder: &SecureDirectory,
    film: &str,
) -> NotSettled {
    let now = match original.file.metadata().await {
        Ok(now) => held_media_identity(&original.file, &now).await.ok(),
        Err(_) => None,
    };
    let away = now.filter(|now| original.local.same_inode_and_content_facts(now));
    let is_free = matches!(child_exists(folder, film).await, Ok(false));
    NotSettled {
        why,
        away: away.filter(|_| is_free).map(|local| AwayOriginal {
            local,
            content: original.content.clone(),
        }),
    }
}

/// Move the original to its empty path.
async fn put_back(
    paths: &ConversionPaths,
    scratch: &mut OwnedScratch,
    folder: &SecureDirectory,
    film: &str,
    known: Option<&AwayOriginal>,
    node_id: &str,
    loss: &CancellationToken,
) -> Result<(), NotSettled> {
    const STAGED: &str = "source.p7.original";
    let directory = scratch.directory.clone();
    let retained = path_child_name(&paths.retained_original, "retained original")?;
    // A rollback had taken the converted film from the path, but not yet
    // brought the original there. A move by links needs the working directory
    // at one end.
    if scratch.owner.rollback_reason.is_some()
        && !child_exists(&directory, STAGED).await?
        && child_exists(folder, &retained).await?
    {
        if let Some(original) =
            original_at(scratch, folder, &retained, known, node_id, loss).await?
        {
            if loss.is_cancelled() {
                return Err("the lease was lost before the original was moved".into());
            }
            scratch.owner.staged = Some(true);
            write_scratch_owner(&directory, &scratch.owner).await?;
            let staged = rename_expected_noreplace_between(
                folder,
                &retained,
                &original.local,
                &directory,
                STAGED,
                loss,
            )
            .await;
            let taken = "a staged original appeared beside the retained one";
            if let Err(why) = staged.and_then(|staged| staged.ok_or_else(|| taken.to_owned())) {
                return Err(still_away(why, &original, folder, film).await);
            }
        }
    }
    for name in [STAGED, DISCARD_PENDING_FILE] {
        if !child_exists(&directory, name).await? {
            continue;
        }
        let original = original_at(scratch, &directory, name, known, node_id, loss)
            .await?
            .ok_or_else(|| {
                format!(
                    "{} is not the film that was converted",
                    paths.directory.join(name).display()
                )
            })?;
        if loss.is_cancelled() {
            return Err("the lease was lost before the film was put back".into());
        }
        let back = rename_expected_noreplace_between(
            &directory,
            name,
            &original.local,
            folder,
            film,
            loss,
        )
        .await;
        let taken = "another film appeared at the path";
        let back = match back.and_then(|back| back.ok_or_else(|| taken.to_owned())) {
            Ok(back) => back,
            Err(why) => return Err(still_away(why, &original, folder, film).await),
        };
        tracing::warn!(path = %paths.directory.with_file_name(film).display(), "put a film back whose conversion was deleted with its row");
        let owner = &mut scratch.owner;
        for recorded in std::iter::once(&mut owner.source).chain(owner.rollback_restore.as_mut()) {
            if recorded.content == original.content {
                recorded.rebaseline(node_id, back.clone());
            }
        }
        owner.staged = Some(false);
        owner.discard_pending = false;
        return Ok(write_scratch_owner(&directory, &scratch.owner).await?);
    }
    Ok(())
}

/// Whether the original is in plain sight under its retained name, and nothing
/// that could be one is hidden.
async fn is_kept_beside(
    paths: &ConversionPaths,
    scratch: &OwnedScratch,
    folder: &SecureDirectory,
    node_id: &str,
    loss: &CancellationToken,
) -> Result<bool, String> {
    if original_in_scratch(paths, &scratch.directory)
        .await?
        .is_some()
    {
        return Ok(false);
    }
    #[cfg(unix)]
    if link_move::left_behind(paths, &scratch.directory)
        .await?
        .is_some()
    {
        return Ok(false);
    }
    let retained = path_child_name(&paths.retained_original, "retained original")?;
    Ok(child_exists(folder, &retained).await?
        && original_at(scratch, folder, &retained, None, node_id, loss)
            .await?
            .is_some())
}
