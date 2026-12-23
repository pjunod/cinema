//! The playback-cache namespace for chapter thumbnails and failed attempts.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{CacheCandidate, CacheOwner, PlaybackCacheBudget};

/// Chapter thumbnails live under the runtime cache, outside the served
/// artwork tree and its orphan sweep.
pub fn cache_root(runtime_cache: &Path) -> PathBuf {
    runtime_cache.join("chapter-thumbs")
}

/// Include the node's chapter-thumbnail files in shared playback eviction.
pub fn register_playback_cache(budget: &PlaybackCacheBudget, runtime_root: &Path) {
    budget.register(Arc::new(ThumbnailCache {
        root: cache_root(runtime_root),
    }));
}

struct ThumbnailCache {
    root: PathBuf,
}

#[async_trait::async_trait]
impl CacheOwner for ThumbnailCache {
    async fn candidates(&self) -> io::Result<Vec<CacheCandidate>> {
        let mut titles = match tokio::fs::read_dir(&self.root).await {
            Ok(titles) => titles,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut candidates = Vec::new();
        while let Some(title) = titles.next_entry().await? {
            if !tokio::fs::symlink_metadata(title.path()).await?.is_dir() {
                continue;
            }
            let mut entries = tokio::fs::read_dir(title.path()).await?;
            while let Some(entry) = entries.next_entry().await? {
                let metadata = tokio::fs::symlink_metadata(entry.path()).await?;
                if !metadata.is_file() {
                    continue;
                }
                candidates.push(CacheCandidate {
                    path: entry.path(),
                    last_used: metadata.accessed().or_else(|_| metadata.modified())?,
                });
            }
        }
        Ok(candidates)
    }

    async fn evict(&self, candidate: &CacheCandidate) -> io::Result<bool> {
        if candidate.path.parent().and_then(Path::parent) != Some(self.root.as_path()) {
            return Ok(false);
        }
        match tokio::fs::remove_file(&candidate.path).await {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}
