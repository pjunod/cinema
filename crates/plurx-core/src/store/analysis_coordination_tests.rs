//! Attempt-history compaction on the coordination claim.
use super::super::background_jobs::BackgroundJobStore;
use super::super::sqlite::SqliteStore;
use super::super::{ClusterFragmentIndexStore, NewAnalysisRequest};
use super::{AnalysisCoordinationSource, COMPACT_ATTEMPTS_SQL};
use rusqlite::params;

const NODE: &str = "origin-node";
const NOW: i64 = 1_000_000;
/// The claimed request's prior attempts: more than one claim may remove.
const BACKLOG: i64 = 400;
/// Another request's attempts, which no claim of this one may touch.
const OTHER: i64 = 100;

fn source() -> AnalysisCoordinationSource {
    AnalysisCoordinationSource {
        file_id: 100,
        source_size: 4096,
        source_mtime: 77,
        origin_node_id: NODE.into(),
        object_version: "dev:1:ino:2".into(),
        video_identity: "ab".repeat(16),
        contract_version: super::super::FRAGMENT_INDEX_CONTRACT,
        requested_generation: "c".repeat(64),
    }
}

fn epochs(db: &rusqlite::Connection, request_id: &str) -> Vec<i64> {
    let mut statement = db
        .prepare(
            "SELECT claim_epoch FROM analysis_attempts WHERE request_id=?1 ORDER BY claim_epoch",
        )
        .expect("attempt epochs");
    statement
        .query_map([request_id], |row| row.get(0))
        .expect("epochs")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("epoch rows")
}

/// A coordination claim keeps the request's newest 64 attempts, removes at
/// most 256 older ones per claim, and never touches another request's.
#[tokio::test]
async fn coordination_claim_compacts_only_its_request_attempts() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("plurx.db");
    let store = SqliteStore::open(&path).expect("store");
    let source = source();
    let db = rusqlite::Connection::open(&path).expect("fixture connection");
    db.execute_batch(
        "INSERT INTO libraries (id, name, kind, paths, anime) VALUES (1, 'Films', 'movies', '[\"/films\"]', 0);
         INSERT INTO items (id, library_id, kind, title, sort_title) VALUES (10, 1, 'movie', 'Film', 'film');
         INSERT INTO files (id, item_id, path, size, mtime) VALUES (100, 10, '/films/film.mkv', 4096, 77);
         INSERT INTO analysis_requests(request_id,file_id,source_size,source_mtime,component,pipeline_version,requested_generation,force_rebuild,target_node_id,state,not_before_ms,created_at_ms,updated_at_ms)
         VALUES('other-request',100,4096,77,'fragment_index','other-pipeline','other',0,'origin-node','ready',1,1,1);",
    )
    .expect("seed catalogue");
    let request = store
        .enqueue_analysis_request(&NewAnalysisRequest {
            request_id: uuid::Uuid::new_v4().to_string(),
            file_id: 100,
            source_size: 4096,
            source_mtime: 77,
            component: "fragment_index".into(),
            pipeline_version: source.pipeline_marker(),
            video_identity: source.video_marker(),
            requested_generation: source.requested_generation.clone(),
            priority: "normal".into(),
            trigger: "background".into(),
            force_rebuild: false,
            target_node_id: NODE.into(),
            not_before_ms: NOW - 10,
            created_at_ms: NOW - 10,
        })
        .await
        .expect("coordination request");
    store
        .establish_analysis_coordination(&request.request_id, source.clone(), NOW - 5)
        .await
        .expect("establish")
        .expect("role");
    // A request that has been claimed BACKLOG times before, each attempt
    // still recorded: the history this claim path never compacted.
    db.execute(
        "UPDATE analysis_requests SET fence=?2 WHERE request_id=?1",
        params![request.request_id, BACKLOG],
    )
    .expect("prior claims");
    let mut attempt = db
        .prepare("INSERT INTO analysis_attempts(request_id,attempt,claim_node_id,claim_epoch,claim_expires_at_ms,phase,started_at_ms,phase_updated_at_ms,terminal_code) VALUES(?1,?2,'origin-node',?2,1,'failed',1,1,NULL)")
        .expect("attempt fixture");
    for epoch in 1..=BACKLOG {
        attempt
            .execute(params![request.request_id, epoch])
            .expect("prior attempt");
    }
    for epoch in 1..=OTHER {
        attempt
            .execute(params!["other-request", epoch])
            .expect("other attempt");
    }
    drop(attempt);

    let claim = store
        .claim_analysis_coordination(
            &request.request_id,
            source.clone(),
            NODE,
            BACKLOG,
            NOW - 1,
            NOW + 600_000,
        )
        .await
        .expect("claim")
        .expect("metadata claim");
    assert_eq!(claim.fence, BACKLOG + 1);

    // The new attempt plus 400 prior: the 64 newest stay, and this claim
    // removed the 256 just below them. The oldest wait for the next claim.
    let kept = epochs(&db, &request.request_id);
    let newest = (BACKLOG + 1 - 63..=BACKLOG + 1).collect::<Vec<_>>();
    assert_eq!(kept.len() as i64, BACKLOG + 1 - 256);
    assert!(kept.ends_with(&newest), "newest 64 kept: {kept:?}");
    assert_eq!(
        kept[..kept.len() - 64],
        (1..=BACKLOG + 1 - 64 - 256).collect::<Vec<_>>()[..],
        "only the 256 just below the newest 64 went"
    );
    assert_eq!(
        epochs(&db, "other-request"),
        (1..=OTHER).collect::<Vec<_>>(),
        "another request's attempts are untouched"
    );

    // The same statement, for the same live claim, sheds the rest.
    let body = serde_json::json!({
        "request_id": request.request_id,
        "node_id": NODE,
        "expected_fence": BACKLOG,
    })
    .to_string();
    db.execute(COMPACT_ATTEMPTS_SQL, [&body])
        .expect("second compaction");
    assert_eq!(epochs(&db, &request.request_id), newest);
    // A body for a claim that does not hold the request removes nothing.
    let stale = serde_json::json!({
        "request_id": "other-request",
        "node_id": NODE,
        "expected_fence": 0,
    })
    .to_string();
    assert_eq!(
        db.execute(COMPACT_ATTEMPTS_SQL, [&stale]).expect("refused"),
        0
    );
    assert_eq!(epochs(&db, "other-request").len() as i64, OTHER);
}
