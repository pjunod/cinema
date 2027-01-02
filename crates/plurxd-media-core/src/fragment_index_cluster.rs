//! Content-addressed fragment-index blobs, source attestation, and peer hydration.

use std::collections::HashMap;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::time::Duration;

use plurx_core::domain::MediaFile;
use plurx_core::segplan::FragmentIndex;
use plurx_core::store::{
    cluster_fragment_index_blob_sha256, decode_cluster_fragment_index_blob,
    ClusterFragmentIndexArtifact, ClusterFragmentIndexLocation, FragmentIndexSourceObservation,
    Store, MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES,
};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use futures_util::StreamExt;

use plurxd_base::store_result;
use plurxd_cluster::cluster::{
    calls::{race_holders, PeerAuthMode, PeerTransport},
    Directory, Purpose,
};
use plurxd_cluster::source_attestation::{
    attestation_read_bytes, full_source_digest, sampled_source_digest, source_digest,
    FullDigestKey, HASH_CHUNK,
};
#[cfg(test)]
use plurxd_cluster::source_attestation::{
    checkpointed_offset_for_test, sampled_extents, SAMPLE_EXTENTS, SAMPLE_WHOLE_FILE_LIMIT,
};
pub use plurxd_cluster::source_attestation::{
    output_transform_identity, pipeline_digest, CheckpointLease,
    HDR10PLUS_GENERATED_TRANSFORM_REVISION,
};

#[cfg(unix)]
use crate::source_fence::object_version;
#[cfg(target_os = "linux")]
pub(crate) use crate::source_fence::open_source_playback_fence_with_queue_deadline;
#[cfg(windows)]
use crate::source_fence::windows_object_version;
#[cfg(test)]
use crate::source_fence::{describe_object_version_drift, ATTESTATION_REGIME};
pub use crate::source_fence::{
    local_object_version, open_source_fence, open_source_playback_fence, unix_ms, SourceFence,
    SourceHandle,
};
#[cfg(all(test, unix))]
use crate::source_fence::{
    open_source_fence_classified, LegacyOpenAfterMetadata, OpenFaultForTest, PlaybackOpenAfterOpen,
    LEGACY_OPEN_AFTER_METADATA, PLAYBACK_OPEN_AFTER_OPEN,
};
pub(crate) use crate::source_fence::{
    open_source_playback_fence_classified, SourceFenceError, FULL_COPY_PREFIX,
};
use crate::source_fence::{scanner_identity_matches, stat_object_version};

pub const PEER_PATH_PREFIX: &str = "/internal/media/fragment-index/";
const PEER_DEADLINE: Duration = plurx_core::cluster::timing::holders::FRAGMENT_INDEX_PEER_DEADLINE;
/// How far a whole-file digest reads between checkpoints a later attempt may
/// resume from. At the ~105 MB/s a NAS mount gives, that is under a second of
/// rereading after a preemption.
#[cfg(not(test))]
const FULL_DIGEST_CHECKPOINT_BYTES: u64 = 64 * 1024 * 1024;
#[cfg(test)]
const FULL_DIGEST_CHECKPOINT_BYTES: u64 = 4 * 1024 * 1024;

pub struct AttestedSource {
    pub handle: std::fs::File,
    pub observation: FragmentIndexSourceObservation,
}

/// Close the worker's final parent descriptor before publishing a settlement.
/// Child and pipe joins have already completed; returned evidence is data only.
pub(crate) fn close_source_before_settlement(source: SourceFence, record: impl FnOnce(bool)) {
    #[cfg(all(test, unix))]
    let fd = {
        use std::os::fd::AsRawFd;
        source.handle.as_raw_fd()
    };
    drop(source);
    #[cfg(all(test, unix))]
    let closed = unsafe { libc::fcntl(fd, libc::F_GETFD) } == -1;
    #[cfg(not(all(test, unix)))]
    let closed = true;
    record(closed);
}

/// The awaitable source checks for a fence that may not be held, so
/// `Option` call sites read like the `is_some_and`/`is_none_or` they replace
/// while still awaiting [`SourceFence::unchanged`] on the media pool.
pub(crate) trait HeldSource {
    /// Held, and still the attested object.
    async fn held_unchanged(self) -> bool;
    /// Not held, or no longer the attested object.
    async fn missing_or_changed(self) -> bool;
    /// Held, and no longer the attested object.
    async fn held_and_changed(self) -> bool;
    /// Held, unchanged, and attested at exactly `version`.
    async fn held_unchanged_as(self, version: &str) -> bool;
    /// What moved under a held fence; `None` when nothing did or none is held.
    async fn held_drift(self) -> Option<String>;
}

impl HeldSource for Option<&SourceFence> {
    async fn held_unchanged(self) -> bool {
        match self {
            Some(source) => source.unchanged().await,
            None => false,
        }
    }

    async fn missing_or_changed(self) -> bool {
        !self.held_unchanged().await
    }

    async fn held_and_changed(self) -> bool {
        match self {
            Some(source) => !source.unchanged().await,
            None => false,
        }
    }

    async fn held_unchanged_as(self, version: &str) -> bool {
        match self {
            Some(source) => source.object_version() == version && source.unchanged().await,
            None => false,
        }
    }

    async fn held_drift(self) -> Option<String> {
        match self {
            Some(source) => source.drift().await,
            None => None,
        }
    }
}

pub fn register_playback_cache(
    budget: &std::sync::Arc<crate::playback_cache::PlaybackCacheBudget>,
    runtime_root: &Path,
    store: std::sync::Arc<dyn Store>,
    node: String,
) {
    budget.register(std::sync::Arc::new(FragmentCacheOwner {
        root: cache_root(runtime_root),
        store,
        node,
    }));
}

struct FragmentCacheOwner {
    root: PathBuf,
    store: std::sync::Arc<dyn Store>,
    node: String,
}

