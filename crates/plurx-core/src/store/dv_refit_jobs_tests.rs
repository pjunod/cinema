use super::*;

#[test]
fn refit_schema_installs_whole_and_refuses_a_partial_shape() {
    let conn = rusqlite::Connection::open_in_memory().expect("fixture");
    conn.execute_batch(DEPENDENCIES).expect("dependencies");
    assert_eq!(version(&rows(&conn).expect("rows")).expect("absent"), None);
    conn.execute_batch(SCHEMA).expect("install");
    assert_eq!(version(&rows(&conn).expect("rows")).expect("v1"), Some(1));
    assert!(verify_sqlite(&conn).is_err(), "v1 is not current");
    conn.execute_batch(MIGRATION_V2).expect("upgrade");
    verify_sqlite(&conn).expect("complete");
    #[cfg(feature = "hiqlite-store")]
    for (from, migrations) in [(None, vec![]), (Some(1), vec![SCHEMA])] {
        // A replica installs or upgrades to the same catalogue SQLite has.
        let replica = rusqlite::Connection::open_in_memory().expect("replica");
        replica.execute_batch(DEPENDENCIES).expect("dependencies");
        for migration in migrations {
            replica.execute_batch(migration).expect("older generation");
        }
        for sql in migration_statements(from) {
            replica.execute_batch(&sql).expect("replica statement");
        }
        verify_sqlite(&replica).expect("replica is current");
        assert_eq!(
            rows(&conn).expect("SQLite shape"),
            rows(&replica).expect("replica shape")
        );
    }
    conn.execute_batch("DROP TRIGGER background_dv_refit_terminal")
        .expect("partial fixture");
    assert!(verify_sqlite(&conn).is_err());
}

#[test]
fn a_migrated_catalogue_carries_the_exact_extension() {
    let conn = rusqlite::Connection::open_in_memory().expect("catalogue");
    super::super::sqlite::SqliteStore::migrate(&conn).expect("migrate");
    verify_sqlite(&conn).expect("v134 and v156 install the F+ extension");
    assert_eq!(
        super::super::sqlite::MIGRATIONS[SQLITE_INTRODUCED_SCHEMA as usize - 1],
        SCHEMA
    );
    assert_eq!(super::super::sqlite::MIGRATIONS[156 - 1], MIGRATION_V2);
}

#[test]
fn time_bases_and_fit_versions_are_bounded_identifiers() {
    for good in ["1/24000", "1001/24000", "1/90000"] {
        assert!(valid_time_base(good), "{good}");
    }
    for bad in [
        "",
        "1",
        "0/1",
        "1/0",
        "01/2",
        "1/2/3",
        "-1/2",
        "1/99999999999",
        "a/b",
    ] {
        assert!(!valid_time_base(bad), "{bad}");
    }
    assert!(valid_fit_version(crate::transcode::dv_refit::FIT_VERSION));
    assert!(!valid_fit_version("has space"));
}

#[test]
fn error_numbers_round_trip_as_decimal_text() {
    let mut x = 0.1_f64;
    for _ in 0..10_000 {
        x = (x * 1.618_033_988_749_895 + 0.000_123_456_789).fract() * 3.7e9 - 1.2e9;
        for v in [x, x * 1e-300, x * 1e290, 1.0 / x] {
            let text = decimal::text(v);
            assert!(text.len() <= 64, "{text}");
            assert_eq!(decimal::parse(&text).map(f64::to_bits), Some(v.to_bits()));
            // Through JSON and back, as a request and a stored TEXT column.
            let json = serde_json::to_string(&serde_json::json!({ "v": text })).expect("json");
            let back: serde_json::Value = serde_json::from_str(&json).expect("json");
            assert_eq!(
                decimal::parse(back["v"].as_str().expect("text")).map(f64::to_bits),
                Some(v.to_bits())
            );
        }
    }
    for bad in ["", "nan", "inf", "-inf", "1e999", &"1".repeat(65)] {
        assert_eq!(decimal::parse(bad), None, "{bad}");
    }
}

