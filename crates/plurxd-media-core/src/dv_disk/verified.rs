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
        replacement_written: replacement.local.identity.modified_seconds,
    })
}

/// Read the state of a `verified` conversion. This changes nothing.
pub async fn verified_conversion(file: &MediaFile) -> Result<VerifiedConversion, String> {
    let paths = ConversionPaths::for_file(file)?;
    describe(&require_owned_scratch(&paths, file, None).await?).await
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