#[async_trait::async_trait]
impl crate::playback_cache::CacheOwner for FragmentCacheOwner {
    async fn candidates(&self) -> std::io::Result<Vec<crate::playback_cache::CacheCandidate>> {
        let mut prefixes = match tokio::fs::read_dir(&self.root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        // A copy built for another node is never read here, so it is always
        // among the oldest. The last one is not offered until that node has
        // it. An unreadable Store must not fail a writer waiting for room: a
        // repair can rebuild a copy, so every index is offered then.
        let owed = self
            .store
            .owed_cluster_fragment_index_copies(&self.node, unix_ms())
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "cannot tell which fragment indexes are still owed");
                Vec::new()
            })
            .into_iter()
            .collect::<std::collections::HashSet<_>>();
        let mut candidates = Vec::new();
        while let Some(prefix) = prefixes.next_entry().await? {
            let metadata = tokio::fs::symlink_metadata(prefix.path()).await?;
            if !metadata.is_dir() {
                continue;
            }
            let mut files = tokio::fs::read_dir(prefix.path()).await?;
            while let Some(file) = files.next_entry().await? {
                let metadata = tokio::fs::symlink_metadata(file.path()).await?;
                if !metadata.is_file() {
                    continue;
                }
                let name = file.file_name();
                let name = name.to_string_lossy();
                let index = name.strip_suffix(".idx").filter(|key| valid_digest(key));
                let is_index = index.is_some();
                if index.is_some_and(|key| owed.contains(key)) {
                    continue;
                }
                let stale_temporary = name.ends_with(".tmp")
                    && metadata.modified()?.elapsed().unwrap_or_default()
                        >= Duration::from_secs(60 * 60);
                if !is_index && !stale_temporary {
                    continue;
                }
                candidates.push(crate::playback_cache::CacheCandidate {
                    path: file.path(),
                    last_used: metadata.accessed().or_else(|_| metadata.modified())?,
                });
            }
        }
        Ok(candidates)
    }

    async fn evict(
        &self,
        candidate: &crate::playback_cache::CacheCandidate,
    ) -> std::io::Result<bool> {
        if candidate.path.parent().and_then(Path::parent) != Some(self.root.as_path()) {
            return Ok(false);
        }
        let Some(name) = candidate.path.file_name().and_then(|name| name.to_str()) else {
            return Ok(false);
        };
        let key = name.strip_suffix(".idx").filter(|key| valid_digest(key));
        if key.is_none() && !name.ends_with(".tmp") {
            return Ok(false);
        }
        match tokio::fs::remove_file(&candidate.path).await {
            Ok(()) => {
                if let Some(key) = key {
                    // The global artifact remains valid on other holders;
                    // only this node's disposable local copy is retired.
                    self.store
                        .forget_cluster_fragment_index_location(key, &self.node)
                        .await
                        .map_err(std::io::Error::other)?;
                }
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

/// Keeps the common playback pin alive for a streamed peer response.
pub struct PinnedFragmentBlob {
    file: tokio::fs::File,
    _pin: Option<crate::playback_cache::CachePin>,
}

impl tokio::io::AsyncRead for PinnedFragmentBlob {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.file).poll_read(context, buffer)
    }
}
impl tokio::io::AsyncSeek for PinnedFragmentBlob {
    fn start_seek(mut self: std::pin::Pin<&mut Self>, position: SeekFrom) -> std::io::Result<()> {
        std::pin::Pin::new(&mut self.file).start_seek(position)
    }
    fn poll_complete(
        mut self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<u64>> {
        std::pin::Pin::new(&mut self.file).poll_complete(context)
    }
}

pub fn cache_root(cache_dir: &Path) -> PathBuf {
    cache_dir.join("fragment-index-v2")
}

pub fn cache_path(root: &Path, cache_key: &str) -> Option<PathBuf> {
    valid_digest(cache_key).then(|| root.join(&cache_key[..2]).join(format!("{cache_key}.idx")))
}

pub async fn remove_local_blob(root: &Path, cache_key: &str) -> bool {
    let Some(path) = cache_path(root, cache_key) else {
        return false;
    };
    let Ok(_eviction) = crate::playback_cache::begin_eviction(&path) else {
        return false;
    };
    match tokio::fs::remove_file(path).await {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            tracing::warn!(cache_key, %error, "removing retired fragment-index blob");
            false
        }
    }
}

/// Reconcile one cursor-bounded cache-prefix page with the authoritative
/// catalog. The returned cursor advances through all 256 digest prefixes and
/// within a busy prefix, so valid entries at the head cannot permanently hide
/// later orphans. Any catalog read failure aborts the sweep and preserves the
/// current candidate.
pub async fn sweep_local_orphans(
    store: &dyn Store,
    root: &Path,
    cursor: Option<&str>,
    limit: usize,
) -> Result<(usize, String), String> {
    const STAGING_GRACE: Duration = Duration::from_secs(60 * 60);

    let (prefix, after) = cursor
        .and_then(|cursor| cursor.split_once('/'))
        .and_then(|(prefix, after)| {
            u8::from_str_radix(prefix, 16)
                .ok()
                .map(|prefix| (prefix, after))
        })
        .unwrap_or((0, ""));
    let directory = root.join(format!("{prefix:02x}"));
    let mut files = match tokio::fs::read_dir(&directory).await {
        Ok(files) => files,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((0, format!("{:02x}/", prefix.wrapping_add(1))));
        }
        Err(error) => return Err(format!("list {}: {error}", directory.display())),
    };
    let mut candidates = Vec::new();
    while let Some(file) = files
        .next_entry()
        .await
        .map_err(|error| format!("walk {}: {error}", directory.display()))?
    {
        if !file
            .file_type()
            .await
            .map_err(|error| error.to_string())?
            .is_file()
        {
            continue;
        }
        let Some(name) = file.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let is_index = name.strip_suffix(".idx").is_some_and(valid_digest);
        if name.as_str() > after && (is_index || name.ends_with(".tmp")) {
            candidates.push((name, file.path()));
        }
    }
    candidates.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    let page_len = limit.max(1).min(candidates.len());
    let exhausted = page_len == candidates.len();
    let mut removed = 0_usize;
    let mut last = after.to_owned();
    for (name, path) in candidates.into_iter().take(page_len) {
        last = name.clone();
        let Ok(_eviction) = crate::playback_cache::begin_eviction(&path) else {
            continue;
        };
        if let Some(cache_key) = name.strip_suffix(".idx") {
            if store
                .cluster_fragment_index_artifact(cache_key)
                .await
                .map_err(|error| error.to_string())?
                .is_none()
                && match tokio::fs::remove_file(&path).await {
                    Ok(()) => true,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                    Err(error) => {
                        return Err(format!("remove {}: {error}", path.display()));
                    }
                }
            {
                removed += 1;
            }
        } else if name.ends_with(".tmp") {
            let stale = tokio::fs::metadata(&path)
                .await
                .ok()
                .and_then(|metadata| metadata.modified().ok())
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age >= STAGING_GRACE);
            if stale {
                match tokio::fs::remove_file(&path).await {
                    Ok(()) => removed += 1,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(format!("remove {}: {error}", path.display())),
                }
            }
        }
    }
    let next = if exhausted {
        format!("{:02x}/", prefix.wrapping_add(1))
    } else {
        format!("{prefix:02x}/{last}")
    };
    Ok((removed, next))
}

/// Open and cryptographically verify the exact descriptor that will be
/// streamed to a peer. Cache publication uses rename, so seeking this handle
/// back to zero keeps the response bound to the inode that was attested even
/// if another generation is installed at the pathname concurrently.
pub async fn open_verified_local_blob(
    root: &Path,
    artifact: &ClusterFragmentIndexArtifact,
) -> Result<Option<PinnedFragmentBlob>, String> {
    let Some(path) = cache_path(root, &artifact.cache_key) else {
        return Err("invalid fragment-index cache key".to_owned());
    };
    open_verified_blob_at(&path, artifact.bytes, &artifact.blob_sha256).await
}

/// The descriptor verification shared by every content-addressed index blob:
/// the exact catalogued size and SHA-256, read through the handle returned.
pub async fn open_verified_blob_at(
    path: &Path,
    bytes: i64,
    blob_sha256: &str,
) -> Result<Option<PinnedFragmentBlob>, String> {
    let pin = crate::playback_cache::pin(path).map_err(|error| error.to_string())?;
    let mut file = match plurx_core::fs_secure::open_read_nofollow(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("open {}: {error}", path.display())),
    };
    let expected = u64::try_from(bytes)
        .ok()
        .filter(|bytes| *bytes <= MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES as u64)
        .ok_or_else(|| "fragment-index catalog has an invalid blob size".to_owned())?;
    let metadata = file
        .metadata()
        .await
        .map_err(|error| format!("fstat {}: {error}", path.display()))?;
    if metadata.len() != expected {
        return Err(format!(
            "fragment-index blob size is {}, expected {expected}",
            metadata.len()
        ));
    }
    let mut digest = Sha256::new();
    let mut seen = 0_u64;
    let mut buffer = vec![0_u8; HASH_CHUNK];
    loop {
        plurx_core::process::bounded::check_cancellation().map_err(|error| error.to_string())?;
        let remaining = expected.saturating_add(1).saturating_sub(seen);
        if remaining == 0 {
            return Err("fragment-index blob grew beyond its manifest".into());
        }
        let limit = remaining.min(buffer.len() as u64) as usize;
        let read = file
            .read(&mut buffer[..limit])
            .await
            .map_err(|error| format!("verify {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        seen = seen.saturating_add(read as u64);
        digest.update(&buffer[..read]);
    }
    if seen != expected || !hex::encode(digest.finalize()).eq_ignore_ascii_case(blob_sha256) {
        return Err("fragment-index blob checksum or size mismatch".to_owned());
    }
    file.seek(SeekFrom::Start(0))
        .await
        .map_err(|error| format!("rewind {}: {error}", path.display()))?;
    Ok(Some(PinnedFragmentBlob { file, _pin: pin }))
}

pub(crate) async fn read_local_blob(
    root: &Path,
    artifact: &ClusterFragmentIndexArtifact,
) -> Result<Option<Vec<u8>>, String> {
    let Some(path) = cache_path(root, &artifact.cache_key) else {
        return Err("invalid fragment-index cache key".to_owned());
    };
    let _pin = crate::playback_cache::pin(&path).map_err(|error| error.to_string())?;
    let metadata = match tokio::fs::metadata(&path).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("stat {}: {error}", path.display())),
    };
    let expected = usize::try_from(artifact.bytes)
        .ok()
        .filter(|bytes| *bytes <= MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES)
        .ok_or_else(|| "fragment-index catalog has an invalid blob size".to_owned())?;
    if metadata.len() != expected as u64 {
        return Err(format!(
            "fragment-index blob size is {}, expected {expected}",
            metadata.len()
        ));
    }
    let blob = tokio::fs::read(&path)
        .await
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    validate_blob(&blob, artifact)?;
    Ok(Some(blob))
}