fn catalogue() -> rusqlite::Connection {
    let conn = rusqlite::Connection::open_in_memory().expect("catalogue");
    super::super::sqlite::SqliteStore::migrate(&conn).expect("migrate");
    conn.execute_batch(
        "INSERT INTO libraries(id,name,kind,paths) VALUES(1,'l','movies','[]');
         INSERT INTO items(id,library_id,kind,title,sort_title) VALUES(1,1,'movie','t','t');
         INSERT INTO files(id,item_id,path,size,mtime) VALUES(1,1,'/a.mkv',10,1);",
    )
    .expect("file");
    conn
}

fn job(conn: &rusqlite::Connection, id: &str, identity: &str, state: &str, size: i64) {
    let payload =
        serde_json::json!({"file_id":1,"source_size":size,"source_mtime":1,"video_index":0,
        "probe_revision":1,"helper_identity":"a".repeat(64),"fit_version":"v"})
        .to_string();
    let owned = matches!(state, "running" | "cancelling");
    conn.execute(
        "INSERT INTO background_jobs(id,kind,payload_version,payload_json,dedupe_key,priority,state,not_before_ms,created_at_ms,updated_at_ms,revision,
          owner_node_id,owner_boot_id,claim_id,fence,lease_expires_ms)
         VALUES(?1,'dv_refit',1,?2,?3,0,?4,1,1,1,1,
          CASE WHEN ?5 THEN 'n' END,CASE WHEN ?5 THEN 'b' END,CASE WHEN ?5 THEN ?1 END,1,CASE WHEN ?5 THEN 99999999999 END)",
        rusqlite::params![id, payload, identity, state, owned],
    )
    .expect("job");
}

fn count(conn: &rusqlite::Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).expect("count")
}

