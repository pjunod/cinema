//! What a completed soundtrack preparation leaves beside its result.
//!
//! The queue keeps a settled job for at most seven days, and for a few hours
//! once its table is full: the oldest settled rows go first. The prepared
//! file outlives that row, so a proof found only through the row is lost while
//! the bytes it names are still here, and the next start reads the whole
//! source again. A receipt names the completed result by its demand key. Only
//! a completed job writes one, and a reader verifies the result against it
//! exactly as it verifies the row's.
use super::truehd_artifact::root;
use plurx_core::fs_secure::SecureDirectory;
use std::{io, path::Path};

pub(super) const DIRECTORY: &str = "receipts";
/// A tag, two digests and their separators.
const LIMIT: u64 = 256;

/// The result a completed job recorded for `key` on this node.
pub(super) async fn read(runtime: &Path, key: &str) -> Option<String> {
    let bytes = SecureDirectory::open(&root(runtime).join(DIRECTORY))
        .await
        .ok()?
        .read_bounded_child(key, LIMIT)
        .await
        .ok()?;
    String::from_utf8(bytes).ok()
}

/// Record a result the store already holds as completed. The job's own row
/// still answers when this fails, so a failure costs a later reread at most.
pub(super) async fn record(runtime: &Path, key: &str, result: &str) {
    let write = async {
        SecureDirectory::open(runtime)
            .await?
            .create_child_directory("split-truehd")
            .await?
            .create_child_directory(DIRECTORY)
            .await?
            .atomic_write_child(key, result.as_bytes())
            .await
    };
    if let Err(error) = write.await {
        let error: io::Error = error;
        tracing::debug!(%error, "soundtrack receipt was not kept");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_receipt_answers_only_for_its_own_demand_and_within_its_bound() {
        let runtime = crate::test_tempdir().expect("receipt fixture");
        let (key, other) = ("a".repeat(64), "b".repeat(64));
        assert_eq!(read(runtime.path(), &key).await, None);
        record(runtime.path(), &key, "pkt1:first").await;
        record(runtime.path(), &key, "pkt1:second").await;
        assert_eq!(
            read(runtime.path(), &key).await.as_deref(),
            Some("pkt1:second")
        );
        assert_eq!(read(runtime.path(), &other).await, None);
        record(runtime.path(), &other, &"x".repeat(LIMIT as usize + 1)).await;
        assert_eq!(read(runtime.path(), &other).await, None);
    }
}
