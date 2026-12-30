use super::*;
use plurx_core::fmp4::CutClass;
use plurx_core::segplan::{FragmentIndex, IndexRow, SourceIdentity};
use plurx_core::store::SqliteStore;

/// The backfill reads every packed index to learn that nothing is left, so it
/// must finish its pages and then stop, not repeat for the process lifetime.
#[tokio::test(start_paused = true)]
async fn the_validation_pass_marks_every_page_and_then_ends() {
    let root = tempfile::tempdir().expect("root");
    let path = root.path().join("catalogue.db");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open(&path).expect("store"));
    // One row more than a page holds, so the pass has to come back for it.
    let rows = i64::from(FRAGMENT_INDEX_VALIDATION_PAGE) + 1;
    for file_id in 1..=rows {
        let index = FragmentIndex::new(
            16_000,
            vec![IndexRow {
                dts: 0,
                first_cto: None,
                duration: 1_000,
                bytes: 700,
                video_bytes: 100,
                class: CutClass::CleanIdr,
            }],
            "abc123",
            SourceIdentity::new(4_096, 1_700_000_000_000, "copy"),
        );
        store
            .put_fragment_index(file_id, &index)
            .await
            .expect("store index");
    }
    let raw = rusqlite::Connection::open(&path).expect("fixture connection");
    raw.execute("UPDATE fragment_indexes SET validated_revision = 0", [])
        .expect("make every row legacy");

    let jobs = JobManager::test_new(store, root.path().join("artwork"));
    tokio::time::timeout(
        FRAGMENT_INDEX_VALIDATION_INTERVAL * 10,
        jobs.fragment_index_validation_loop(CancellationToken::new()),
    )
    .await
    .expect("the pass ends by itself once nothing is left");

    let marked: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM fragment_indexes WHERE validated_revision = ?1",
            [i64::from(plurx_core::segplan::VALIDATION_REVISION)],
            |row| row.get(0),
        )
        .expect("count marked rows");
    assert_eq!(marked, rows);
}