pub async fn install_local_blob(
    root: &Path,
    artifact: &ClusterFragmentIndexArtifact,
    blob: &[u8],
) -> Result<(), String> {
    validate_blob(blob, artifact)?;
    let Some(path) = cache_path(root, &artifact.cache_key) else {
        return Err("invalid fragment-index cache key".to_owned());
    };
    let parent = path
        .parent()
        .ok_or_else(|| "fragment-index cache path has no parent".to_owned())?;
    if let Ok(Some(existing)) = read_local_blob(root, artifact).await {
        if existing == blob {
            return Ok(());
        }
    }
    let reservation = crate::playback_cache::reserve(parent, blob.len() as u64)
        .await
        .map_err(|error| format!("fragment-index disk budget: {error}"))?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|error| format!("create {}: {error}", parent.display()))?;
    let staging = parent.join(format!(
        ".{}.{}.tmp",
        artifact.cache_key,
        uuid::Uuid::new_v4()
    ));
    let mut options = tokio::fs::OpenOptions::new();
    options.create_new(true).write(true);
    let mut file = options
        .open(&staging)
        .await
        .map_err(|error| format!("create {}: {error}", staging.display()))?;
    use tokio::io::AsyncWriteExt;
    if let Err(error) = file.write_all(blob).await {
        let _ = tokio::fs::remove_file(&staging).await;
        return Err(format!("write {}: {error}", staging.display()));
    }
    if let Err(error) = file.sync_all().await {
        let _ = tokio::fs::remove_file(&staging).await;
        return Err(format!("sync {}: {error}", staging.display()));
    }
    drop(file);
    if tokio::fs::rename(&staging, &path).await.is_err() {
        if read_local_blob(root, artifact).await?.is_some() {
            let _ = tokio::fs::remove_file(&staging).await;
            return Ok(());
        }
        let _ = tokio::fs::remove_file(&path).await;
        tokio::fs::rename(&staging, &path)
            .await
            .map_err(|error| format!("publish {}: {error}", path.display()))?;
    }
    if let Some(reservation) = reservation {
        reservation.commit(blob.len() as u64);
    }
    Ok(())
}