/// Decision E: a failed or cancelled identity stays terminal after its job
/// row goes, and only a new job for the identity (a retry) lifts it.
#[test]
fn a_terminal_outcome_outlives_its_job_and_a_retry_lifts_it() {
    let conn = catalogue();
    job(&conn, "job-a", "dv-refit:a", "queued", 10);
    conn.execute(
        "UPDATE background_jobs SET state='cancelled',last_error_code=NULL WHERE id='job-a'",
        [],
    )
    .expect("user cancel");
    let outcome = |identity: &str| -> Option<String> {
        conn.query_row(
            "SELECT state FROM background_dv_refit_outcomes WHERE identity=?1",
            [identity],
            |row| row.get(0),
        )
        .ok()
    };
    assert_eq!(outcome("dv-refit:a").as_deref(), Some("cancelled"));
    conn.execute("DELETE FROM background_jobs WHERE id='job-a'", [])
        .expect("retention prunes the job row");
    assert_eq!(
        outcome("dv-refit:a").as_deref(),
        Some("cancelled"),
        "outlives the row"
    );
    job(&conn, "job-b", "dv-refit:b", "running", 10);
    conn.execute("UPDATE background_jobs SET state='failed',last_error_code='refit_failed',owner_node_id=NULL,owner_boot_id=NULL,claim_id=NULL,lease_expires_ms=NULL WHERE id='job-b'", [])
        .expect("attempts exhausted");
    assert_eq!(outcome("dv-refit:b").as_deref(), Some("failed"));
    let row: (i64, i64, String) = conn
        .query_row(
            "SELECT video_index,probe_revision,error_code FROM background_dv_refit_outcomes WHERE identity='dv-refit:b'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("identity recorded");
    assert_eq!(row, (0, 1, "refit_failed".into()));
    job(&conn, "job-a2", "dv-refit:a", "queued", 10);
    assert_eq!(
        outcome("dv-refit:a"),
        None,
        "a retry of the identity lifts it"
    );
    assert_eq!(
        outcome("dv-refit:b").as_deref(),
        Some("failed"),
        "only that identity"
    );
    // A yield or a retry back to queued is not terminal.
    job(&conn, "job-c", "dv-refit:c", "running", 10);
    conn.execute("UPDATE background_jobs SET state='queued',owner_node_id=NULL,owner_boot_id=NULL,claim_id=NULL,lease_expires_ms=NULL WHERE id='job-c'", [])
        .expect("yield");
    assert_eq!(outcome("dv-refit:c"), None);
}

/// Decision H: a changed source supersedes the file's jobs and drops its
/// tables and outcomes; a path change alone does not.
#[test]
fn a_changed_source_supersedes_its_jobs_and_keeps_nothing() {
    let conn = catalogue();
    job(&conn, "job-q", "dv-refit:q", "queued", 10);
    job(&conn, "job-r", "dv-refit:r", "running", 10);
    conn.execute(
        "INSERT INTO background_dv_refit_titles(file_id,curve_digest,job_id,source_size,source_mtime,video_index,probe_revision,helper_identity,fit_version,verdict,reason,gain,scene_count,frames,created_at_ms)
         VALUES(1,?1,'job-x',10,1,0,1,?1,'v','identity','r',NULL,0,0,1)",
        ["a".repeat(64)],
    )
    .expect("table");
    conn.execute("UPDATE files SET path='/b.mkv' WHERE id=1", [])
        .expect("rename");
    assert_eq!(
        count(&conn, "SELECT count(*) FROM background_dv_refit_titles"),
        1
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM background_jobs WHERE state IN ('queued','running')"
        ),
        2
    );
    conn.execute("UPDATE files SET size=11 WHERE id=1", [])
        .expect("source change");
    let states: Vec<(String, String)> = conn
        .prepare("SELECT state,last_error_code FROM background_jobs ORDER BY id")
        .expect("jobs")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("rows")
        .collect::<Result<_, _>>()
        .expect("states");
    assert_eq!(
        states,
        [
            ("cancelled".to_owned(), "source_changed".to_owned()),
            ("cancelling".to_owned(), "source_changed".to_owned())
        ]
    );
    assert_eq!(
        count(&conn, "SELECT count(*) FROM background_dv_refit_titles"),
        0
    );
    assert_eq!(
        count(&conn, "SELECT count(*) FROM background_dv_refit_outcomes"),
        0
    );
    // The running attempt settling later records only an identity of the
    // old source, which prune drops.
    conn.execute("UPDATE background_jobs SET state='cancelled',owner_node_id=NULL,owner_boot_id=NULL,claim_id=NULL,lease_expires_ms=NULL WHERE id='job-r'", [])
        .expect("settled");
    assert_eq!(
        count(&conn, "SELECT count(*) FROM background_dv_refit_outcomes"),
        1
    );
    conn.execute(
        "INSERT INTO background_job_commands(id,operation,request_json,result_json)
         VALUES('p','prune_dv_refit','{\"now_ms\":5}','{}')",
        [],
    )
    .expect("prune");
    assert_eq!(
        count(&conn, "SELECT count(*) FROM background_dv_refit_outcomes"),
        0
    );
    assert_eq!(
        count(&conn, "SELECT count(*) FROM background_job_commands"),
        0
    );
    conn.execute("DELETE FROM files WHERE id=1", [])
        .expect("file deleted");
}

const NOW_MS: i64 = 1_000_000_000_000;

