//! Plans and work of the statements the apply-path indexes serve, on the
//! full SQLite migration chain. Planner statistics are node-local, so every
//! plan is checked with none and again under representative and adversarial
//! `sqlite_stat1` rows.
use super::super::sqlite::{SqliteStore, MIGRATIONS};
use rusqlite::{params, types::Null, Connection, StatementStatus};

pub(crate) fn current() -> Connection {
    SqliteStore::open_migrated_through(MIGRATIONS.len()).expect("current schema")
}

/// The plan detail lines of `sql`, every parameter bound to NULL.
pub(crate) fn plan(conn: &Connection, sql: &str) -> String {
    let mut statement = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap_or_else(|error| panic!("plan {error}:\n{sql}"));
    let nulls = vec![Null; statement.parameter_count()];
    statement
        .query_map(rusqlite::params_from_iter(nulls), |row| {
            row.get::<_, String>(3)
        })
        .expect("plan rows")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("plan details")
        .join("\n")
}

/// Statistics as a loaded node has them: tens of thousands of requests,
/// heads and fragment jobs, a large attempt history, a small track table.
const PRODUCTION_STATS: &str = "
 ('analysis_requests',NULL,'19000'),
 ('analysis_requests','analysis_requests_status','19000 4750 1 1'),
 ('analysis_requests','analysis_requests_source_identity','19000 4 3 3 2 2 1'),
 ('cluster_fragment_index_heads',NULL,'9000'),
 ('cluster_fragment_index_heads','cluster_fragment_index_heads_generation','9000 1'),
 ('cluster_fragment_index_jobs',NULL,'9700'),
 ('cluster_fragment_index_jobs','cluster_fragment_index_jobs_file','9700 2'),
 ('analysis_attempts',NULL,'193000'),
 ('analysis_attempts','analysis_attempts_recent','193000 30 1'),
 ('files',NULL,'50000'),
 ('subtitle_translation_stored_tracks',NULL,'4')";

/// Statistics that tempt the planner the wrong way: a state lookup that
/// looks selective, a source identity that looks broad, many jobs per file,
/// and a track table far larger than the files it references.
const ADVERSARIAL_STATS: &str = "
 ('analysis_requests',NULL,'19000'),
 ('analysis_requests','analysis_requests_status','19000 2 1 1'),
 ('analysis_requests','analysis_requests_source_identity','19000 9000 9000 9000 9000 9000 9000'),
 ('cluster_fragment_index_heads',NULL,'9000'),
 ('cluster_fragment_index_heads','cluster_fragment_index_heads_generation','9000 3'),
 ('cluster_fragment_index_jobs',NULL,'9700'),
 ('cluster_fragment_index_jobs','cluster_fragment_index_jobs_file','9700 50'),
 ('analysis_attempts',NULL,'193000'),
 ('analysis_attempts','analysis_attempts_recent','193000 7681 1'),
 ('files',NULL,'3'),
 ('subtitle_translation_stored_tracks',NULL,'1000000')";

pub(crate) fn with_stats(conn: &Connection, stats: &str) {
    conn.execute_batch(&format!(
        "ANALYZE; DELETE FROM sqlite_stat1; \
         INSERT INTO sqlite_stat1(tbl,idx,stat) VALUES {stats}; \
         ANALYZE sqlite_schema;"
    ))
    .expect("planner statistics");
}

/// The source-identity probe exactly as `background_predictions_sync` runs
/// it: the trigger's admission INSERT with the command body as a parameter.
fn predictions_admission() -> String {
    let schema = super::super::background_jobs_predictions::SCHEMA;
    let start = schema
        .find("INSERT INTO background_predictions(request_id,file_id,request_json")
        .expect("prediction admission");
    let end = start
        + schema[start..]
            .find("ON CONFLICT DO NOTHING")
            .expect("prediction admission end")
        + "ON CONFLICT DO NOTHING".len();
    let sql = schema[start..end].replace("NEW.request_json", "?1");
    assert!(
        sql.contains("FROM analysis_requests prior\n        WHERE prior.file_id"),
        "the extracted admission carries the source-identity probe:\n{sql}"
    );
    sql
}