fn validate_blob(blob: &[u8], artifact: &ClusterFragmentIndexArtifact) -> Result<(), String> {
    if blob.len() > MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES
        || blob.len() != usize::try_from(artifact.bytes).unwrap_or(usize::MAX)
        || !cluster_fragment_index_blob_sha256(blob).eq_ignore_ascii_case(&artifact.blob_sha256)
    {
        return Err("fragment-index blob checksum or size mismatch".to_owned());
    }
    decode_cluster_fragment_index_blob(blob, &artifact.source_sha256, &artifact.pipeline_sha256)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

pub(crate) fn decode_artifact(
    blob: &[u8],
    artifact: &ClusterFragmentIndexArtifact,
) -> Result<FragmentIndex, String> {
    validate_blob(blob, artifact)?;
    decode_cluster_fragment_index_blob(blob, &artifact.source_sha256, &artifact.pipeline_sha256)
        .map_err(|error| error.to_string())
}

/// Prove that the file on this node's disk is the one the queue asked about,
/// and give the caller an open handle to it.
///
/// What this attests is *identity*: `object_version` — device, inode, size,
/// mtime and ctime to the nanosecond — is taken before the read and checked
/// again after it, and the scanner's own size and mtime are checked against
/// both. What the digest adds on top of that is change detection for a
/// rewrite that somehow preserved all of it, which is why it does not need to
/// cover every byte: it samples 64 megabyte-wide extents (the whole file
/// below 64 MiB), at a fixed cost regardless of how large the file is.
pub async fn attest_source(
    node_id: &str,
    file: &MediaFile,
    memo: Option<&FragmentIndexSourceObservation>,
    progress: &(dyn Fn(u64) + Sync),
) -> Result<AttestedSource, String> {
    attest_source_mode(node_id, file, memo, progress, false, None).await
}

/// Copy proofs may cross nodes only after every byte is attested. Keep this
/// regime separate from subtitle/sample observations and their memo keys.
#[cfg(test)]
pub(crate) async fn attest_copy_source(
    node_id: &str,
    file: &MediaFile,
    memo: Option<&FragmentIndexSourceObservation>,
    progress: &(dyn Fn(u64) + Sync),
) -> Result<AttestedSource, String> {
    attest_source_mode(node_id, file, memo, progress, is_hevc(file), None).await
}

/// Production whole-file attestation retains restart-safe continuation input
/// on durable node storage and references it under the current job fence.
pub async fn attest_copy_source_persistent(
    node_id: &str,
    file: &MediaFile,
    memo: Option<&FragmentIndexSourceObservation>,
    progress: &(dyn Fn(u64) + Sync),
    checkpoint_root: Option<&Path>,
    lease: &dyn CheckpointLease,
) -> Result<AttestedSource, String> {
    let Some(checkpoint_root) = checkpoint_root else {
        return attest_source_mode(node_id, file, memo, progress, is_hevc(file), None).await;
    };
    if !is_hevc(file) {
        return attest_source_mode(node_id, file, memo, progress, false, None).await;
    }
    let persistence = source_digest::CheckpointStorage::open(
        checkpoint_root,
        source_digest::CheckpointOwner::Job(lease),
    )
    .await?;
    attest_source_mode(node_id, file, memo, progress, true, Some(&persistence)).await
}

/// Analysis preparation precedes common fragment-job creation and therefore
/// retains its continuation reference under the existing analysis lease.
pub async fn attest_analysis_copy_source_persistent(
    node_id: &str,
    file: &MediaFile,
    memo: Option<&FragmentIndexSourceObservation>,
    progress: &(dyn Fn(u64) + Sync),
    checkpoint_root: Option<&Path>,
    store: &dyn Store,
    request: &plurx_core::store::AnalysisRequest,
) -> Result<AttestedSource, String> {
    let Some(checkpoint_root) = checkpoint_root else {
        return attest_source_mode(node_id, file, memo, progress, is_hevc(file), None).await;
    };
    if !is_hevc(file) {
        return attest_source_mode(node_id, file, memo, progress, false, None).await;
    }
    let persistence = source_digest::CheckpointStorage::open(
        checkpoint_root,
        source_digest::CheckpointOwner::Analysis { store, request },
    )
    .await?;
    attest_source_mode(node_id, file, memo, progress, true, Some(&persistence)).await
}

/// The v3 canonical index uses complete-byte attestation for every codec.
/// Reuse the existing resumable full-v1 regime; this is not a sampled digest.
pub(crate) async fn attest_coordination_source_full_persistent(
    node_id: &str,
    file: &MediaFile,
    progress: &(dyn Fn(u64) + Sync),
    checkpoint_root: Option<&Path>,
    store: &dyn Store,
    request: &plurx_core::store::AnalysisRequest,
) -> Result<AttestedSource, String> {
    let persistence = match checkpoint_root {
        Some(root) => Some(
            source_digest::CheckpointStorage::open(
                root,
                source_digest::CheckpointOwner::Analysis { store, request },
            )
            .await?,
        ),
        None => None,
    };
    attest_source_mode(node_id, file, None, progress, true, persistence.as_ref()).await
}

fn is_hevc(file: &MediaFile) -> bool {
    matches!(file.video_codec.as_deref(), Some("hevc" | "h265"))
}

/// The object-version spelling a full-file (not sampled) v2 receipt is stored
/// under; the v3 publication accepts exactly these receipts too.
pub(crate) fn full_copy_object_version(version: &str) -> String {
    format!("{FULL_COPY_PREFIX}{version}")
}

/// The cluster receipt for this observed object. HEVC requires the full-file
/// version; other codecs also accept sampled v2 receipts.
pub fn copy_object_version(file: &MediaFile, version: String) -> String {
    if is_hevc(file) {
        full_copy_object_version(&version)
    } else {
        version
    }
}

pub async fn inspect_copy_source(file: &MediaFile) -> Result<String, String> {
    Ok(copy_object_version(file, inspect_source(file).await?))
}

pub fn copy_attestation_read_bytes(file: &MediaFile) -> u64 {
    let size = file.size.max(0) as u64;
    if is_hevc(file) {
        size
    } else {
        attestation_read_bytes(size)
    }
}

async fn attest_source_mode(
    node_id: &str,
    file: &MediaFile,
    memo: Option<&FragmentIndexSourceObservation>,
    progress: &(dyn Fn(u64) + Sync),
    full: bool,
    persistence: Option<&source_digest::CheckpointStorage<'_>>,
) -> Result<AttestedSource, String> {
    #[cfg(unix)]
    let mut source = tokio::fs::File::open(&file.path)
        .await
        .map_err(|error| format!("opening {}: {error}", file.path.display()))?;
    #[cfg(windows)]
    let source_handle = {
        let path = file.path.clone();
        tokio::task::spawn_blocking(move || {
            plurx_core::fs_secure::open_read_nofollow_blocking(&path)
        })
        .await
        .map_err(|error| format!("opening source task failed: {error}"))?
        .map_err(|error| format!("opening {}: {error}", file.path.display()))?
    };
    #[cfg(windows)]
    let mut source = tokio::fs::File::from_std(
        source_handle
            .try_clone()
            .map_err(|error| format!("cloning held source {}: {error}", file.path.display()))?,
    );
    let before = source
        .metadata()
        .await
        .map_err(|error| format!("fstat {}: {error}", file.path.display()))?;
    scanner_identity_matches(&before, file)?;
    #[cfg(unix)]
    let version = object_version(&before)?;
    #[cfg(windows)]
    let version = windows_object_version(&source_handle)?;
    let version = if full {
        format!("{FULL_COPY_PREFIX}{version}")
    } else {
        version
    };
    let source_sha256 = if let Some(memo) = memo.filter(|memo| {
        memo.node_id == node_id
            && memo.file_id == file.id
            && memo.object_version == version
            && memo.source_size == file.size
            && memo.source_mtime == file.mtime
            && valid_digest(&memo.source_sha256)
    }) {
        memo.source_sha256.clone()
    } else {
        let digest = if full {
            let key = FullDigestKey {
                node_id: node_id.to_owned(),
                file_id: file.id,
                object_version: version.clone(),
                size: before.len(),
            };
            full_source_digest(
                &mut source,
                &key,
                progress,
                persistence,
                FULL_DIGEST_CHECKPOINT_BYTES,
            )
            .await?
        } else {
            sampled_source_digest(&mut source, before.len(), &file.path, progress).await?
        };
        let after = source
            .metadata()
            .await
            .map_err(|error| format!("re-fstat {}: {error}", file.path.display()))?;
        scanner_identity_matches(&after, file)?;
        #[cfg(unix)]
        let after_version = object_version(&after)?;
        #[cfg(windows)]
        let after_version = windows_object_version(&source_handle)?;
        if after_version != local_object_version(&version) {
            return Err("source changed while its digest was read".to_owned());
        }
        digest
    };
    source
        .seek(SeekFrom::Start(0))
        .await
        .map_err(|error| format!("rewinding {}: {error}", file.path.display()))?;
    Ok(AttestedSource {
        #[cfg(unix)]
        handle: source.into_std().await,
        #[cfg(windows)]
        handle: source_handle,
        observation: FragmentIndexSourceObservation {
            node_id: node_id.to_owned(),
            file_id: file.id,
            object_version: version,
            source_size: file.size,
            source_mtime: file.mtime,
            source_sha256,
            observed_at_ms: unix_ms(),
        },
    })
}

pub async fn inspect_source(file: &MediaFile) -> Result<String, String> {
    #[cfg(unix)]
    {
        let metadata = tokio::fs::metadata(&file.path)
            .await
            .map_err(|error| format!("stat {}: {error}", file.path.display()))?;
        scanner_identity_matches(&metadata, file)?;
        object_version(&metadata)
    }
    #[cfg(windows)]
    {
        let path = file.path.clone();
        let source = tokio::task::spawn_blocking(move || {
            plurx_core::fs_secure::open_read_nofollow_blocking(&path)
        })
        .await
        .map_err(|error| format!("opening source task failed: {error}"))?
        .map_err(|error| format!("opening {}: {error}", file.path.display()))?;
        let metadata = source
            .metadata()
            .map_err(|error| format!("stating {}: {error}", file.path.display()))?;
        scanner_identity_matches(&metadata, file)?;
        windows_object_version(&source)
    }
}

pub fn source_still_matches(
    source: &std::fs::File,
    observation: &FragmentIndexSourceObservation,
) -> Result<bool, String> {
    let metadata = source
        .metadata()
        .map_err(|error| format!("re-fstat attested source: {error}"))?;
    #[cfg(unix)]
    let version = object_version(&metadata)?;
    #[cfg(windows)]
    let version = windows_object_version(source)?;
    Ok(metadata.len() == observation.source_size.max(0) as u64
        && version == local_object_version(&observation.object_version))
}

/// What [`inspect_copy_source`] would answer, from a stat the caller already
/// holds — item detail's bounded availability observation — so the detail
/// page never stats a source mount a second time, outside that deadline.
/// `None` when the stat no longer matches the scanner's size/mtime identity
/// (the same refusal `inspect_source` makes), or where an object is named by
/// an open handle rather than a stat (Windows).
pub fn copy_object_version_from_stat(
    file: &MediaFile,
    stat: &crate::availability::SourceStat,
) -> Option<String> {
    if stat.len != file.size.max(0) as u64 || stat.modified_secs != file.mtime {
        return None;
    }
    let version = stat_object_version(stat.object.as_ref()?);
    Some(copy_object_version(file, version))
}

pub use plurxd_media::subtitle_source_storage::source_stamp;

pub(crate) async fn hydrate(
    store: &dyn Store,
    calls: Option<&PeerTransport>,
    directory: Option<&Directory>,
    node_id: &str,
    root: &Path,
    artifact: &ClusterFragmentIndexArtifact,
) -> Result<Option<FragmentIndex>, String> {
    hydrate_inner(store, calls, directory, node_id, root, artifact, true).await
}

pub async fn hydrate_for_job(
    store: &dyn Store,
    calls: Option<&PeerTransport>,
    directory: Option<&Directory>,
    node_id: &str,
    root: &Path,
    artifact: &ClusterFragmentIndexArtifact,
) -> Result<Option<FragmentIndex>, String> {
    hydrate_inner(store, calls, directory, node_id, root, artifact, false).await
}

async fn hydrate_inner(
    store: &dyn Store,
    calls: Option<&PeerTransport>,
    directory: Option<&Directory>,
    node_id: &str,
    root: &Path,
    artifact: &ClusterFragmentIndexArtifact,
    publish: bool,
) -> Result<Option<FragmentIndex>, String> {
    let publication_path = cache_path(root, &artifact.cache_key)
        .ok_or_else(|| "invalid fragment-index cache key".to_owned())?;
    let _publication_pin = crate::playback_cache::pin(&publication_path)
        .map_err(|error| format!("fragment-index publication is busy: {error}"))?;
    match read_local_blob(root, artifact).await {
        Ok(Some(blob)) => {
            let index = decode_artifact(&blob, artifact)?;
            if publish {
                publish_location(store, node_id, artifact).await?;
            }
            return Ok(Some(index));
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(
                cache_key = artifact.cache_key,
                %error,
                "discarding a corrupt local fragment-index blob"
            );
            if let Some(path) = cache_path(root, &artifact.cache_key) {
                let _ = tokio::fs::remove_file(path).await;
            }
            // Best-effort: deleting the corrupt blob already prevents reuse;
            // reconciliation can retire the stale catalogue location.
            store_result::observe(
                store_result::Operation::ForgetCorruptLocalIndex,
                store_result::Discard::BestEffort,
                store
                    .forget_cluster_fragment_index_location(&artifact.cache_key, node_id)
                    .await,
            );
        }
    }
    let (Some(calls), Some(directory)) = (calls, directory) else {
        return Ok(None);
    };
    let peers = directory
        .peers(Purpose::MediaWorkers)
        .await
        .map_err(|error| format!("listing fragment-index peers: {error}"))?
        .reachable()
        .filter(|peer| peer.node_id != node_id)
        .filter_map(|peer| {
            peer.http_base
                .clone()
                .map(|base| (peer.node_id.clone(), (base, peer.reachable)))
        })
        .collect::<HashMap<_, _>>();
    let mut locations = store
        .cluster_fragment_index_locations(&artifact.cache_key)
        .await
        .map_err(|error| error.to_string())?;
    let transport = calls;
    let path = format!("{PEER_PATH_PREFIX}{}", artifact.cache_key);
    locations.sort_by_cached_key(|location| {
        peers.get(&location.node_id).map_or(1, |(base, _)| {
            transport.preference(&location.node_id, base, PEER_DEADLINE)
        })
    });
    let holders = locations.len();
    let reachable = locations
        .iter()
        .filter(|location| peers.contains_key(&location.node_id))
        .count();
    let deadline = tokio::time::Instant::now() + PEER_DEADLINE;
    let requests = locations.into_iter().filter_map(|location| {
        let (base, _) = peers.get(&location.node_id)?;
        let path = &path;
        Some(async move {
            let response = transport
                .request(
                    &location.node_id,
                    base,
                    reqwest::Method::GET,
                    path,
                    Vec::new(),
                    deadline,
                    MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES,
                    PeerAuthMode::ExactRequest,
                )
                .await;
            let response = match response {
                Ok(response) => response,
                Err(error) => {
                    tracing::info!(
                        cache_key = artifact.cache_key,
                        holder = location.node_id,
                        ?error,
                        "fragment-index holder did not answer"
                    );
                    return None;
                }
            };
            if !response.status.is_success() {
                tracing::info!(
                    cache_key = artifact.cache_key,
                    holder = location.node_id,
                    status = response.status.as_u16(),
                    "fragment-index holder refused its copy"
                );
            }
            let forget = if response.status == reqwest::StatusCode::NOT_FOUND {
                Some(store_result::Operation::ForgetMissingPeerIndex)
            } else if response.status.is_success()
                && validate_blob(&response.body, artifact).is_err()
            {
                Some(store_result::Operation::ForgetCorruptPeerIndex)
            } else {
                None
            };
            if let Some(operation) = forget {
                // Cleanup belongs to this candidate's future: a slow Store
                // cannot hold up a different, already valid holder.
                store_result::observe(
                    operation,
                    store_result::Discard::BestEffort,
                    store
                        .forget_cluster_fragment_index_location(
                            &artifact.cache_key,
                            &location.node_id,
                        )
                        .await,
                );
                return None;
            }
            response.status.is_success().then_some(response.body)
        })
    });
    let responses = race_holders(requests, deadline);
    futures_util::pin_mut!(responses);
    while let Some(candidate) = responses.next().await {
        let Some(body) = candidate else { continue };
        install_local_blob(root, artifact, &body).await?;
        if publish {
            publish_location(store, node_id, artifact).await?;
        }
        return decode_artifact(&body, artifact).map(Some);
    }
    tracing::info!(
        cache_key = artifact.cache_key,
        holders,
        reachable,
        "no holder supplied this fragment index"
    );
    Ok(None)
}

pub(crate) async fn publish_location(
    store: &dyn Store,
    node_id: &str,
    artifact: &ClusterFragmentIndexArtifact,
) -> Result<(), String> {
    let now = unix_ms();
    store
        .put_cluster_fragment_index_location(&ClusterFragmentIndexLocation {
            cache_key: artifact.cache_key.clone(),
            node_id: node_id.to_owned(),
            bytes: artifact.bytes,
            verified_at_ms: now,
            last_seen_at_ms: now,
        })
        .await
        .map_err(|error| error.to_string())
}

pub(crate) fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
pub(crate) mod tests {
    #[cfg(unix)]
    mod legacy_opener;
    #[cfg(unix)]
    mod timed_opener;

    /// An awaited source check runs on the bounded media pool, not on the
    /// runtime worker that awaits it (A-0A22BF6A).
    ///
    /// Every media slot held is the state a hung mount leaves the pool in:
    /// each slot's thread parked in the kernel. An awaited `unchanged()` must
    /// then queue behind the bound and run only once a slot comes back. Run
    /// in place it would hold another thread outside the bound instead, so
    /// the in-place check completing at the same moment is what shows this
    /// test can tell the two paths apart.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_awaited_source_check_queues_on_the_media_bound() {
        use std::time::Duration;
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("source.mkv");
        std::fs::write(&path, b"source bytes").expect("source");
        let fence = std::sync::Arc::new(
            super::SourceFence::clone_current_held(&std::fs::File::open(&path).expect("open"))
                .expect("fence"),
        );

        let held = plurx_core::media_io::hold_every_slot().await;
        let awaited = tokio::spawn({
            let fence = std::sync::Arc::clone(&fence);
            async move { fence.unchanged().await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            plurx_core::media_io::observation().1 >= 1,
            "the awaited check never reached the media semaphore"
        );
        assert!(
            !awaited.is_finished(),
            "the awaited check ran without a media slot"
        );
        assert!(
            fence.unchanged_in_place(),
            "the in-place check runs outside the bound"
        );

        drop(held);
        let unchanged = tokio::time::timeout(Duration::from_secs(5), awaited)
            .await
            .expect("the check runs once a slot is free")
            .expect("check task");
        assert!(unchanged, "an untouched source is unchanged");
    }
    /// The refusal has to say which component moved, because the three things
    /// it covers need opposite responses and the sentence in front of it —
    /// "source changed" — is only true for one of them.
    ///
    /// A `ctime` that moves alone is the case worth naming: the bytes, the
    /// size and the modification time are all still exactly what was attested,
    /// and what actually happened is that a name was added to or removed from
    /// the inode. Reported as "source changed" that sends an operator looking
    /// for whatever is rewriting a file nothing is writing to.
    #[test]
    fn a_refusal_names_the_component_that_moved() {
        let before = "s1:66:1234:5000:1700:0:1700:0";

        let relinked = "s1:66:1234:5000:1700:0:1900:5";
        assert_eq!(
            super::describe_object_version_drift(before, relinked),
            "ctime 1700 -> 1900, ctime_nsec 0 -> 5",
            "only the inode metadata moved, and only that is reported"
        );

        let rewritten = "s1:66:1234:6000:1900:0:1900:0";
        assert_eq!(
            super::describe_object_version_drift(before, rewritten),
            "size 5000 -> 6000, mtime 1700 -> 1900, ctime 1700 -> 1900",
            "a source that really was rewritten reads as one"
        );

        let replaced = "s1:66:9999:5000:1700:0:1700:0";
        assert_eq!(
            super::describe_object_version_drift(before, replaced),
            "ino 1234 -> 9999",
            "a different file under the same name is an inode change, not a write"
        );

        let regime = "s2:66:1234:5000:1700:0:1700:0";
        assert_eq!(
            super::describe_object_version_drift(before, regime),
            "regime s1 -> s2",
            "an attestation-layout migration is not a source change either"
        );

        // A shape change would otherwise index the wrong field names onto the
        // wrong values, which is worse than saying nothing.
        assert_eq!(
            super::describe_object_version_drift(before, "s1:66:1234"),
            "source identity is a different shape: s1:66:1234:5000:1700:0:1700:0 became s1:66:1234",
        );
    }

    use super::*;

    #[test]
    fn cache_path_accepts_only_a_digest() {
        let root = Path::new("/cache");
        let key = "a".repeat(64);
        assert_eq!(
            cache_path(root, &key),
            Some(root.join("aa").join(format!("{key}.idx")))
        );
        assert!(cache_path(root, "../escape").is_none());
    }

    #[tokio::test]
    async fn cache_pressure_keeps_the_last_copy_another_node_is_owed() {
        use crate::playback_cache::{CacheCandidate, CacheOwner};
        use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary};
        use plurx_core::store::background_jobs::{
            ClaimJob, ClaimOutcome, EnqueueJob, JobKind, JobPayload, JobRequest, PublishFragmentJob,
        };
        let store: std::sync::Arc<dyn Store> =
            std::sync::Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let library = store
            .create_library(&NewLibrary {
                name: "Films".into(),
                kind: LibraryKind::Movies,
                paths: vec!["/films".into()],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Owed".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let file_id = store
            .upsert_file(item, "/films/owed.mkv", 10_000, 1, &Default::default())
            .await
            .expect("file");
        let (source, pipeline) = ("a".repeat(64), "b".repeat(64));
        let owed =
            plurx_core::store::cluster_fragment_index_key(file_id, 10_000, 1, &source, &pipeline)
                .expect("key");
        let now = super::unix_ms();
        let job_id = uuid::Uuid::new_v4().to_string();
        store
            .enqueue_job(EnqueueJob {
                id: job_id.clone(),
                payload: JobPayload::FragmentIndexBuild {
                    file_id,
                    source_generation: owed.clone(),
                    source_size: 10_000,
                    source_mtime: 1,
                    source_sha256: source.clone(),
                    cache_key: owed.clone(),
                    pipeline_digest: pipeline.clone(),
                },
                dedupe_key: format!("fragment:{owed}"),
                priority: 2,
                not_before_ms: now,
                now_ms: now,
                request: JobRequest {
                    scope: "user:1".into(),
                    request_id: "owed".into(),
                    request_digest: "c".repeat(64),
                    consumer_kind: "analysis".into(),
                    consumer_ref: "owed".into(),
                    target_node_id: Some("receiver".into()),
                    deadline_ms: None,
                    retain_identity: true,
                },
            })
            .await
            .expect("enqueue");
        let ClaimOutcome::Claimed { job } = store
            .claim_job(ClaimJob {
                job_id,
                expected_revision: 0,
                node_id: "builder".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::FragmentIndexBuild,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            })
            .await
            .expect("claim")
        else {
            panic!("build not claimed")
        };
        let artifact = plurx_core::store::ClusterFragmentIndexArtifact {
            cache_key: owed.clone(),
            file_id,
            source_size: 10_000,
            source_mtime: 1,
            source_sha256: source,
            pipeline_sha256: pipeline,
            blob_sha256: "d".repeat(64),
            bytes: 4,
            built_by_node_id: "builder".into(),
            built_at_ms: now,
        };
        store
            .publish_fragment_job(PublishFragmentJob {
                token: job.token.expect("token"),
                artifact: artifact.clone(),
                now_ms: now,
            })
            .await
            .expect("publish");

        let cache = tempfile::tempdir().expect("cache");
        let root = super::cache_root(cache.path());
        let owner = super::FragmentCacheOwner {
            root: root.clone(),
            store: std::sync::Arc::clone(&store),
            node: "builder".into(),
        };
        let blob = |key: &str| CacheCandidate {
            path: cache_path(&root, key).expect("path"),
            last_used: std::time::SystemTime::now(),
        };
        let unowed = "e".repeat(64);
        for key in [&owed, &unowed] {
            let path = blob(key).path;
            std::fs::create_dir_all(path.parent().expect("prefix")).expect("prefix");
            std::fs::write(path, b"blob").expect("blob");
        }

        let offered = || async {
            let mut paths = owner
                .candidates()
                .await
                .expect("candidates")
                .into_iter()
                .map(|candidate| candidate.path)
                .collect::<Vec<_>>();
            paths.sort();
            paths
        };
        assert_eq!(offered().await, [blob(&unowed).path]);

        // Once the receiver holds it, this copy is disposable again.
        super::publish_location(store.as_ref(), "receiver", &artifact)
            .await
            .expect("delivered");
        assert_eq!(offered().await.len(), 2);
        assert!(owner.evict(&blob(&owed)).await.expect("delivered copy"));
        assert!(!blob(&owed).path.exists());
    }

    #[tokio::test]
    async fn orphan_sweep_cursor_advances_past_a_full_head_page() {
        let store = plurx_core::store::SqliteStore::open_in_memory().expect("store");
        let cache = tempfile::tempdir().expect("cache");
        let root = cache.path();
        let prefix = root.join("00");
        tokio::fs::create_dir_all(&prefix)
            .await
            .expect("prefix directory");
        for sequence in 0_u64..257 {
            let key = format!("00{sequence:062x}");
            tokio::fs::write(prefix.join(format!("{key}.idx")), b"orphan")
                .await
                .expect("orphan");
        }

        let (first_removed, cursor) = sweep_local_orphans(&store, root, None, 256)
            .await
            .expect("first page");
        assert_eq!(first_removed, 256);
        assert!(cursor.starts_with("00/"));
        let (second_removed, cursor) = sweep_local_orphans(&store, root, Some(&cursor), 256)
            .await
            .expect("second page");
        assert_eq!(second_removed, 1);
        assert_eq!(cursor, "01/");
    }

    // ---- fence failures ------------------------------------------------

    /// Only an object that could not be read just now passes. A missing
    /// file, a link where a file was named, a size or mtime that no longer
    /// matches the scan, or an object version other than the one held are
    /// all proof the object is not the one admitted.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_fence_failure_passes_only_when_the_object_could_not_be_read() {
        let dir = crate::test_tempdir().expect("fence directory");
        let path = dir.path().join("source.mkv");
        std::fs::write(&path, filler(4096)).expect("source");
        let file = sampled_file(path.clone());
        let held = open_source_playback_fence_classified(&file, None)
            .await
            .expect("the scanned object");
        let changed = |result: Result<SourceFence, SourceFenceError>| match result {
            Err(error) => !error.is_transient(),
            Ok(_) => panic!("a fence over a different object opened"),
        };

        assert!(changed(
            open_source_playback_fence_classified(&file, Some("not-the-held-version")).await
        ));
        assert!(changed(
            open_source_fence_classified(&file, Some("not-the-held-version")).await
        ));
        let mut resized = file.clone();
        resized.size += 1;
        assert!(changed(
            open_source_playback_fence_classified(&resized, None).await
        ));
        let mut retimed = file.clone();
        retimed.mtime += 1;
        assert!(changed(held.reopen_classified(&retimed).await));
        let link = dir.path().join("link.mkv");
        std::os::unix::fs::symlink(&path, &link).expect("link");
        let mut linked = file.clone();
        linked.path = link;
        assert!(changed(
            open_source_playback_fence_classified(&linked, None).await
        ));
        let mut missing = file.clone();
        missing.path = dir.path().join("missing.mkv");
        assert!(changed(
            open_source_playback_fence_classified(&missing, None).await
        ));
        assert!(changed(held.reopen_classified(&missing).await));

        // The same object, unreadable just now (the I/O error an offline
        // share answers): a retry may succeed, and does once it reads again.
        let offline = OpenFaultForTest::new(&path, libc::EIO);
        let playback = open_source_playback_fence_classified(&file, Some(held.object_version()))
            .await
            .err()
            .expect("an unreadable object is not fenced");
        let reopened = held
            .reopen_classified(&file)
            .await
            .err()
            .expect("not reopened");
        drop(offline);
        assert!(playback.is_transient(), "{playback}");
        assert!(reopened.is_transient(), "{reopened}");
        assert!(
            open_source_playback_fence_classified(&file, Some(held.object_version()))
                .await
                .is_ok()
        );
        assert!(held.reopen_classified(&file).await.is_ok());
    }

    // ---- sampled source attestation -----------------------------------

    #[cfg(unix)]
    #[tokio::test]
    async fn encoded_source_bridge_rejects_another_object_with_matching_scan_facts() {
        let directory = crate::test_tempdir().expect("held source fixture");
        let original = directory.path().join("original.mkv");
        let replacement = directory.path().join("replacement.mkv");
        let modified = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000);
        for (path, bytes) in [(&original, b"original"), (&replacement, b"replaced")] {
            std::fs::write(path, bytes).expect("fixture bytes");
            std::fs::File::open(path)
                .expect("fixture descriptor")
                .set_times(std::fs::FileTimes::new().set_modified(modified))
                .expect("identical scan mtime");
        }
        let original = sampled_file(original);
        let replacement = sampled_file(replacement);
        assert_eq!(
            (original.size, original.mtime),
            (replacement.size, replacement.mtime)
        );
        let held = open_source_playback_fence(&original, None)
            .await
            .expect("original observed source");
        let different = open_source_playback_fence(&replacement, None)
            .await
            .expect("legacy scan facts alone allow this object");
        assert_ne!(held.object_version(), different.object_version());
        let identity = crate::source_custody::SourceIdentity {
            node_id: "fixture-node".into(),
            boot_id: uuid::Uuid::new_v4(),
        };
        let request = identity.request(
            std::sync::Arc::new(
                plurx_core::store::SqliteStore::open_in_memory().expect("fixture store"),
            ),
            &replacement,
            "source-fixture",
            uuid::Uuid::new_v4(),
            plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Rolling,
        );
        let refusal = crate::source_input::SourceInput::open_versioned(
            request,
            "original-attempt",
            Some(held.object_version()),
        )
        .await
        .err()
        .expect("a bridge for the other object must refuse before it starts");
        assert_eq!(refusal, "Source file changed after its owned observation");
    }

    pub(crate) fn sampled_file(path: std::path::PathBuf) -> MediaFile {
        let metadata = std::fs::metadata(&path).expect("sample metadata");
        let mtime = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs().min(i64::MAX as u64) as i64)
            .unwrap_or(0);
        MediaFile {
            audio_equivalence: Vec::new(),
            downloaded_subtitles: Vec::new(),
            id: 41,
            item_id: 7,
            path,
            size: metadata.len() as i64,
            mtime,
            duration_ms: Some(1_000),
            container: Some("mkv".to_owned()),
            video_codec: Some("hevc".to_owned()),
            video_codec_tag: None,
            field_order: None,
            video_profile: Some("Main 10".to_owned()),
            width: Some(3840),
            height: Some(2160),
            bit_depth: Some(10),
            hdr: None,
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            hdr10plus_authored: None,
            dolby_vision: plurx_core::domain::DolbyVisionFacts::default(),
            bitrate: None,
            audio_streams: vec![],
            subtitle_streams: vec![],
            scanned_at: 1,
            audio_offset_ms: 0,
            probed: true,
        }
    }

    /// Deterministic filler, so a flipped byte is the only difference between
    /// two files and not an artifact of how they were written.
    fn filler(size: usize) -> Vec<u8> {
        (0..size)
            .map(|index| (index.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect()
    }

    #[tokio::test]
    async fn source_hashes_use_the_ambient_allowance_without_a_job_lease() {
        struct WithholdBytes;
        #[async_trait::async_trait]
        impl crate::source_budget::SourceBudget for WithholdBytes {
            async fn allowance(&self, _: usize) -> Result<usize, String> {
                Err("test allowance withheld".into())
            }
        }

        let directory = tempfile::tempdir().expect("source allowance fixture");
        let path = directory.path().join("source.mkv");
        std::fs::write(&path, b"source bytes").expect("source");
        let file = sampled_file(path);
        let key = full_key("ambient-allowance", &file);
        let mut source = tokio::fs::File::open(&file.path)
            .await
            .expect("open source");

        crate::source_budget::scope(std::sync::Arc::new(WithholdBytes), async {
            let sampled = sampled_source_digest(&mut source, key.size, &file.path, &|_| {})
                .await
                .expect_err("sampled hash must consult the ambient allowance");
            assert_eq!(sampled, "test allowance withheld");
            let full = full_source_digest(
                &mut source,
                &key,
                &|_| {},
                None,
                FULL_DIGEST_CHECKPOINT_BYTES,
            )
            .await
            .expect_err("whole-file hash must consult the ambient allowance");
            assert_eq!(full, "test allowance withheld");
        })
        .await;

        assert!(crate::source_budget::current().is_none());
        full_source_digest(
            &mut source,
            &key,
            &|_| {},
            None,
            FULL_DIGEST_CHECKPOINT_BYTES,
        )
        .await
        .expect("unscoped whole-file hash");
        sampled_source_digest(&mut source, key.size, &file.path, &|_| {})
            .await
            .expect("unscoped sampled hash");
    }

    #[tokio::test]
    async fn hevc_full_attestation_observes_changes_outside_the_old_sample() {
        let dir = tempfile::tempdir().expect("HEVC regression fixture");
        let path = dir.path().join("copy-source.bin");
        let size = 70 * 1024 * 1024;
        tokio::fs::write(&path, filler(size))
            .await
            .expect("HEVC regression fixture");
        let file = sampled_file(path.clone());
        let sampled = attest_source("node", &file, None, &|_| {})
            .await
            .expect("HEVC regression fixture");
        let progress = std::sync::atomic::AtomicU64::new(0);
        let full = attest_copy_source("node", &file, Some(&sampled.observation), &|bytes| {
            progress.store(bytes, std::sync::atomic::Ordering::Relaxed);
        })
        .await
        .expect("HEVC regression fixture");
        assert_eq!(
            progress.load(std::sync::atomic::Ordering::Relaxed),
            size as u64
        );
        assert_eq!(copy_attestation_read_bytes(&file), size as u64);
        assert_ne!(
            full.observation.source_sha256,
            sampled.observation.source_sha256
        );
        assert_eq!(
            full.observation.object_version,
            inspect_copy_source(&file)
                .await
                .expect("HEVC regression fixture")
        );
        assert!(
            source_still_matches(&full.handle, &full.observation).expect("HEVC regression fixture")
        );
        // A memo in the full regime is reused without another whole-file read.
        let memo = attest_copy_source("node", &file, Some(&full.observation), &|_| {
            panic!("memo must avoid I/O")
        })
        .await
        .expect("HEVC regression fixture");
        assert_eq!(
            memo.observation.source_sha256,
            full.observation.source_sha256
        );
        let offset = sampled_extents(size as u64)[0].1;
        assert!(offset < sampled_extents(size as u64)[1].0);
        use tokio::io::AsyncWriteExt;
        let mut writer = tokio::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .await
            .expect("HEVC regression fixture");
        writer
            .seek(SeekFrom::Start(offset))
            .await
            .expect("HEVC regression fixture");
        writer
            .write_all(&[0xff])
            .await
            .expect("HEVC regression fixture");
        writer.flush().await.expect("HEVC regression fixture");
        let changed = sampled_file(path.clone());
        let sampled_after = attest_source("node", &changed, None, &|_| {})
            .await
            .expect("HEVC regression fixture");
        let full_after = attest_copy_source("node", &changed, None, &|_| {})
            .await
            .expect("HEVC regression fixture");
        assert_eq!(
            sampled_after.observation.source_sha256,
            sampled.observation.source_sha256
        );
        assert_ne!(
            full_after.observation.source_sha256,
            full.observation.source_sha256
        );
    }

    #[tokio::test]
    async fn attest_source_reports_progress_and_costs_a_fixed_read() {
        let dir = tempfile::tempdir().expect("sample dir");
        let path = dir.path().join("progress.bin");
        let size = 70 * 1024 * 1024;
        tokio::fs::write(&path, filler(size))
            .await
            .expect("write sample");
        let file = sampled_file(path);

        let seen = std::sync::Mutex::new(Vec::new());
        let attested = attest_source("progress-node", &file, None, &|bytes| {
            seen.lock().expect("progress lock").push(bytes);
        })
        .await
        .expect("attest sampled source");
        assert_eq!(attested.observation.source_sha256.len(), 64);

        let seen = seen.into_inner().expect("progress values");
        assert_eq!(
            seen.len() as u64,
            SAMPLE_EXTENTS,
            "one report per extent read"
        );
        assert!(
            seen.windows(2).all(|pair| pair[1] > pair[0]),
            "progress must be monotonic: {seen:?}"
        );
        assert_eq!(
            seen.last().copied(),
            Some(SAMPLE_WHOLE_FILE_LIMIT),
            "a 70 MiB source costs exactly the sample, not the file"
        );
    }

    #[tokio::test]
    async fn attest_source_refuses_a_source_that_shrank_under_it() {
        let dir = tempfile::tempdir().expect("sample dir");
        let path = dir.path().join("shrank.bin");
        let size = 70 * 1024 * 1024;
        tokio::fs::write(&path, filler(size))
            .await
            .expect("write sample");
        // The scanner's identity is taken while the file is whole, so the
        // attestation begins believing the file is 70 MiB.
        let file = sampled_file(path.clone());
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("reopen for truncate")
            .set_len(4 * 1024 * 1024)
            .expect("truncate");

        let error = attest_source("short-node", &file, None, &|_| {})
            .await
            .err()
            .expect("a truncated source cannot be attested");
        assert_eq!(
            error,
            "source no longer matches the scanner's size/mtime identity"
        );
    }

    #[test]
    fn every_object_version_carries_the_attestation_regime() {
        // The memo table has no column saying how a digest was computed, so
        // the regime has to live in the key the memo is matched by. Without
        // it, a node holding a pre-sampling observation keeps a whole-file
        // digest forever, gets a different cache key from every other node,
        // and neither can hydrate the other's artifact.
        let dir = tempfile::tempdir().expect("version dir");
        let path = dir.path().join("versioned.bin");
        std::fs::write(&path, b"versioned").expect("write");
        #[cfg(unix)]
        let version =
            object_version(&std::fs::metadata(&path).expect("stat")).expect("object version");
        #[cfg(windows)]
        let version = windows_object_version(&std::fs::File::open(&path).expect("open"))
            .expect("object version");
        assert!(
            version.starts_with(&format!("{ATTESTATION_REGIME}:")),
            "object_version must be regime-scoped, got {version}"
        );
        assert_eq!(ATTESTATION_REGIME, "s1");
    }

    /// The background-job fence is the production [`CheckpointLease`]: a
    /// whole-file attestation under it records the reference to its durable
    /// continuation in the job's checkpoint, and that reference lapses with the
    /// job. The continuation format and its refusal rules are covered by
    /// plurxd-cluster's `source_attestation::source_digest` tests.
    #[tokio::test]
    async fn a_job_fence_holds_the_durable_source_checkpoint_reference() {
        let (store, job_id, active) = crate::background_jobs::tests::active().await;
        let fence = active.fence();
        let directory = crate::test_tempdir().expect("durable checkpoint fixture");
        let path = directory.path().join("source.mkv");
        let bytes = filler(4099);
        std::fs::write(&path, &bytes).expect("source");
        let file = sampled_file(path);
        let root = directory.path().join("source-attestation-checkpoints");
        attest_copy_source_persistent("node-a", &file, None, &|_| {}, Some(&root), &fence)
            .await
            .expect("whole-file attestation under the job fence");
        let job = store
            .background_job(&job_id)
            .await
            .expect("durable job")
            .expect("job exists");
        let reference = &job.checkpoint.as_ref().expect("reference")["source_attestation"];
        assert_eq!(reference["offset"], bytes.len());
        assert_eq!(reference["node_id"], "node-a");
        let artifact = reference["artifact"]
            .as_str()
            .expect("artifact name")
            .to_owned();
        assert!(CheckpointLease::live(&fence).await);
        assert!(
            CheckpointLease::source_checkpoint_artifacts(&fence, "node-a")
                .await
                .expect("enumerate referenced checkpoint artifacts")
                .contains(&artifact)
        );
        active.finish().await;
        assert!(!CheckpointLease::live(&fence).await);
        assert!(!CheckpointLease::checkpoint(&fence, serde_json::json!({}))
            .await
            .expect("reject update from the finished lease"));
    }

    fn full_key(node_id: &str, file: &MediaFile) -> FullDigestKey {
        #[cfg(unix)]
        let version =
            object_version(&std::fs::metadata(&file.path).expect("stat")).expect("object version");
        #[cfg(windows)]
        let version = windows_object_version(&std::fs::File::open(&file.path).expect("open"))
            .expect("object version");
        FullDigestKey {
            node_id: node_id.to_owned(),
            file_id: file.id,
            object_version: format!("{FULL_COPY_PREFIX}{version}"),
            size: file.size as u64,
        }
    }

    /// Take what is left of the current poll's cooperative budget, so the
    /// next tokio resource this task polls parks it. Polling
    /// `consume_budget` with a waker that does nothing takes one unit each
    /// time and is pending once none is left; a poll with no budget (outside
    /// a runtime) never is, hence the bound.
    fn spend_cooperative_budget() {
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        for _ in 0..1024 {
            let unit = std::pin::pin!(tokio::task::consume_budget());
            if std::future::Future::poll(unit, &mut context).is_pending() {
                return;
            }
        }
        panic!("the attempt is polled without a cooperative budget; it cannot be parked");
    }

    /// Run a whole-file attestation and drop it once it has read `past` bytes,
    /// the way a playback preemption drops the attempt future.
    ///
    /// A dropped future stops at the await it is parked on, so the attempt
    /// has to park once after it reports `past`. Reading does not promise
    /// that: `tokio::fs::File` hands each read to a blocking thread, and when
    /// that thread finishes before the attempt polls it (one CPU, a loaded
    /// runner) the read is ready at once, the attempt hashes on to the end of
    /// the fixture inside a single poll, and there was nothing left to
    /// preempt. So the report spends the poll's cooperative budget: tokio
    /// then parks the attempt at its next blocking read whatever the thread
    /// did, and the biased select below sees `stop` first.
    async fn preempt_full_attestation(node_id: &str, file: &MediaFile, past: u64) {
        let stop = tokio::sync::Notify::new();
        let report = |bytes: u64| {
            if bytes >= past {
                stop.notify_one();
                spend_cooperative_budget();
            }
        };
        tokio::select! {
            biased;
            () = stop.notified() => {}
            result = attest_copy_source(node_id, file, None, &report) => panic!(
                "the attempt was meant to be preempted, but it finished: {:?}",
                result.map(|attested| attested.observation.source_sha256)
            ),
        }
    }

    /// Records the first progress report, which on a resumed attempt is the
    /// offset it resumed from.
    async fn first_progress_and_digest(node_id: &str, file: &MediaFile) -> (u64, String) {
        let first = std::sync::Mutex::new(None);
        let attested = attest_copy_source(node_id, file, None, &|bytes| {
            first.lock().expect("progress lock").get_or_insert(bytes);
        })
        .await
        .expect("whole-file attestation");
        let first = first
            .into_inner()
            .expect("progress values")
            .expect("at least one progress report");
        (first, attested.observation.source_sha256)
    }

    #[tokio::test]
    async fn cooperative_service_quanta_smaller_than_periodic_checkpoint_still_advance_hashing() {
        let directory = tempfile::tempdir().expect("service quantum fixture");
        let path = directory.path().join("finite-grants.bin");
        let bytes = filler(3 * HASH_CHUNK + 17);
        tokio::fs::write(&path, &bytes).await.expect("source");
        let file = sampled_file(path);
        let node = "bounded-service-quantum-node";
        let key = full_key(node, &file);
        for quantum in 1..=3 {
            let cancellation = tokio_util::sync::CancellationToken::new();
            let signal = cancellation.clone();
            let report = |offset| {
                if offset >= quantum * HASH_CHUNK as u64 {
                    signal.cancel();
                }
            };
            let result = plurx_core::process::bounded::cancellable(
                cancellation,
                attest_copy_source(node, &file, None, &report),
            )
            .await;
            assert!(result.is_err(), "the finite service grant yielded");
            let saved =
                checkpointed_offset_for_test(&key).expect("each settled quantum checkpoints");
            assert_eq!(saved, quantum * HASH_CHUNK as u64);
            assert!(saved < FULL_DIGEST_CHECKPOINT_BYTES);
        }
        let (from, digest) = first_progress_and_digest(node, &file).await;
        assert_eq!(from, 3 * HASH_CHUNK as u64);
        let mut expected = Sha256::new();
        expected.update(source_digest::DOMAIN);
        expected.update((bytes.len() as u64).to_be_bytes());
        expected.update(bytes);
        assert_eq!(digest, hex::encode(expected.finalize()));
    }

    /// The incident shape: a 79.5 GB source preempted every few minutes never
    /// finished, because each attempt began again at byte 0. A resumed
    /// attempt starts from the last checkpoint and still produces exactly the
    /// digest an uninterrupted read of every byte produces.
    #[tokio::test]
    async fn a_preempted_full_attestation_resumes_and_matches_an_uninterrupted_read() {
        let dir = tempfile::tempdir().expect("resume fixture");
        let path = dir.path().join("resume.bin");
        let size = 6 * FULL_DIGEST_CHECKPOINT_BYTES as usize + 1_234;
        tokio::fs::write(&path, filler(size))
            .await
            .expect("resume fixture");
        let file = sampled_file(path);
        let (from_zero, reference) =
            first_progress_and_digest("resume-reference-node", &file).await;
        assert!(
            from_zero <= HASH_CHUNK as u64,
            "a fresh attempt starts at 0"
        );

        let node = "resume-node";
        let past = 2 * FULL_DIGEST_CHECKPOINT_BYTES + HASH_CHUNK as u64;
        preempt_full_attestation(node, &file, past).await;
        let (resumed_from, resumed) = first_progress_and_digest(node, &file).await;
        assert!(
            resumed_from >= 2 * FULL_DIGEST_CHECKPOINT_BYTES && resumed_from < size as u64,
            "the second attempt resumes at the checkpoint, not byte 0: {resumed_from}"
        );
        assert_eq!(
            resumed, reference,
            "resuming must not change what the digest covers"
        );

        // The caller may still discard a finished digest (playback preempts it
        // before it is recorded). The retry re-checks identity and reads nothing.
        let (again_from, again) = first_progress_and_digest(node, &file).await;
        assert_eq!(
            again_from, size as u64,
            "a finished digest is resumed at the end of the file"
        );
        assert_eq!(again, reference);
    }

    /// Two preemptions in a row: the second attempt is dropped before it
    /// reaches a checkpoint of its own, and the third must still resume from
    /// the first attempt's progress rather than from 0.
    #[tokio::test]
    async fn an_attempt_preempted_before_its_first_checkpoint_keeps_the_earlier_one() {
        let dir = tempfile::tempdir().expect("resume fixture");
        let path = dir.path().join("twice.bin");
        let size = 6 * FULL_DIGEST_CHECKPOINT_BYTES as usize + 77;
        tokio::fs::write(&path, filler(size))
            .await
            .expect("resume fixture");
        let file = sampled_file(path);
        let node = "twice-node";
        preempt_full_attestation(node, &file, 2 * FULL_DIGEST_CHECKPOINT_BYTES + 1).await;
        // Resumes at >= 2 checkpoints and is dropped one chunk later, well
        // before 3 checkpoints.
        preempt_full_attestation(node, &file, 2 * FULL_DIGEST_CHECKPOINT_BYTES + 1).await;
        let (resumed_from, digest) = first_progress_and_digest(node, &file).await;
        assert!(
            resumed_from >= 2 * FULL_DIGEST_CHECKPOINT_BYTES,
            "the earlier progress survived the second preemption: {resumed_from}"
        );
        let (_, reference) = first_progress_and_digest("twice-reference-node", &file).await;
        assert_eq!(digest, reference);
    }

    /// A source rewritten between attempts has a different identity, so the
    /// checkpoint for the old bytes is refused and the new bytes are hashed
    /// from the start.
    #[tokio::test]
    async fn a_checkpoint_is_refused_once_the_source_identity_moves() {
        let dir = tempfile::tempdir().expect("resume fixture");
        let path = dir.path().join("rewritten.bin");
        let size = 6 * FULL_DIGEST_CHECKPOINT_BYTES as usize + 9;
        let original = filler(size);
        tokio::fs::write(&path, &original)
            .await
            .expect("resume fixture");
        let file = sampled_file(path.clone());
        let node = "rewrite-node";
        preempt_full_attestation(node, &file, 3 * FULL_DIGEST_CHECKPOINT_BYTES).await;
        let stale = full_key(node, &file);
        assert!(
            checkpointed_offset_for_test(&stale).is_some(),
            "the preempted attempt left a checkpoint"
        );

        // Same size, different bytes in the region the checkpoint already
        // covers. Only the identity can tell the attempt not to trust it.
        let mut rewritten = original;
        rewritten[17] ^= 0xff;
        tokio::fs::write(&path, &rewritten)
            .await
            .expect("rewrite fixture");
        let file = sampled_file(path);
        assert_ne!(full_key(node, &file), stale, "a rewrite moves the identity");

        let (resumed_from, digest) = first_progress_and_digest(node, &file).await;
        assert!(
            resumed_from <= HASH_CHUNK as u64,
            "the stale checkpoint must not be resumed: {resumed_from}"
        );
        let (_, reference) = first_progress_and_digest("rewrite-reference-node", &file).await;
        assert_eq!(digest, reference, "the new bytes are what is attested");
        assert!(
            checkpointed_offset_for_test(&stale).is_none(),
            "the unusable checkpoint is gone"
        );
    }
}
