//! One answer to all the questions that a step has about the names in one
//! directory. Over NFS that is one new listing, which changes the directory.
use super::*;

/// The names in a directory. Over NFS they are as they were when this was
/// made, so it must be made again after a change that a later answer depends
/// on. Elsewhere every answer is a lookup of its own.
pub(super) struct Names {
    directory: SecureDirectory,
    listed: Option<BTreeSet<String>>,
}

impl Names {
    pub(super) async fn of(directory: &SecureDirectory) -> Result<Self, String> {
        Ok(Self {
            directory: directory.clone(),
            listed: list(directory, false).await?,
        })
    }

    pub(super) async fn has(&self, name: &str) -> Result<bool, String> {
        match &self.listed {
            Some(listed) => Ok(listed.contains(name)),
            None => child_exists(&self.directory, name).await,
        }
    }

    /// Whether there is a file under this name, or under one that its deletion
    /// could give it.
    pub(super) async fn has_file(&self, name: &str) -> Result<bool, String> {
        Ok(self.has(name).await?
            || self.has(&delete_quarantine_name(name)).await?
            || self.has(&final_delete_quarantine_name(name)).await?
            || self.has_anchored(name, PrivateDeleteKind::File).await?)
    }

    /// The same for a directory.
    pub(super) async fn has_directory(&self, name: &str) -> Result<bool, String> {
        Ok(self.has(name).await?
            || self.has(&format!("{name}.removing")).await?
            || self
                .has_anchored(name, PrivateDeleteKind::Directory)
                .await?)
    }

    pub(super) async fn has_anchored(
        &self,
        name: &str,
        kind: PrivateDeleteKind,
    ) -> Result<bool, String> {
        if let Some(listed) = &self.listed {
            if !listed.contains(PRIVATE_DELETE_ANCHOR) {
                return Ok(false);
            }
        }
        private_delete_pending(&self.directory, name, kind).await
    }

    /// What is left of a conversion in the folder of its film: its working
    /// directory, or a name that the removal of that gave it. An empty folder
    /// that stands where the library is not mounted has nothing left either,
    /// so the film must be there.
    pub(super) async fn left_of(
        &self,
        paths: &ConversionPaths,
        film: &str,
    ) -> Result<Option<String>, String> {
        if !self.has(film).await? {
            return Err("the film is not in its folder".to_owned());
        }
        let read;
        let listed = match &self.listed {
            Some(listed) => Some(listed),
            None => {
                read = list(&self.directory, true).await?;
                read.as_ref()
            }
        };
        let is_left = |name: &&String| {
            let name = name.strip_prefix(".plurx-delete-").unwrap_or(name);
            name.strip_prefix(&paths.directory_name).is_some_and(|end| {
                end.is_empty() || (end.starts_with('.') && !end.starts_with(".probe"))
            })
        };
        if let Some(name) = listed.and_then(|listed| listed.iter().find(is_left)) {
            return Ok(Some(name.clone()));
        }
        if self.has_directory(&paths.directory_name).await?
            || self.has_directory(&paths.cleanup_name).await?
            || self.has_file(&paths.cleanup_state_name).await?
        {
            return Ok(Some(paths.cleanup_name.clone()));
        }
        Ok(None)
    }
}

/// The names in a directory if it is on NFS, or `anywhere`.
#[cfg(unix)]
async fn list(
    directory: &SecureDirectory,
    anywhere: bool,
) -> Result<Option<BTreeSet<String>>, String> {
    let directory = directory.clone();
    exclusive_rename::blocking("listing a directory", move || {
        let names = link_move::names(directory.raw_fd(), anywhere)?;
        Ok(names.map(|names| names.into_iter().collect()))
    })
    .await
}

#[cfg(not(unix))]
async fn list(
    _directory: &SecureDirectory,
    _anywhere: bool,
) -> Result<Option<BTreeSet<String>>, String> {
    Ok(None)
}
