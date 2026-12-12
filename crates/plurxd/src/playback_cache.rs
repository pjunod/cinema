//! The daemon supplies the applied settings view for the shared playback cache.

pub(crate) use plurxd_media::playback_cache::*;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use plurx_core::store::{keys, AppliedView};

/// A budget whose ceiling is this node's applied settings view.
pub(crate) fn with_applied_settings(
    applied: AppliedView,
    roots: Vec<PathBuf>,
) -> Arc<PlaybackCacheBudget> {
    PlaybackCacheBudget::with_ceiling_source(Arc::new(AppliedCeilingSource { applied }), roots)
}

/// A budget whose ceiling is the store's own (a standalone view over
/// `store`), for fixtures that hold a store and no view.
#[cfg(test)]
pub(crate) fn authority_budget_fixture(
    store: Arc<dyn plurx_core::store::Store>,
    roots: Vec<PathBuf>,
) -> Arc<PlaybackCacheBudget> {
    with_applied_settings(AppliedView::authority(store), roots)
}

/// The ceiling as this node's applied settings view holds it.
///
/// The task reads once a second for as long as the cache is in use, and
/// writers already act on the ceiling it last published, so a value one
/// proof lease plus apply lag old is one the cache tolerates today. A save
/// made on this node raises the settings floor and is read back from the
/// authority until this replica holds it; without a serving proof the view
/// asks the authority, as the Store read did. Idle, it is a local read.
struct AppliedCeilingSource {
    applied: AppliedView,
}

#[async_trait::async_trait]
impl CacheCeilingSource for AppliedCeilingSource {
    async fn read_max_gb(&self) -> io::Result<Option<String>> {
        ceiling_setting(&self.applied).await
    }
}

/// `cache.max_gb` as the applied settings view holds it.
async fn ceiling_setting(applied: &AppliedView) -> io::Result<Option<String>> {
    applied
        .setting(keys::CACHE_MAX_GB)
        .await
        .map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logbuf;
    use plurx_core::store::{SettingsStore, SqliteStore};

    const GIB: u64 = 1024 * 1024 * 1024;

    struct HeldFile(PathBuf);

    #[async_trait::async_trait]
    impl CacheOwner for HeldFile {
        async fn candidates(&self) -> io::Result<Vec<CacheCandidate>> {
            Ok(vec![CacheCandidate {
                path: self.0.clone(),
                last_used: std::time::SystemTime::UNIX_EPOCH,
            }])
        }

        async fn evict(&self, _candidate: &CacheCandidate) -> io::Result<bool> {
            panic!("the pinned file must not be evicted")
        }
    }

    /// M0: a refusal carries the sweep report, so the log alone says whether
    /// `make_room` found nothing to evict or an inventory was left dirty.
    #[tokio::test]
    async fn a_refused_reservation_logs_its_cause_and_sweep_report() {
        let buffer = Arc::new(logbuf::LogBuffer::new(16));
        let _capture = logbuf::capture_for_test(&buffer);
        let temporary = tempfile::tempdir().expect("temporary");
        let root = std::fs::canonicalize(temporary.path()).expect("canonical temp");
        let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let budget = authority_budget_fixture(store, vec![root.clone()]);
        let held = root.join("held.m4s");
        std::fs::write(&held, vec![0x5a; 16 * 1024]).expect("file");
        budget.configure_for_test(u64::MAX);
        let baseline = budget.sweep().await.expect("inventory").bytes_after;
        budget.configure_for_test(baseline);
        budget.register(Arc::new(HeldFile(held.clone())));
        let _pin = pin(&held).expect("pin").expect("managed");
        let refused = reserve(&root.join("next.ts"), 8 * 1024).await;
        assert_eq!(
            refused.expect_err("nothing is evictable").kind(),
            io::ErrorKind::StorageFull
        );
        let lines = buffer.tail("trace", 16);
        let line = lines
            .iter()
            .find(|entry| entry.message.contains("reservation refused"))
            .unwrap_or_else(|| panic!("no refusal line in {lines:?}"));
        for field in [
            "cause=\"no_room\"",
            "requested_bytes=8192",
            "remaining=0",
            "evicted=0",
            "protected=1",
            "dirty_revision=",
        ] {
            assert!(
                line.message.contains(field),
                "{field} missing from {}",
                line.message
            );
        }
    }

    /// A4: the settings task reads the ceiling every second while the cache
    /// is in use. It reads it from the node's applied settings view, which a
    /// replica answers locally under its serving proof; a saved change is
    /// still published. (A standalone view answers from the store and counts
    /// a `view` read; a direct Store read counts nothing here.)
    #[tokio::test]
    async fn the_ceiling_task_reads_the_applied_view_and_still_follows_a_save() {
        use plurx_core::store::{AppliedTable, ViewSource};
        let temporary = tempfile::tempdir().expect("temporary");
        let root = std::fs::canonicalize(temporary.path()).expect("canonical temp");
        let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let applied = AppliedView::authority(store.clone());
        let budget = with_applied_settings(applied.clone(), vec![root]);
        budget.configure_for_test(u64::MAX);
        store
            .put_setting(keys::CACHE_MAX_GB, "7")
            .await
            .expect("ceiling");
        budget.sweep().await.expect("start the settings task");
        budget.wait_for_ceiling_for_test(7 * GIB).await;
        let reads = applied.observation();
        assert!(
            reads.view_total(AppliedTable::Settings, ViewSource::View) >= 1,
            "the ceiling is read through the applied view: {:?}",
            reads.reads
        );
        assert_eq!(
            reads.view_total(AppliedTable::Settings, ViewSource::Authority),
            0,
            "no tick asked the authority"
        );
        store
            .put_setting(keys::CACHE_MAX_GB, "3")
            .await
            .expect("shrink");
        budget.wait_for_ceiling_for_test(3 * GIB).await;
        assert_eq!(
            applied
                .observation()
                .view_total(AppliedTable::Settings, ViewSource::Authority),
            0
        );
    }
}