/// A trigger body's statements with `OLD.x`/`NEW.x` as named parameters.
pub(crate) fn trigger_statements(conn: &Connection, trigger: &str) -> Vec<String> {
    let sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='trigger' AND name=?1",
            [trigger],
            |row| row.get(0),
        )
        .unwrap_or_else(|error| panic!("trigger {trigger}: {error}"));
    let body = &sql[sql.find("BEGIN").expect("trigger body") + "BEGIN".len()
        ..sql.rfind("END").expect("trigger end")];
    let mut parameterized = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(at) = rest.find("OLD.").into_iter().chain(rest.find("NEW.")).min() {
        parameterized.push_str(&rest[..at]);
        let (row, tail) = rest[at..].split_at(4);
        let column = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(tail.len());
        parameterized.push_str(&format!(":{}_{}", &row[..3], &tail[..column]));
        rest = &tail[column..];
    }
    parameterized.push_str(rest);
    parameterized
        .split(';')
        .map(str::trim)
        .filter(|statement| !statement.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(crate) fn assert_no(plan: &str, what: &str, forbidden: &[&str]) {
    for scan in forbidden {
        assert!(!plan.contains(scan), "{what} plans `{scan}`:\n{plan}");
    }
}

/// Every plan, checked under one set of statistics (or none).
fn assert_apply_plans(conn: &Connection, stats: &str) {
    // The prediction admission seeks one source identity, never every
    // request in an active or ready state.
    let admission = plan(conn, &predictions_admission());
    assert!(
        admission.contains("SEARCH prior USING COVERING INDEX analysis_requests_source_identity (file_id=? AND source_size=? AND source_mtime=? AND component=? AND pipeline_version=? AND state=?)"),
        "{stats}: prediction admission does not seek the source identity:\n{admission}"
    );
    assert_no(
        &admission,
        &format!("{stats}: prediction admission"),
        &["analysis_requests_status", "SCAN prior"],
    );

    // A file's deletion or replacement finds its fragment jobs by file and
    // their heads by generation key; neither table is scanned or given an
    // automatic index.
    for trigger in [
        "analysis_requests_cancel_source",
        "analysis_requests_supersede_source",
    ] {
        let statements = trigger_statements(conn, trigger);
        let heads = statements
            .iter()
            .find(|statement| statement.starts_with("DELETE FROM cluster_fragment_index_heads"))
            .unwrap_or_else(|| panic!("{trigger} deletes heads"));
        assert!(
            heads.contains("generation_cache_key IN (")
                && heads.contains("SELECT cache_key FROM cluster_fragment_index_jobs"),
            "{trigger} head deletion changed shape:\n{heads}"
        );
        for statement in statements
            .iter()
            .filter(|statement| statement.contains("cluster_fragment_index_"))
        {
            let detail = plan(conn, statement);
            assert_no(
                &detail,
                &format!("{stats}: {trigger}"),
                &[
                    "SCAN cluster_fragment_index_heads",
                    "SCAN cluster_fragment_index_jobs",
                    "AUTOMATIC",
                ],
            );
        }
        let detail = plan(conn, heads);
        assert!(
            detail.contains("SEARCH cluster_fragment_index_heads USING COVERING INDEX cluster_fragment_index_heads_generation (generation_cache_key=?)")
                && detail.contains("SEARCH cluster_fragment_index_jobs USING INDEX cluster_fragment_index_jobs_file (file_id=?)"),
            "{stats}: {trigger} head deletion does not seek by file and generation:\n{detail}"
        );
    }

    // A published fragment's command settles its request only when the head
    // for that generation exists: each probe seeks the head by its key.
    let publish = trigger_statements(conn, "background_job_publish_fragment_command");
    let probes: Vec<_> = publish
        .iter()
        .filter(|statement| {
            statement.contains("FROM cluster_fragment_index_heads")
                && statement.contains("WHERE generation_cache_key =")
        })
        .collect();
    assert!(
        probes.len() >= 2,
        "the publish command probes heads by generation:\n{publish:#?}"
    );
    for statement in probes {
        let detail = plan(conn, statement);
        assert!(
            detail.contains("cluster_fragment_index_heads_generation (generation_cache_key=?)"),
            "{stats}: publish command does not seek heads by generation:\n{detail}"
        );
        assert_no(
            &detail,
            &format!("{stats}: publish command"),
            &["SCAN cluster_fragment_index_heads", "AUTOMATIC"],
        );
    }

    // Stale stored tracks: the track table drives, each file by primary key.
    let tracks = plan(
        conn,
        super::super::subtitle_translation_read::STALE_STORED_TRACKS_SQL,
    );
    assert!(
        tracks.contains("SEARCH file USING INTEGER PRIMARY KEY (rowid=?)"),
        "{stats}: stale track cleanup does not reach files by key:\n{tracks}"
    );
    assert_no(
        &tracks,
        &format!("{stats}: stale track cleanup"),
        &["SCAN file", "AUTOMATIC"],
    );

    // Attempt compaction walks one request's history in claim order and
    // stops at its bound: no scan, no sort of the whole history.
    let compaction = plan(
        conn,
        super::super::analysis_coordination::COMPACT_ATTEMPTS_SQL,
    );
    assert!(
        compaction.contains("SEARCH analysis_attempts USING")
            && compaction.contains("(request_id=?)"),
        "{stats}: attempt compaction does not seek the request:\n{compaction}"
    );
    assert_no(
        &compaction,
        &format!("{stats}: attempt compaction"),
        &[
            "SCAN analysis_attempts",
            "TEMP B-TREE",
            "SCAN analysis_requests",
        ],
    );
}

/// The statements that apply on every node seek through the v154 indexes
/// (and the subtitle cleanup through its join order) with no statistics,
/// with production-like statistics and with statistics that favour the old
/// plans.
#[test]
fn apply_path_statements_seek_under_any_statistics() {
    let conn = current();
    assert_apply_plans(&conn, "no statistics");
    with_stats(&conn, PRODUCTION_STATS);
    assert_apply_plans(&conn, "production statistics");
    with_stats(&conn, ADVERSARIAL_STATS);
    assert_apply_plans(&conn, "adversarial statistics");
}

/// The SQLite chain and the hiqlite extension install the same objects, and
/// the extension recognizes only its exact shape.
#[test]
fn apply_index_extension_is_exact() {
    let conn = current();
    super::verify_sqlite(&conn).expect("current schema carries the extension");
    let shape = super::rows(&conn).expect("shape");
    assert_eq!(shape.len(), 4, "{shape:?}");
    assert_eq!(super::version(&shape).expect("exact"), Some(1));
    assert_eq!(super::version(&[]).expect("absent"), None);
    assert!(super::version(&shape[1..]).is_err(), "partial is refused");
    conn.execute_batch("DROP INDEX cluster_fragment_index_jobs_file")
        .expect("damage");
    assert!(super::verify_sqlite(&conn).is_err());
}

pub(crate) fn seed_catalogue(conn: &Connection) {
    conn.execute_batch(
        "INSERT INTO libraries(id,name,kind,paths) VALUES(1,'Films','movies','[\"/films\"]');
         INSERT INTO items(id,library_id,kind,title,sort_title) VALUES(1,1,'movie','A','A'),(2,1,'movie','B','B');
         INSERT INTO files(id,item_id,path,size,mtime) VALUES(1,1,'/films/a.mkv',10,20),(2,2,'/films/b.mkv',30,40);",
    )
    .expect("catalogue");
}

/// Requests the prediction probe must not visit: every active and ready
/// state, on another file.
fn seed_other_requests(conn: &Connection, count: usize) {
    let mut insert = conn
        .prepare(
            "INSERT INTO analysis_requests(request_id,file_id,source_size,source_mtime,component,pipeline_version,requested_generation,force_rebuild,target_node_id,state,not_before_ms,created_at_ms,updated_at_ms)
             VALUES(?1,2,30,40,'fragment_index','pipeline-a',?1,0,'node-a',?2,1,1,1)",
        )
        .expect("request fixture");
    for index in 0..count {
        let state = ["queued", "running", "submitted", "ready"][index % 4];
        insert
            .execute(params![format!("other-{index:06}"), state])
            .expect("other request");
    }
}

/// VM steps of one `sync_predictions` command, its trigger included,
/// admitting eight predictions for file 1.
fn sync_steps(conn: &Connection) -> i32 {
    let requests = (0..8)
        .map(|index| {
            serde_json::json!({
                "request_id": format!("{index:064x}"),
                "file_id": 1,
                "source_size": 10,
                "source_mtime": 20,
                "component": "fragment_index",
                "pipeline_version": "pipeline-a",
            })
        })
        .collect::<Vec<_>>();
    let body = serde_json::json!({
        "now_ms": 1_000,
        "requests": requests,
        "desired_files": [1],
        "lease": {"resource": "candidate:prediction"},
        "replacement": {"revision": 2, "expires_at_unix_ms": 2_000},
    })
    .to_string();
    conn.execute_batch("SAVEPOINT sync")
        .expect("rollback-only sync");
    let mut statement = conn
        .prepare(
            "INSERT INTO background_job_commands(id,operation,request_json,result_json) \
             VALUES('sync-predictions','sync_predictions',?1,'true')",
        )
        .expect("sync command");
    statement.execute([&body]).expect("sync predictions");
    let steps = statement.get_status(StatementStatus::VmStep);
    drop(statement);
    let admitted: i64 = conn
        .query_row(
            "SELECT count(*) FROM background_predictions WHERE file_id=1",
            [],
            |row| row.get(0),
        )
        .expect("admitted predictions");
    assert_eq!(admitted, 8, "every prediction reached the source probe");
    conn.execute_batch("ROLLBACK TO sync; RELEASE sync")
        .expect("discard sync");
    steps
}

/// The prediction sync's work does not grow with unrelated active or ready
/// requests. The step counter includes the trigger program: without the
/// index the same sync grows with them, which the baseline shows.
#[test]
fn prediction_sync_work_does_not_grow_with_other_requests() {
    const N: usize = 500;
    let mut indexed = Vec::new();
    let mut baseline = Vec::new();
    for count in [N, 8 * N] {
        let conn = current();
        seed_catalogue(&conn);
        seed_other_requests(&conn, count);
        conn.execute_batch("ANALYZE").expect("seeded statistics");
        let admission = plan(&conn, &predictions_admission());
        assert!(
            admission.contains("analysis_requests_source_identity"),
            "after ANALYZE of {count} requests:\n{admission}"
        );
        indexed.push(sync_steps(&conn));
        conn.execute_batch("DROP INDEX analysis_requests_source_identity; ANALYZE")
            .expect("baseline fixture only");
        baseline.push(sync_steps(&conn));
    }
    eprintln!("prediction sync VM steps: indexed={indexed:?} baseline={baseline:?}");
    assert!(
        baseline[1] > baseline[0] + 8 * (7 * N as i32),
        "the step counter must see the trigger's probe walk: {baseline:?}"
    );
    assert!(
        indexed[1] <= indexed[0] + indexed[0] / 20,
        "indexed sync work grew with unrelated requests: {indexed:?}"
    );
}
