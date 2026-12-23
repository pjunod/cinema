//! Reuse of a whole-file source digest another node already read.
//!
//! A copy proof for HEVC needs a SHA-256 of every byte, so on a shared mount
//! each node used to read the same film in full before it could work on it.
//! The object version a digest is stored under is this host's stat of the
//! file, and only its device number is private to the host: over NFS the
//! inode, size, mtime and ctime are the server's. A peer's record whose
//! server-supplied fields all equal ours therefore names the same bytes, on
//! the same assumption a node's own memo already makes — that any change to
//! the bytes moves the size, mtime or ctime.
//!
//! An adopted record is stored under this node's own identity and means
//! "every byte of this object version was attested", not "this node read
//! them". Anything that does not match is simply not adopted, and the node
//! reads the file as before.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use plurx_core::domain::MediaFile;
use plurx_core::error::StoreError;
use plurx_core::source_identity::SourceIdentity;
use plurx_core::store::{FragmentIndexSourceObservation, Store};

use crate::source_fence::{unix_ms, FULL_COPY_PREFIX};

static ADOPTED: AtomicU64 = AtomicU64::new(0);
static IDENTITY_DIFFERS: AtomicU64 = AtomicU64::new(0);
static DIGEST_DIFFERS: AtomicU64 = AtomicU64::new(0);
static NOT_NFS: AtomicU64 = AtomicU64::new(0);
static NO_RECORD: AtomicU64 = AtomicU64::new(0);

/// Whole-file lookups that found no record of this node's own, by what the
/// peers' records of the current file allowed.
pub fn prometheus() -> String {
    format!(
        "# HELP plurx_source_digest_peer_total Whole-file source digests this node lacked, by what other nodes' records offered; only adopted avoids a full read.\n\
         # TYPE plurx_source_digest_peer_total counter\n\
         plurx_source_digest_peer_total{{outcome=\"adopted\"}} {}\n\
         plurx_source_digest_peer_total{{outcome=\"identity_differs\"}} {}\n\
         plurx_source_digest_peer_total{{outcome=\"digest_differs\"}} {}\n\
         plurx_source_digest_peer_total{{outcome=\"not_nfs\"}} {}\n\
         plurx_source_digest_peer_total{{outcome=\"no_record\"}} {}\n",
        ADOPTED.load(Ordering::Relaxed),
        IDENTITY_DIFFERS.load(Ordering::Relaxed),
        DIGEST_DIFFERS.load(Ordering::Relaxed),
        NOT_NFS.load(Ordering::Relaxed),
        NO_RECORD.load(Ordering::Relaxed),
    )
}

/// The digest record to offer copy attestation for `object_version`: this
/// node's own, or a peer's restated under this node's identity.
///
/// `required_sha256` is the digest a claimed build was queued for. Every
/// peer that attested this object must agree with it, and with each other, so
/// a disagreement is settled by reading the file and never by picking a side.
///
/// Attestation still opens the file and compares the object version before it
/// uses the record, so a file that changes after this lookup is read in full.
pub async fn copy_source_memo(
    store: &dyn Store,
    node_id: &str,
    file: &MediaFile,
    object_version: &str,
    required_sha256: Option<&str>,
) -> Result<Option<FragmentIndexSourceObservation>, StoreError> {
    copy_source_memo_on(
        store,
        node_id,
        file,
        object_version,
        required_sha256,
        crate::subtitle_ride_along::nfs_filesystem,
    )
    .await
}

async fn copy_source_memo_on(
    store: &dyn Store,
    node_id: &str,
    file: &MediaFile,
    object_version: &str,
    required_sha256: Option<&str>,
    nfs_filesystem: fn(&Path) -> bool,
) -> Result<Option<FragmentIndexSourceObservation>, StoreError> {
    if let Some(own) = store
        .fragment_index_source(node_id, file.id, object_version)
        .await?
    {
        return Ok(Some(own));
    }
    if full_identity(object_version).is_none() {
        return Ok(None);
    }
    // Reuse is an optimisation: a failed lookup costs the read it would have
    // saved, never the job.
    let peers = match store.fragment_index_peer_sources(node_id, file.id).await {
        Ok(peers) => peers,
        Err(error) => {
            tracing::debug!(file_id = file.id, %error, "peer source digests are unreadable");
            return Ok(None);
        }
    };
    let path = file.path.clone();
    let on_nfs = tokio::task::spawn_blocking(move || nfs_filesystem(&path))
        .await
        .unwrap_or(false);
    Ok(adopt(
        node_id,
        file,
        object_version,
        required_sha256,
        &peers,
        on_nfs,
    ))
}

/// The stat identity inside a whole-file object version. `None` for the
/// sampled regime and for a platform that names objects another way.
fn full_identity(object_version: &str) -> Option<SourceIdentity> {
    SourceIdentity::parse_s1(object_version.strip_prefix(FULL_COPY_PREFIX)?)
}

fn adopt(
    node_id: &str,
    file: &MediaFile,
    object_version: &str,
    required_sha256: Option<&str>,
    peers: &[FragmentIndexSourceObservation],
    on_nfs: bool,
) -> Option<FragmentIndexSourceObservation> {
    let ours = full_identity(object_version)?;
    // A record of an earlier file under this id says nothing about clients
    // disagreeing, so it is neither used nor counted as a difference.
    let current: Vec<_> = peers
        .iter()
        .filter(|peer| {
            peer.node_id != node_id
                && peer.file_id == file.id
                && peer.source_size == file.size
                && peer.source_mtime == file.mtime
                && crate::fragment_index_cluster::valid_digest(&peer.source_sha256)
        })
        .filter_map(|peer| Some((peer, full_identity(&peer.object_version)?)))
        .collect();
    if current.is_empty() {
        NO_RECORD.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    if !on_nfs {
        // A local filesystem numbers its own inodes and stamps its own
        // ctimes; equality with another host's would be a coincidence.
        NOT_NFS.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let same_object: Vec<_> = current
        .into_iter()
        .filter(|(_, theirs)| {
            SourceIdentity {
                dev: ours.dev,
                ..*theirs
            } == ours
        })
        .map(|(peer, _)| peer)
        .collect();
    let Some(peer) = same_object.first().copied() else {
        IDENTITY_DIFFERS.fetch_add(1, Ordering::Relaxed);
        return None;
    };
    let wanted = required_sha256.unwrap_or(&peer.source_sha256);
    if same_object.iter().any(|peer| peer.source_sha256 != wanted) {
        DIGEST_DIFFERS.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(
            file_id = file.id,
            "peers' whole-file digests of one source object disagree; reading the file"
        );
        return None;
    }
    ADOPTED.fetch_add(1, Ordering::Relaxed);
    tracing::info!(
        file_id = file.id,
        peer_node_id = %peer.node_id,
        bytes = file.size,
        "reusing a peer's whole-file source digest"
    );
    Some(FragmentIndexSourceObservation {
        node_id: node_id.to_owned(),
        object_version: object_version.to_owned(),
        observed_at_ms: unix_ms(),
        ..peer.clone()
    })
}

#[cfg(all(test, unix))]
mod tests;