/// Five files, each with a current curve table and tables superseded just
/// past, exactly at and just inside the seven-day retention, and long ago,
/// three scenes each; plus scenes whose table row is gone.
fn seed_curve_tables(conn: &rusqlite::Connection) {
    conn.execute_batch("INSERT INTO libraries(id,name,kind,paths) VALUES(1,'l','movies','[]');")
        .expect("library");
    let superseded = [
        None,
        Some(NOW_MS - RETAIN_SUPERSEDED_MS - 1),
        Some(NOW_MS - RETAIN_SUPERSEDED_MS),
        Some(NOW_MS - RETAIN_SUPERSEDED_MS + 1),
        Some(NOW_MS - 4 * RETAIN_SUPERSEDED_MS),
    ];
    for file in 1..=5_i64 {
        conn.execute(
            "INSERT INTO items(id,library_id,kind,title,sort_title) VALUES(?1,1,'movie','t','t')",
            [file],
        )
        .expect("item");
        conn.execute(
            "INSERT INTO files(id,item_id,path,size,mtime) VALUES(?1,?1,'/f'||?1,10,1)",
            [file],
        )
        .expect("file");
        for (table, at) in superseded.iter().enumerate() {
            let digest = format!("{:x}", file * 16 + table as i64).repeat(64)[..64].to_owned();
            conn.execute(
                "INSERT INTO background_dv_refit_titles(file_id,curve_digest,job_id,source_size,source_mtime,video_index,
                   probe_revision,helper_identity,fit_version,verdict,reason,gain,scene_count,frames,created_at_ms,superseded_at_ms)
                 VALUES(?1,?2,'job',10,1,0,1,?3,'v','identity','r',NULL,3,30,1,?4)",
                rusqlite::params![file, digest, "a".repeat(64), at],
            )
            .expect("title");
            for scene in 0..3 {
                conn.execute(
                    "INSERT INTO background_dv_refit_scenes(file_id,curve_digest,scene_index,first_frame,frames,first_pts,end_pts,
                       time_base,coefficients,reason,identity_error,fitted_error,gain)
                     VALUES(?1,?2,?3,?3*10,10,?3*10,?3*10+10,'1/24000',NULL,'r','0e0',NULL,NULL)",
                    rusqlite::params![file, digest, scene],
                )
                .expect("scene");
            }
        }
        conn.execute(
            "INSERT INTO background_dv_refit_scenes(file_id,curve_digest,scene_index,first_frame,frames,first_pts,end_pts,
               time_base,coefficients,reason,identity_error,fitted_error,gain)
             VALUES(?1,?2,0,0,10,0,10,'1/24000',NULL,'r','0e0',NULL,NULL)",
            rusqlite::params![file, "e".repeat(64)],
        )
        .expect("scene without a table");
    }
}

/// Every stored curve row, in a stable order.
fn curve_rows(conn: &rusqlite::Connection) -> Vec<String> {
    let mut rows = Vec::new();
    for sql in [
        "SELECT json_array(file_id,curve_digest,job_id,superseded_at_ms,scene_count) FROM background_dv_refit_titles ORDER BY file_id,curve_digest",
        "SELECT json_array(file_id,curve_digest,scene_index,first_frame,frames) FROM background_dv_refit_scenes ORDER BY file_id,curve_digest,scene_index",
    ] {
        let mut query = conn.prepare(sql).expect("curve rows");
        rows.extend(
            query
                .query_map([], |row| row.get::<_, String>(0))
                .expect("rows")
                .collect::<rusqlite::Result<Vec<_>>>()
                .expect("curve row"),
        );
    }
    rows
}

fn command(conn: &rusqlite::Connection, id: &str, operation: &str, request: &str, result: &str) {
    conn.execute(
        "INSERT INTO background_job_commands(id,operation,request_json,result_json) VALUES(?1,?2,?3,?4)",
        rusqlite::params![id, operation, request, result],
    )
    .unwrap_or_else(|error| panic!("{operation}: {error}"));
}

