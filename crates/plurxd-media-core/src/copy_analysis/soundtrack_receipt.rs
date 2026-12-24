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
use std::{io, path::Path, time::Duration};

const DIRECTORY: &str = "receipts";
/// A tag, two digests and their separators.
const LIMIT: u64 = 256;
const GRACE: Duration = Duration::from_secs(3600);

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
/// Only the worker records: a start must not wait for a durable write.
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
/// Remove receipts whose result is gone, and any unfinished write. An hour's
/// grace keeps the sweep away from a receipt that is being replaced.
pub(super) async fn sweep(root: &Path) {
    let Ok(receipts) = SecureDirectory::open(&root.join(DIRECTORY)).await else {
        return;
    };
    let Ok(mut entries) = tokio::fs::read_dir(root.join(DIRECTORY)).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let settled = entry
            .metadata()
            .await
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|written| written.elapsed().unwrap_or_default() >= GRACE);
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|_| settled) else {
            continue;
        };
        let result = receipts.read_bounded_child(name, LIMIT).await.ok();
        let result = result.and_then(|bytes| String::from_utf8(bytes).ok());
        let kept = match result.as_deref().and_then(|text| text.rsplit_once(':')) {
            Some((_, digest)) if digest.len() == 64 => {
                let mut kept = false;
                for directory in ["packets", "results"] {
                    // Only a result known to be absent orphans its receipt.
                    kept |= tokio::fs::try_exists(root.join(directory).join(digest))
                        .await
                        .unwrap_or(true);
                }
                kept
            }
            _ => false,
        };
        if !kept {
            let _ = receipts.unlink_child(name).await;
        }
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
    #[tokio::test]
    async fn a_receipt_leaves_with_the_result_it_names() {
        let runtime = crate::test_tempdir().expect("receipt fixture");
        let root = root(runtime.path());
        let (kept, orphan, fresh) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
        let present = "d".repeat(64);
        std::fs::create_dir_all(root.join("packets")).expect("packets");
        std::fs::write(root.join("packets").join(&present), b"proof").expect("proof");
        record(runtime.path(), &kept, &format!("pkt1:{kept}:{present}")).await;
        for key in [&orphan, &fresh] {
            let gone = "e".repeat(64);
            record(runtime.path(), key, &format!("thd1:{key}:{gone}")).await;
        }
        for key in [&kept, &orphan] {
            std::fs::File::options()
                .write(true)
                .open(root.join(DIRECTORY).join(key))
                .and_then(|file| file.set_modified(std::time::SystemTime::now() - GRACE * 2))
                .expect("age the receipt");
        }
        sweep(&root).await;
        assert!(read(runtime.path(), &kept).await.is_some());
        assert!(read(runtime.path(), &orphan).await.is_none());
        assert!(
            read(runtime.path(), &fresh).await.is_some(),
            "within its grace"
        );
    }
}
