//! Additive title-job extension; both stores install and verify the same SQL.
use crate::error::StoreError;
use std::sync::LazyLock;
pub(crate) const SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name GLOB 'dv_title_jobs_*' AND sql IS NOT NULL ORDER BY name";
pub(crate) const MARKER_SQL: &str =
    "SELECT count(*) AS count FROM dv_title_jobs_schema WHERE singleton=1 AND version=4";
/// The title extension generation this binary installs (`MARKER_SQL`).
pub(crate) const VERSION: i64 = 4;
const DEPENDENCIES: &str = "CREATE TABLE files(id INTEGER PRIMARY KEY,path TEXT,size INTEGER,mtime INTEGER,video_codec TEXT,dv_profile INTEGER,dv_rpu_present INTEGER,probe_json TEXT,scanned_at INTEGER); CREATE TABLE background_jobs(id TEXT,kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT,owner_node_id TEXT,owner_boot_id TEXT,claim_id TEXT,lease_expires_ms INTEGER,result_ref TEXT,updated_at_ms INTEGER); CREATE TABLE background_job_commands(id TEXT,operation TEXT,request_json TEXT,result_json TEXT); CREATE TABLE background_job_waiters(job_id TEXT,state TEXT,result_ref TEXT,updated_at_ms INTEGER,consumer_kind TEXT,consumer_ref TEXT);";
#[cfg(feature = "hiqlite-store")]
pub(crate) fn migration_statements(version: Option<i64>) -> Vec<String> {
    use super::dv_title_jobs::{MIGRATION_V2, MIGRATION_V3, MIGRATION_V4, SCHEMA_V2};
    let migrations: &[&str] = match version {
        None => &[SCHEMA_V2, MIGRATION_V3, MIGRATION_V4],
        Some(1) => &[MIGRATION_V2, MIGRATION_V3, MIGRATION_V4],
        Some(2) => &[MIGRATION_V3, MIGRATION_V4],
        Some(3) => &[MIGRATION_V4],
        _ => unreachable!("validated title schema version"),
    };
    migrations
        .iter()
        .flat_map(|migration| migration.split("-- next statement"))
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
    let conn = rusqlite::Connection::open_in_memory().expect("title schema fixture");
    conn.execute_batch(DEPENDENCIES)
        .expect("title schema dependencies");
    conn.execute_batch(super::dv_title_jobs::SCHEMA_V2)
        .expect("title schema");
    conn.execute_batch(super::dv_title_jobs::MIGRATION_V3)
        .expect("scanner authority migration");
    conn.execute_batch(super::dv_title_jobs::MIGRATION_V4)
        .expect("prepare request migration");
    rows(&conn).expect("title schema shape")
});
static V3_SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("title v3 fixture");
    conn.execute_batch(DEPENDENCIES).expect("dependencies");
    conn.execute_batch(super::dv_title_jobs::SCHEMA_V2)
        .expect("v2 schema");
    conn.execute_batch(super::dv_title_jobs::MIGRATION_V3)
        .expect("v3 schema");
    rows(&conn).expect("v3 shape")
});
static V2_SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("title v2 fixture");
    conn.execute_batch(DEPENDENCIES).expect("dependencies");
    conn.execute_batch(super::dv_title_jobs::SCHEMA_V2)
        .expect("v2 schema");
    rows(&conn).expect("v2 shape")
});
static LEGACY_SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("legacy title fixture");
    conn.execute_batch(DEPENDENCIES).expect("dependencies");
    conn.execute_batch(super::dv_title_jobs::SCHEMA_V1)
        .expect("legacy schema");
    rows(&conn).expect("legacy shape")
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
        Ok(Some(VERSION))
    } else if canonical(shape) == canonical(&V3_SHAPE) {
        Ok(Some(3))
    } else if canonical(shape) == canonical(&V2_SHAPE) {
        Ok(Some(2))
    } else if canonical(shape) == canonical(&LEGACY_SHAPE) {
        Ok(Some(1))
    } else {
        Err(StoreError::Migration(
            "title jobs schema partial or incompatible".into(),
        ))
    }
}
pub(crate) fn verify_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if version(&rows(conn)?)? != Some(VERSION)
        || conn.query_row(MARKER_SQL, [], |row| row.get::<_, i64>(0))? != 1
    {
        return Err(StoreError::Migration(
            "title jobs schema/marker missing".into(),
        ));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn title_job_schema_refuses_partial_shape_and_has_backend_parity() {
        let conn = rusqlite::Connection::open_in_memory().expect("fixture");
        conn.execute_batch(DEPENDENCIES).expect("dependencies");
        conn.execute_batch(super::super::dv_title_jobs::SCHEMA_V2)
            .expect("install v2");
        conn.execute_batch(super::super::dv_title_jobs::MIGRATION_V3)
            .expect("upgrade");
        conn.execute_batch(super::super::dv_title_jobs::MIGRATION_V4)
            .expect("upgrade to v4");
        verify_sqlite(&conn).expect("complete");
        #[cfg(feature = "hiqlite-store")]
        {
            let replica = rusqlite::Connection::open_in_memory().expect("replica");
            replica.execute_batch(DEPENDENCIES).expect("dependencies");
            for sql in migration_statements(None) {
                replica.execute_batch(&sql).expect("replica statement");
            }
            assert_eq!(
                rows(&conn).expect("SQLite schema shape"),
                rows(&replica).expect("replica schema shape")
            );
        }
        conn.execute_batch("DROP TRIGGER dv_title_jobs_file_update")
            .expect("partial fixture");
        assert!(verify_sqlite(&conn).is_err());
    }

    #[test]
    fn title_generation_guard_refuses_legacy_rotation_and_preserves_aggregate_provenance() {
        let conn = rusqlite::Connection::open_in_memory().expect("fixture");
        conn.execute_batch(DEPENDENCIES).expect("dependencies");
        conn.execute_batch(super::super::dv_title_jobs::SCHEMA_V2)
            .expect("v2 schema");
        conn.execute_batch(
            r#"
INSERT INTO files VALUES(1,'/media/movie.mkv',100,1,'hevc',7,1,
 '{"plurx_dv_title_v1":{"complete":true}}',1);
UPDATE dv_title_jobs_demand SET scanner_digest='old';
"#,
        )
        .expect("published legacy title");
        conn.execute_batch(super::super::dv_title_jobs::MIGRATION_V3)
            .expect("v3 schema");

        let demand = || {
            conn.query_row(
            "SELECT revision,scanner_digest,scanner_generation,aggregate_revision FROM dv_title_jobs_demand",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<i64>>(3)?)),
        ).expect("title demand")
        };
        assert_eq!(demand(), (1, "old".into(), 0, Some(1)));

        let rotate = |request| {
            conn.execute(
                r#"INSERT INTO background_job_commands VALUES('bind','bind_dv_title',?1,
             '{"previous_revision":1,"revision":2,"file_id":1,"rotate":true}')"#,
                [request],
            )
        };
        assert_eq!(
            rotate(r#"{"scanner":"new"}"#).expect("legacy bind skips"),
            0
        );
        let carried = conn
            .execute("UPDATE dv_title_jobs_demand SET scanner_digest='new'", [])
            .expect("legacy carry-forward skips conflicting bindings");
        assert_eq!(carried, 0, "legacy worker can still look for other work");
        assert_eq!(demand(), (1, "old".into(), 0, Some(1)));

        rotate(r#"{"scanner":"new","generation":1}"#).expect("ordered bind");
        assert_eq!(demand(), (2, "new".into(), 1, None));
        let repeat_bind = conn.execute(
            r#"INSERT INTO background_job_commands VALUES('bind','bind_dv_title','{"scanner":"new"}',
                '{"previous_revision":2,"revision":2,"file_id":1,"rotate":false}')"#,
            [],
        ).expect("legacy worker skips retained aggregate");
        assert_eq!(repeat_bind, 0, "legacy worker must not claim and reuse");

        let complete: bool = conn
            .query_row(
                "SELECT json_extract(probe_json,'$.plurx_dv_title_v1.complete') FROM files",
                [],
                |r| r.get(0),
            )
            .expect("retained publication");
        assert!(complete);
    }

    #[test]
    fn title_v2_repairs_only_current_pending_outbox_and_preserves_migration_parity() {
        let conn = rusqlite::Connection::open_in_memory().expect("fixture");
        conn.execute_batch(DEPENDENCIES).expect("dependencies");
        conn.execute_batch(super::super::dv_title_jobs::SCHEMA_V1)
            .expect("legacy schema");
        assert_eq!(
            version(&rows(&conn).expect("shape")).expect("legacy"),
            Some(1)
        );
        for (id, size) in [(1, 100), (2, 101), (3, 100)] {
            let doc=serde_json::json!({"plurx_dv_fel_requests_v3":{"recipe":{"identity":"recipe","source_size":size,"source_mtime":1}}}).to_string();
            conn.execute(
                "INSERT INTO files VALUES(?1,'/media/title.mkv',100,1,'hevc',7,1,?2,1)",
                rusqlite::params![id, doc],
            )
            .expect("source");
        }
        let cancelled: i64 = conn
            .query_row(
                "SELECT revision FROM dv_title_jobs_demand WHERE file_id=3",
                [],
                |r| r.get(0),
            )
            .expect("cancelled revision");
        conn.execute("INSERT INTO background_jobs(id,kind,state,payload_json) VALUES('cancelled','dv_title_scan','cancelled',?1)",
            [serde_json::json!({"probe_revision":cancelled}).to_string()]).expect("manual cancellation authority");
        conn.execute("UPDATE dv_title_jobs_demand SET terminal=1", [])
            .expect("stranded legacy demands");
        conn.execute_batch(super::super::dv_title_jobs::MIGRATION_V2)
            .expect("upgrade");
        assert_eq!(
            version(&rows(&conn).expect("title v2 schema shape")).expect("title v2 version"),
            Some(2)
        );
        let mut query = conn
            .prepare("SELECT terminal FROM dv_title_jobs_demand ORDER BY file_id")
            .expect("query");
        let states = query
            .query_map([], |r| r.get::<_, i64>(0))
            .expect("states")
            .collect::<Result<Vec<_>, _>>()
            .expect("states");
        assert_eq!(
            states,
            vec![0, 1, 1],
            "only source-current, noncancelled pending recipes reopen"
        );
        #[cfg(feature = "hiqlite-store")]
        {
            let replica = rusqlite::Connection::open_in_memory().expect("replica");
            replica.execute_batch(DEPENDENCIES).expect("dependencies");
            replica
                .execute_batch(super::super::dv_title_jobs::SCHEMA_V1)
                .expect("v1");
            for sql in migration_statements(Some(1)) {
                replica
                    .execute_batch(&sql)
                    .expect("replica upgrade statement");
            }
            conn.execute_batch(super::super::dv_title_jobs::MIGRATION_V3)
                .expect("v3");
            conn.execute_batch(super::super::dv_title_jobs::MIGRATION_V4)
                .expect("v4");
            assert_eq!(
                rows(&replica).expect("replica shape"),
                rows(&conn).expect("sqlite shape")
            );
        }
    }

    #[test]
    fn title_source_only_update_and_schema_replay_cannot_reseed_stale_facts() {
        for recursive in [false, true] {
            let conn = rusqlite::Connection::open_in_memory().expect("fixture");
            conn.pragma_update(None, "recursive_triggers", recursive)
                .expect("trigger mode");
            conn.execute_batch(DEPENDENCIES).expect("dependencies");
            conn.execute_batch(
                "INSERT INTO files VALUES(1,'/media/movie.mkv',100,1,'hevc',7,1,'{}',1);",
            )
            .expect("pre-migration probed source");
            conn.execute_batch(super::super::dv_title_jobs::SCHEMA_V2)
                .expect("initial seed");
            let revision: i64 = conn
                .query_row("SELECT revision FROM dv_title_jobs_demand", [], |r| {
                    r.get(0)
                })
                .expect("one initial demand");
            conn.execute_batch("UPDATE files SET size=101 WHERE id=1")
                .expect("source changed without fresh probe");
            conn.execute_batch(super::super::dv_title_jobs::SCHEMA_V2)
                .expect("idempotent migration replay");
            let count: i64 = conn
                .query_row("SELECT count(*) FROM dv_title_jobs_demand", [], |r| {
                    r.get(0)
                })
                .expect("no stale demand");
            assert_eq!(count, 0, "recursive_triggers={recursive}");
            conn.execute_batch("UPDATE files SET probe_json='{}',scanned_at=scanned_at WHERE id=1")
                .expect("fresh ordinary probe, even with identical facts");
            let fresh: i64 = conn
                .query_row("SELECT revision FROM dv_title_jobs_demand", [], |r| {
                    r.get(0)
                })
                .expect("fresh demand");
            assert!(fresh > revision);
        }
    }

    #[test]
    fn title_probe_intent_is_order_independent_in_both_recursive_trigger_modes() {
        for recursive in [false, true] {
            for reverse_after_order in [false, true] {
                let conn = rusqlite::Connection::open_in_memory().expect("fixture");
                conn.pragma_update(None, "recursive_triggers", recursive)
                    .expect("trigger mode");
                conn.execute_batch(DEPENDENCIES).expect("dependencies");
                conn.execute_batch(super::super::dv_title_jobs::SCHEMA_V2)
                    .expect("schema");
                if reverse_after_order {
                    let source_cleanup: String = conn
                        .query_row(
                            "SELECT sql FROM sqlite_master WHERE name='dv_title_jobs_file_update'",
                            [],
                            |r| r.get(0),
                        )
                        .expect("source trigger definition");
                    conn.execute_batch("DROP TRIGGER dv_title_jobs_file_update")
                        .expect("change creation order");
                    conn.execute_batch(&source_cleanup)
                        .expect("recreate after probe trigger");
                }
                conn.execute_batch(
                    "INSERT INTO files VALUES(1,'/media/movie.mkv',100,1,'hevc',7,1,'{}',1)",
                )
                .expect("probed file");
                let revision = || {
                    conn.query_row::<i64, _, _>(
                        "SELECT revision FROM dv_title_jobs_demand WHERE file_id=1",
                        [],
                        |r| r.get(0),
                    )
                    .expect("one demand")
                };
                let mut previous = revision();
                for source_update in ["size=size", "size=size+1,mtime=mtime+1,path=path||'x'"] {
                    conn.execute_batch("UPDATE files SET probe_json=json_set(probe_json,'$.plurx_dv_title_v1',json('{\"schema\":1}')); UPDATE dv_title_jobs_demand SET scanner_digest='scanner',terminal=1")
                        .expect("aggregate and terminal fixture");
                    // Explicit publication with byte-identical facts and timestamp.
                    conn.execute_batch(&format!("UPDATE files SET {source_update},probe_json=probe_json,scanned_at=scanned_at WHERE id=1"))
                        .expect("fresh ordinary publication");
                    let fresh = revision();
                    assert!(
                        fresh > previous,
                        "recursive={recursive}, reverse={reverse_after_order}"
                    );
                    assert_eq!(
                        conn.query_row::<i64, _, _>(
                            "SELECT terminal FROM dv_title_jobs_demand WHERE file_id=1",
                            [],
                            |r| r.get(0)
                        )
                        .expect("terminal"),
                        0
                    );
                    let aggregate: Option<String> = conn
                        .query_row(
                            "SELECT json_extract(probe_json,'$.plurx_dv_title_v1') FROM files",
                            [],
                            |r| r.get(0),
                        )
                        .expect("aggregate");
                    assert!(aggregate.is_none());
                    previous = fresh;
                }
                conn.execute_batch("UPDATE files SET size=size+1 WHERE id=1")
                    .expect("source-only invalidation");
                for field in [
                    "chapters",
                    "plurx_hevc_parameter_sets",
                    "plurx_content_encoding",
                ] {
                    for _ in 0..2 {
                        conn.execute_batch(&format!("UPDATE files SET probe_json=json_set(probe_json,'$.{field}',json('{{}}')) WHERE id=1"))
                            .expect("changed then identical decoration");
                        assert_eq!(
                            conn.query_row::<i64, _, _>(
                                "SELECT count(*) FROM dv_title_jobs_demand",
                                [],
                                |r| r.get(0)
                            )
                            .expect("no stale demand"),
                            0
                        );
                    }
                }
                conn.execute_batch("UPDATE files SET scanned_at=scanned_at WHERE id=1")
                    .expect("ordinary facts for changed source");
                assert!(revision() > previous);
            }
        }
    }

    #[test]
    fn title_command_marker_prevents_nested_attach_invalidation_in_both_trigger_modes() {
        for recursive in [false, true] {
            let conn = rusqlite::Connection::open_in_memory().expect("fixture");
            conn.pragma_update(None, "recursive_triggers", recursive)
                .expect("trigger mode");
            conn.execute_batch(DEPENDENCIES).expect("dependencies");
            conn.execute_batch(super::super::dv_title_jobs::SCHEMA_V2)
                .expect("schema");
            conn.execute_batch(
                "INSERT INTO files VALUES(1,'/media/movie.mkv',100,1,'hevc',7,1,'{}',1);",
            )
            .expect("probed source");
            let revision: i64 = conn
                .query_row("SELECT revision FROM dv_title_jobs_demand", [], |r| {
                    r.get(0)
                })
                .expect("demand");
            conn.execute_batch(
                r#"INSERT INTO background_job_commands VALUES('attach','publish_dv_title',
                '{"output":{"file_id":1,"stats":{"schema":1}},"now_ms":1}',
                '{"outcome":"published","file_id":1}');"#,
            )
            .expect("nested attach");
            let after: i64 = conn
                .query_row("SELECT revision FROM dv_title_jobs_demand", [], |r| {
                    r.get(0)
                })
                .expect("same demand");
            assert_eq!(after, revision, "recursive_triggers={recursive}");
            let attached: i64 = conn
                .query_row(
                    "SELECT json_extract(probe_json,'$.plurx_dv_title_v1.schema') FROM files",
                    [],
                    |r| r.get(0),
                )
                .expect("aggregate not removed by nested invalidation");
            assert_eq!(attached, 1);
            let commands: i64 = conn
                .query_row("SELECT count(*) FROM background_job_commands", [], |r| {
                    r.get(0)
                })
                .expect("command consumed");
            assert_eq!(commands, 0);
            conn.execute_batch("UPDATE files SET mtime=2 WHERE id=1")
                .expect("source-only supersession");
            let aggregate: Option<String> = conn
                .query_row(
                    "SELECT json_extract(probe_json,'$.plurx_dv_title_v1') FROM files",
                    [],
                    |r| r.get(0),
                )
                .expect("aggregate query");
            assert!(aggregate.is_none(), "recursive_triggers={recursive}");
        }
    }

    fn v3_store() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().expect("fixture");
        conn.execute_batch(DEPENDENCIES).expect("dependencies");
        conn.execute_batch(super::super::dv_title_jobs::SCHEMA_V2)
            .expect("v2 schema");
        conn.execute_batch(super::super::dv_title_jobs::MIGRATION_V3)
            .expect("v3 schema");
        conn
    }

    #[test]
    fn title_v4_upgrade_preserves_demand_rows_and_has_backend_parity() {
        let conn = v3_store();
        conn.execute_batch(
            "INSERT INTO files VALUES(1,'/media/movie.mkv',100,1,'hevc',7,1,'{}',1);
             UPDATE dv_title_jobs_demand SET scanner_digest='scanner',scanner_generation=2,terminal=1;",
        )
        .expect("settled v3 title");
        assert_eq!(version(&rows(&conn).expect("shape")).expect("v3"), Some(3));
        let before = || {
            conn.query_row(
                "SELECT revision,file_id,scanner_digest,scanner_generation,terminal FROM dv_title_jobs_demand",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                },
            )
            .expect("demand row")
        };
        let row = before();
        conn.execute_batch(super::super::dv_title_jobs::MIGRATION_V4)
            .expect("v4 upgrade");
        verify_sqlite(&conn).expect("v4 shape and marker");
        assert_eq!(before(), row, "the upgrade keeps every demand row");
        let request: Option<i64> = conn
            .query_row(
                "SELECT prepare_until_ms FROM dv_title_jobs_demand",
                [],
                |r| r.get(0),
            )
            .expect("prepare column");
        assert_eq!(request, None);
        assert!(
            conn.execute("UPDATE dv_title_jobs_demand SET prepare_until_ms=0", [])
                .is_err(),
            "an expiry is a positive instant"
        );
        #[cfg(feature = "hiqlite-store")]
        {
            let upgraded = v3_store();
            for sql in migration_statements(Some(3)) {
                upgraded.execute_batch(&sql).expect("replica v4 statement");
            }
            let fresh = rusqlite::Connection::open_in_memory().expect("replica");
            fresh.execute_batch(DEPENDENCIES).expect("dependencies");
            for sql in migration_statements(None) {
                fresh.execute_batch(&sql).expect("replica install");
            }
            let shape = rows(&conn).expect("SQLite shape");
            assert_eq!(rows(&upgraded).expect("upgraded replica shape"), shape);
            assert_eq!(rows(&fresh).expect("fresh replica shape"), shape);
        }
    }

    #[test]
    fn title_prepare_request_rides_rotation_and_ends_at_publication_or_settlement() {
        let conn = v3_store();
        conn.execute_batch(super::super::dv_title_jobs::MIGRATION_V4)
            .expect("v4");
        conn.execute_batch(
            "INSERT INTO files VALUES(1,'/media/movie.mkv',100,1,'hevc',7,1,'{}',1);
             UPDATE dv_title_jobs_demand SET scanner_digest='old',scanner_generation=1,prepare_until_ms=500;",
        )
        .expect("requested title");
        let demand = || {
            conn.query_row(
                "SELECT revision,scanner_digest,prepare_until_ms,aggregate_revision FROM dv_title_jobs_demand",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                    ))
                },
            )
            .expect("title demand")
        };
        assert_eq!(demand(), (1, "old".into(), Some(500), None));
        conn.execute(
            r#"INSERT INTO background_job_commands VALUES('bind','bind_dv_title',
             '{"scanner":"new","generation":2}',
             '{"previous_revision":1,"revision":2,"file_id":1,"rotate":true,"prepare_until_ms":500}')"#,
            [],
        )
        .expect("rotating bind");
        assert_eq!(
            demand(),
            (2, "new".into(), Some(500), None),
            "rotation keeps the viewer's request"
        );
        conn.execute_batch(
            r#"INSERT INTO background_job_commands VALUES('publish','publish_dv_title',
             '{"output":{"file_id":1,"stats":{"schema":1}},"now_ms":1}',
             '{"outcome":"published","file_id":1}');"#,
        )
        .expect("publication");
        assert_eq!(
            demand(),
            (2, "new".into(), None, Some(2)),
            "publication answers the request"
        );
        conn.execute_batch(
            "UPDATE dv_title_jobs_demand SET prepare_until_ms=600;
             UPDATE dv_title_jobs_demand SET terminal=1;",
        )
        .expect("settlement");
        assert_eq!(demand().2, None, "a settled title holds no request");
    }
}
