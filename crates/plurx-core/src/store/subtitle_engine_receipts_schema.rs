//! Independently recognized per-engine speech model receipt extension.
use crate::error::StoreError;
use std::sync::LazyLock;

pub(crate) const SCHEMA: &str = include_str!("subtitle_engine_receipts.sql");
pub(crate) const SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name GLOB 'subtitle_engine_receipts*' AND sql IS NOT NULL ORDER BY name";
#[cfg(feature = "hiqlite-store")]
pub(crate) fn statements() -> Vec<String> {
    SCHEMA
        .split("-- next statement")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
fn rows(conn: &rusqlite::Connection) -> Result<Vec<(String, String)>, StoreError> {
    let mut query = conn.prepare(SHAPE_SQL)?;
    let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}
static SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("engine receipt schema fixture");
    conn.execute_batch(SCHEMA).expect("engine receipt schema");
    rows(&conn).expect("engine receipt schema shape")
});
pub(crate) fn version(shape: &[(String, String)]) -> Result<Option<i64>, StoreError> {
    let canonical = |rows: &[(String, String)]| {
        rows.iter()
            .map(|(name, sql)| {
                (
                    name.clone(),
                    sql.split_whitespace().collect::<Vec<_>>().join(" "),
                )
            })
            .collect::<Vec<_>>()
    };
    if shape.is_empty() {
        Ok(None)
    } else if canonical(shape) == canonical(&SHAPE) {
        Ok(Some(1))
    } else {
        Err(StoreError::Migration(
            "Speech engine receipt schema is partial or incompatible".into(),
        ))
    }
}
pub(crate) fn verify_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if version(&rows(conn)?)? != Some(1) {
        return Err(StoreError::Migration(
            "Speech engine receipt schema missing".into(),
        ));
    }
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM subtitle_engine_receipts_schema WHERE singleton=1 AND version=1",
        [],
        |row| row.get(0),
    )?;
    if count != 1 {
        return Err(StoreError::Migration(
            "Speech engine receipt marker missing".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A daemon from before this extension recognizes the managed subtitle
    /// schema by name. Adding the engine table must not change what it sees.
    #[test]
    fn the_engine_table_leaves_the_managed_shape_an_older_daemon_checks() {
        let directory = tempfile::tempdir().expect("data dir");
        let path = directory.path().join("plurx.db");
        drop(crate::store::sqlite::SqliteStore::open(&path).expect("fresh store"));
        let conn = rusqlite::Connection::open(&path).expect("database");
        verify_sqlite(&conn).expect("engine receipt extension");
        let mut query = conn
            .prepare(super::super::subtitle_managed_schema::SHAPE_SQL)
            .expect("managed shape query");
        let managed = query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("managed shape")
            .collect::<Result<Vec<(String, String)>, _>>()
            .expect("managed rows");
        assert_eq!(
            super::super::subtitle_managed_schema::version(&managed).expect("recognized"),
            Some(7)
        );
        let keys: String = conn
            .query_row(
                "SELECT group_concat(name) FROM pragma_table_info('subtitle_model_receipts') WHERE pk>0",
                [],
                |row| row.get(0),
            )
            .expect("receipt key");
        assert_eq!(keys, "node_id,model_id");
    }

    fn row(node: &str, model: &str, engine: &str, at: i64) -> String {
        format!(
            r#"{{"receipt":{{"node_id":"{node}","boot_id":"boot","model_id":"{model}","model_sha256":"m","adapter_contract":"c","engine_sha256":"{engine}","model_file_identity":"a","engine_file_identity":"b","job_id":"j","fence":1,"verified_at_ms":{at}}}}}"#
        )
    }

    #[tokio::test]
    async fn an_upgrade_keeps_existing_receipts_and_bounds_the_engine_read() {
        use crate::store::background_jobs::BackgroundJobStore as _;
        let directory = tempfile::tempdir().expect("data dir");
        let path = directory.path().join("plurx.db");
        drop(crate::store::sqlite::SqliteStore::open(&path).expect("fresh store"));
        let existing = r#"{"node_id":"node","boot_id":"boot","model_id":"small","model_sha256":"m","adapter_contract":"c","engine_sha256":"e","model_file_identity":"a","engine_file_identity":"b","job_id":"j","fence":1,"verified_at_ms":1}"#;
        {
            // The schema the previous release left, with a receipt in it.
            let conn = rusqlite::Connection::open(&path).expect("database");
            conn.execute_batch(
                "DROP TABLE subtitle_engine_receipts;DROP TABLE subtitle_engine_receipts_schema;",
            )
            .expect("previous schema");
            conn.pragma_update(None, "user_version", 175)
                .expect("previous version");
            conn.execute(
                "INSERT INTO subtitle_model_receipts VALUES('node','small',?1)",
                [existing],
            )
            .expect("existing receipt");
        }
        let store = crate::store::sqlite::SqliteStore::open(&path).expect("upgrade");
        let receipts = store.subtitle_model_receipts("node").await.expect("read");
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].engine_sha256, "e");
        assert!(store
            .subtitle_engine_receipts("node")
            .await
            .expect("read")
            .is_empty());
        let conn = rusqlite::Connection::open(&path).expect("database");
        for index in 0..70 {
            let (model, engine) = (format!("model-{index:02}"), "f".repeat(64));
            conn.execute(
                "INSERT INTO subtitle_engine_receipts VALUES('node',?1,?2,?3)",
                [&model, &engine, &row("node", &model, &engine, index)],
            )
            .expect("engine row");
        }
        assert_eq!(
            store
                .subtitle_engine_receipts("node")
                .await
                .expect("bounded read")
                .len(),
            64
        );
    }

    /// Superseded engine builds do not accumulate: a node keeps the newest
    /// four engine rows of a model, and always the ones just published.
    #[tokio::test]
    async fn publication_prunes_superseded_engine_rows() {
        use crate::store::background_jobs::{
            BackgroundJobStore as _, ClaimJob, ClaimOutcome, EnqueueJob, JobKind, JobPayload,
            JobRequest,
        };
        use crate::store::background_jobs_transcription::{
            ModelAction, PublishSubtitleModel, SubtitleEngineReceipt, SubtitleModelReceipt,
        };
        let directory = tempfile::tempdir().expect("data dir");
        let store = crate::store::sqlite::SqliteStore::open(&directory.path().join("plurx.db"))
            .expect("store");
        for build in 1..=6_i64 {
            let now = build * 10_000;
            let id = uuid::Uuid::new_v4().to_string();
            let source = JobPayload::SubtitleModelOperation {
                translation_profile: None,
                action: ModelAction::Verify,
                model_id: "small".into(),
                catalog_revision: "catalog-v1".into(),
                model_sha256: "a".repeat(64),
                adapter_contract: "whisper.cpp-1.9.2-cpu-v1".into(),
                target_node_id: "node".into(),
            };
            store
                .enqueue_job(EnqueueJob {
                    id: id.clone(),
                    payload: source.clone(),
                    dedupe_key: id.clone(),
                    priority: 0,
                    not_before_ms: now,
                    now_ms: now,
                    request: JobRequest {
                        scope: "subtitle-model".into(),
                        request_id: id.clone(),
                        request_digest: "c".repeat(64),
                        consumer_kind: "subtitle_model".into(),
                        consumer_ref: id.clone(),
                        target_node_id: Some("node".into()),
                        deadline_ms: None,
                        retain_identity: false,
                    },
                })
                .await
                .expect("queued");
            let claim = store
                .claim_artifact_job(ClaimJob {
                    job_id: id.clone(),
                    expected_revision: 0,
                    node_id: "node".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::SubtitleModelOperation,
                    payload_version: 1,
                    now_ms: now,
                    dispatched_at_ms: now,
                })
                .await
                .expect("claim");
            let ClaimOutcome::Claimed { job } = claim else {
                panic!("claimed");
            };
            let token = job.token.expect("token");
            let receipt = SubtitleModelReceipt {
                node_id: "node".into(),
                boot_id: token.boot_id.clone(),
                model_id: "small".into(),
                model_sha256: "a".repeat(64),
                adapter_contract: "whisper.cpp-1.9.2-cpu-v1".into(),
                engine_sha256: build.to_string().repeat(64),
                model_file_identity: "model".into(),
                engine_file_identity: "engine".into(),
                job_id: id,
                fence: token.fence,
                verified_at_ms: now + 1,
            };
            assert!(store
                .publish_subtitle_model(PublishSubtitleModel {
                    token,
                    source,
                    engines: vec![SubtitleEngineReceipt {
                        receipt: receipt.clone(),
                        window_ms: Some(build as u64),
                        compute_ms: None,
                    }],
                    receipt,
                    now_ms: now + 1,
                })
                .await
                .expect("publication"));
        }
        let kept = store.subtitle_engine_receipts("node").await.expect("read");
        assert_eq!(
            kept.iter()
                .map(|engine| engine.window_ms.expect("measured"))
                .collect::<Vec<_>>(),
            [6, 5, 4, 3]
        );
        assert_eq!(
            store
                .subtitle_model_receipts("node")
                .await
                .expect("read")
                .len(),
            1
        );
    }
}