/// The version-2 prune and publish leave exactly the rows version 1 left:
/// the same tables and scenes go at the same retention boundary, and the
/// published table replaces the file's current one the same way.
#[test]
fn version_two_retention_deletes_the_rows_version_one_did() {
    let v1 = super::super::sqlite::SqliteStore::open_migrated_through(155).expect("v155");
    assert_eq!(version(&rows(&v1).expect("rows")).expect("v1"), Some(1));
    let v2 = super::super::sqlite::SqliteStore::open_migrated_through(156).expect("v156");
    verify_sqlite(&v2).expect("v2");
    for conn in [&v1, &v2] {
        seed_curve_tables(conn);
    }
    let seeded = curve_rows(&v1);
    assert_eq!(seeded, curve_rows(&v2));
    let prune = serde_json::json!({"now_ms": NOW_MS}).to_string();
    let publish = serde_json::json!({
        "now_ms": NOW_MS + 1,
        "token": {"job_id": "job-new"},
        "title": {
            "file_id": 2, "curve_digest": "f".repeat(64), "source_size": 10, "source_mtime": 1,
            "video_index": 0, "probe_revision": 1, "helper_identity": "a".repeat(64),
            "fit_version": "v", "verdict": "identity", "reason": "r", "gain": null,
            "scene_count": 1, "frames": 10,
        },
        "scenes": [{"first_frame": 0, "frames": 10, "first_pts": 0, "end_pts": 10,
            "time_base": "1/24000", "reason": "r", "identity_error": "0e0"}],
    })
    .to_string();
    let published =
        serde_json::json!({"outcome": "published", "job_id": "job-new", "result_ref": "ref"})
            .to_string();
    for conn in [&v1, &v2] {
        command(conn, "prune", "prune_dv_refit", &prune, "{}");
    }
    let pruned = curve_rows(&v1);
    assert_eq!(pruned, curve_rows(&v2), "prune");
    assert!(
        pruned.len() < seeded.len() && pruned.len() > 5 * 4,
        "the fixture expires some tables and keeps others"
    );
    // Republish after another week: the previous current table is
    // superseded, and everything already past the retention goes.
    let later = publish.replace(
        &format!("\"now_ms\":{}", NOW_MS + 1),
        &format!("\"now_ms\":{}", NOW_MS + 2 * RETAIN_SUPERSEDED_MS),
    );
    assert_ne!(later, publish);
    for conn in [&v1, &v2] {
        command(conn, "publish", "publish_dv_refit", &publish, &published);
        command(
            conn,
            "publish-later",
            "publish_dv_refit",
            &later,
            &published,
        );
    }
    assert_eq!(curve_rows(&v1), curve_rows(&v2), "publish");
    assert!(curve_rows(&v2).len() < pruned.len());
}

/// Planner statistics are node-local; the scene deletes seek the scene key
/// from the expired tables whatever they say.
#[test]
fn expired_scenes_are_deleted_by_key_under_any_statistics() {
    use super::super::apply_indexes::tests::{
        assert_no, current, plan, trigger_statements, with_stats,
    };
    const PRODUCTION: &str = "
     ('background_dv_refit_scenes',NULL,'53000'),
     ('background_dv_refit_scenes','sqlite_autoindex_background_dv_refit_scenes_1','53000 1300 1300 1'),
     ('background_dv_refit_titles',NULL,'42'),
     ('background_dv_refit_titles','sqlite_autoindex_background_dv_refit_titles_1','42 2 1')";
    // Scenes 25 times fewer than the production copy holds, each table
    // looking a third of them, and far more tables than scenes: a probe by
    // `(file_id, curve_digest) IN (...)` scans every scene under these.
    const ADVERSARIAL: &str = "
     ('background_dv_refit_scenes',NULL,'2120'),
     ('background_dv_refit_scenes','sqlite_autoindex_background_dv_refit_scenes_1','2120 707 707 1'),
     ('background_dv_refit_titles',NULL,'100000'),
     ('background_dv_refit_titles','sqlite_autoindex_background_dv_refit_titles_1','100000 1 1')";
    let conn = current();
    for (stats, rows) in [
        ("no statistics", ""),
        ("production", PRODUCTION),
        ("adversarial", ADVERSARIAL),
    ] {
        if !rows.is_empty() {
            with_stats(&conn, rows);
        }
        for trigger in ["background_dv_refit_prune", "background_dv_refit_publish"] {
            let statements = trigger_statements(&conn, trigger);
            let expired: Vec<_> = statements
                .iter()
                .filter(|sql| {
                    sql.starts_with("DELETE FROM background_dv_refit_scenes")
                        && sql.contains("superseded_at_ms")
                })
                .collect();
            assert_eq!(expired.len(), 1, "{trigger}: {statements:#?}");
            let detail = plan(&conn, expired[0]);
            assert!(
                detail.contains("SEARCH background_dv_refit_scenes USING INTEGER PRIMARY KEY (rowid=?)")
                    && detail.contains("SEARCH scene USING COVERING INDEX sqlite_autoindex_background_dv_refit_scenes_1 (file_id=? AND curve_digest=?)"),
                "{stats}: {trigger} does not reach expired scenes by key:\n{detail}"
            );
            assert_no(
                &detail,
                &format!("{stats}: {trigger}"),
                &["SCAN background_dv_refit_scenes", "SCAN scene", "AUTOMATIC"],
            );
        }
    }
}

/// A whole-title pass proves pairing only for the exact source, stream and
/// helper it ran on, and only when it paired every picture the title scan
/// counted. A pairing refusal is the title's recorded refusal; a content
/// refusal says nothing about pairing.
#[test]
fn a_title_record_proves_pairing_only_for_its_own_complete_source() {
    let helper = "a".repeat(64);
    let title = RefitTitle {
        file_id: 7,
        source_size: 100,
        source_mtime: 200,
        video_index: 0,
        probe_revision: 3,
        helper_identity: helper.clone(),
        fit_version: crate::transcode::dv_refit::FIT_VERSION.into(),
        curve_digest: "b".repeat(64),
        verdict: RefitVerdict::Identity,
        reason: Some("under the floor".into()),
        gain: None,
        scene_count: 1,
        frames: 48,
    };
    let proven = title.pairing(100, 200, 0, &helper, Some(48));
    assert!(matches!(proven, DvTitlePairing::Proven { .. }));
    let mut fitted = title.clone();
    fitted.verdict = RefitVerdict::Fitted;
    fitted.reason = None;
    assert_eq!(fitted.pairing(100, 200, 0, &helper, Some(48)), proven);
    for (size, mtime, stream, identity, frames) in [
        (101, 200, 0, helper.as_str(), Some(48)),
        (100, 201, 0, helper.as_str(), Some(48)),
        (100, 200, 1, helper.as_str(), Some(48)),
        (100, 200, 0, "other helper", Some(48)),
        (100, 200, 0, helper.as_str(), Some(49)),
        (100, 200, 0, helper.as_str(), None),
    ] {
        assert_eq!(
            title.pairing(size, mtime, stream, identity, frames),
            DvTitlePairing::Unproven,
            "{size} {mtime} {stream} {identity} {frames:?}"
        );
    }
    let mut other = title.clone();
    other.curve_digest = "c".repeat(64);
    assert_ne!(other.pairing(100, 200, 0, &helper, Some(48)), proven);

    // A quick fit records the title's whole frame count but decoded a sample.
    let mut quick = fitted;
    quick.fit_version = crate::transcode::dv_refit_quick::QUICK_FIT_VERSION.into();
    assert_eq!(
        quick.pairing(100, 200, 0, &helper, Some(48)),
        DvTitlePairing::Unproven
    );

    let mut refused = title;
    refused.verdict = RefitVerdict::Refused;
    refused.scene_count = 0;
    refused.frames = 0;
    refused.reason = Some(crate::transcode::dv_processing::el_pairing_refusal(
        "duplicate or missing EL",
    ));
    assert_eq!(
        refused.pairing(100, 200, 0, &helper, Some(48)),
        DvTitlePairing::Refused {
            reason: "duplicate or missing EL".into()
        }
    );
    assert_eq!(
        refused.pairing(101, 200, 0, &helper, Some(48)),
        DvTitlePairing::Unproven
    );
    refused.reason = Some("not FEL".into());
    assert_eq!(
        refused.pairing(100, 200, 0, &helper, Some(48)),
        DvTitlePairing::Unproven
    );
}
