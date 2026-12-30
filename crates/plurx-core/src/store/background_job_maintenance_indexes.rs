//! Indexes for the queue maintenance pass and the enqueue. Both backends
//! install the same statements: standalone SQLite as migration v168, Hiqlite
//! through an idempotent install step. The queue upkeep command
//! (`background_queue_upkeep`) names two of them and cannot run without them.
//!
//! One pass (`background_jobs_maintenance::MAINTENANCE_SQL`) runs a dozen
//! searches for work that is due, and normally finds little. Most read far
//! more waiters or jobs than they could change. That is quick while the rows
//! are in memory. On a voter that has to read them back from disk it held
//! every later apply.
//!
//! The indexes, not the maintenance trigger, carry the change on purpose:
//! `background_job_dispatch` refuses a catalogue whose dispatch triggers differ
//! from its own, so an edited trigger would stop an older voter from starting.

/// `state` leads wherever it can: without `sqlite_stat1`, which is how
/// standalone SQLite plans, an equality on `state` beats a range on the date.
///
/// - `background_job_waiters_retry_due`, `background_jobs_retry_due`: index
///   retry windows that have closed.
/// - `background_job_waiters_receipt_due`: expired receipts that may be
///   deleted, without the expired ones kept for their identity.
/// - `background_job_waiters_settled_at`: the pass re-ranks the jobs of the
///   waiters it has just settled, found by its own timestamp.
/// - `background_job_waiters_delivery`: open deliveries. A leading
///   `consumer_kind` took job-scoped lookups from `background_job_waiters_job`.
/// - `background_jobs_settled_at`: finished jobs by age, for enqueue. Its
///   trigger works out which finished jobs it could evict before it tests
///   whether the table is full, so every accepted enqueue read all of them.
///
/// Waiter deadlines have no index. One saved a tenth of a pass, only with
/// statistics, and moved the analysis viewer refresh off its primary key.
pub(crate) const SCHEMA: &str = "
CREATE INDEX background_job_waiters_retry_due ON background_job_waiters(state,retry_deadline_ms,request_scope,request_id) WHERE state='pending' AND retry_deadline_ms>0;
CREATE INDEX background_job_waiters_receipt_due ON background_job_waiters(state,receipt_expires_ms,request_scope,request_id) WHERE state IN ('succeeded','failed','cancelled') AND retain_identity=0;
CREATE INDEX background_job_waiters_settled_at ON background_job_waiters(updated_at_ms,job_id) WHERE state IN ('cancelled','failed');
CREATE INDEX background_job_waiters_delivery ON background_job_waiters(state,request_scope,request_id,consumer_ref,target_node_id) WHERE consumer_kind='background_delivery';
CREATE INDEX background_jobs_retry_due ON background_jobs(state,retry_deadline_ms,id) WHERE retry_deadline_ms>0;
CREATE INDEX background_jobs_settled_at ON background_jobs(state,updated_at_ms,id) WHERE state IN ('succeeded','failed','cancelled');
";

/// Each index's name and committed statement.
pub(crate) fn indexes() -> Vec<(&'static str, &'static str)> {
    SCHEMA
        .split(';')
        .map(str::trim)
        .filter(|sql| !sql.is_empty())
        .map(|sql| {
            let name = sql.split_whitespace().nth(2).expect("index name");
            (name, sql)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::sqlite::SqliteStore;
    use rusqlite::{Connection, StatementStatus};

    fn current(directory: &tempfile::TempDir) -> Connection {
        let path = directory.path().join("store.db");
        drop(SqliteStore::open(&path).expect("current standalone schema"));
        Connection::open(&path).expect("plan connection")
    }

    fn drop_indexes(conn: &Connection) {
        for (name, _) in indexes() {
            conn.execute_batch(&format!("DROP INDEX {name}"))
                .expect("plan without v168");
        }
    }

    /// The statements inside every trigger, with row references bound. Some
    /// cannot stand alone; the callers count the ones that plan.
    fn trigger_statements(conn: &Connection, name: &str) -> Vec<String> {
        let mut triggers = conn
            .prepare("SELECT sql FROM sqlite_master WHERE type='trigger' AND name GLOB ?1")
            .expect("trigger catalogue");
        let bodies: Vec<String> = triggers
            .query_map([name], |row| row.get(0))
            .expect("trigger rows")
            .collect::<rusqlite::Result<_>>()
            .expect("trigger text");
        let row_reference = bind_row_references(&["NEW.", "OLD."]);
        bodies
            .iter()
            .flat_map(|sql| {
                let body = &sql[sql.find("BEGIN").expect("trigger body") + 5
                    ..sql.rfind("END").expect("trigger end")];
                let code = body
                    .lines()
                    .map(|line| line.split("--").next().unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join("\n");
                code.split(';')
                    .map(|statement| row_reference(statement.trim()))
                    .filter(|statement| statement.contains("background_job"))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Replace each `NEW.column` or `OLD.column` with one bound parameter.
    fn bind_row_references(prefixes: &'static [&'static str]) -> impl Fn(&str) -> String {
        move |statement| {
            let mut text = statement.to_owned();
            for prefix in prefixes {
                while let Some(start) = text.find(prefix) {
                    let column = start + prefix.len();
                    let end = text[column..]
                        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .map_or(text.len(), |length| column + length);
                    text.replace_range(start..end, "?1");
                }
            }
            text
        }
    }

    fn plan(conn: &Connection, sql: &str) -> Option<Vec<String>> {
        let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).ok()?;
        let values = vec![r#"{"now_ms":1}"#; statement.parameter_count()];
        let lines = statement
            .query_map(rusqlite::params_from_iter(values), |row| row.get(3))
            .ok()?
            .collect::<rusqlite::Result<_>>()
            .ok()?;
        Some(lines)
    }

    /// Finished waiters, none of them due, on one job that is running.
    fn seed(conn: &Connection, from: i64, to: i64) {
        conn.execute_batch(&format!(
            "PRAGMA foreign_keys=OFF;
             INSERT OR IGNORE INTO background_jobs(id,kind,payload_version,payload_json,dedupe_key,priority,
                 state,owner_node_id,owner_boot_id,claim_id,fence,revision,lease_expires_ms,
                 not_before_ms,created_at_ms,updated_at_ms)
             VALUES('job','library_scan',1,'{{}}','job',1,'running','node','boot','claim',1,1,9000000,0,1,1);
             WITH RECURSIVE n(i) AS (VALUES({from}) UNION ALL SELECT i+1 FROM n WHERE i<{to})
             INSERT INTO background_job_waiters(request_scope,request_id,request_digest,job_id,
                 consumer_kind,consumer_ref,priority,state,receipt_expires_ms,retain_identity,
                 created_at_ms,updated_at_ms)
             SELECT 'user:1',printf('%08d',i),'digest','job','library',i,1,
                 CASE i%3 WHEN 0 THEN 'succeeded' WHEN 1 THEN 'failed' ELSE 'cancelled' END,
                 9000000,i%2,1,1 FROM n;"
        ))
        .expect("seed finished waiters");
    }

    fn pass_steps(conn: &Connection) -> i32 {
        let mut statement = conn
            .prepare(crate::store::background_jobs_maintenance::MAINTENANCE_SQL)
            .expect("maintenance command");
        let mut rows = statement
            .query([r#"{"command_id":"pass","now_ms":1000}"#])
            .expect("maintenance pass");
        while rows.next().expect("maintenance result").is_some() {}
        drop(rows);
        statement.get_status(StatementStatus::VmStep)
    }

    /// Voters plan with statistics, standalone SQLite without them.
    fn statistics(conn: &Connection, wanted: bool) {
        if wanted {
            conn.execute_batch("ANALYZE").expect("statistics");
        }
    }

    #[test]
    fn a_pass_with_nothing_due_reads_less_of_the_finished_backlog() {
        for analyzed in [false, true] {
            let directory = tempfile::tempdir().expect("owned fixture");
            let conn = current(&directory);
            seed(&conn, 1, 400);
            statistics(&conn, analyzed);
            let small = pass_steps(&conn);
            seed(&conn, 401, 6_400);
            statistics(&conn, analyzed);
            let large = pass_steps(&conn);
            let waiters: i64 = conn
                .query_row(
                    "SELECT count(*) FROM background_job_waiters WHERE updated_at_ms=1",
                    [],
                    |row| row.get(0),
                )
                .expect("untouched waiters");
            assert_eq!(waiters, 6_400, "the pass must find nothing due");
            drop_indexes(&conn);
            let control = pass_steps(&conn);
            assert!(
                control - small > 4 * (large - small),
                "statistics {analyzed}: 6000 more finished waiters cost {small} -> {large} \
                 VM steps, and {control} without v168"
            );
        }
    }

    /// VM steps of one accepted enqueue, rolled back.
    fn enqueue_steps(conn: &Connection) -> i32 {
        let body = serde_json::json!({
            "id": "new", "dedupe_key": "new", "priority": 1, "not_before_ms": 1000,
            "now_ms": 1000, "attempt_limit": 5,
            "payload": {"kind": "artifact_verify", "artifact_key": "artifact", "target_node_id": "node"},
            "request": {"scope": "probe", "request_id": "new", "request_digest": "digest",
                "consumer_kind": "library", "consumer_ref": "1", "priority": 1,
                "receipt_expires_ms": 9_000_000, "retain_identity": false},
        })
        .to_string();
        conn.execute_batch("SAVEPOINT enqueue").expect("savepoint");
        let mut statement = conn
            .prepare(crate::store::background_jobs::ENQUEUE_SQL)
            .expect("enqueue command");
        let result: String = statement
            .query_row([body], |row| row.get(0))
            .expect("enqueue result");
        assert!(result.contains("accepted"), "{result}");
        let steps = statement.get_status(StatementStatus::VmStep);
        drop(statement);
        conn.execute_batch("ROLLBACK TO enqueue; RELEASE enqueue")
            .expect("roll back the enqueue");
        steps
    }

    #[test]
    fn an_enqueue_does_not_read_every_finished_job() {
        let directory = tempfile::tempdir().expect("owned fixture");
        let conn = current(&directory);
        conn.execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<6000)
             INSERT INTO background_jobs(id,kind,payload_version,payload_json,dedupe_key,priority,state,
                 not_before_ms,created_at_ms,updated_at_ms)
             SELECT 'old'||i,'library_scan',1,'{}','old'||i,1,'succeeded',0,1,i FROM n;",
        )
        .expect("seed finished jobs");
        let with = enqueue_steps(&conn);
        drop_indexes(&conn);
        let without = enqueue_steps(&conn);
        assert!(
            without > with * 4,
            "an enqueue beside 6000 finished jobs took {with} VM steps, {without} without v168"
        );
    }

    #[test]
    fn maintenance_and_enqueue_use_every_index() {
        for analyzed in [false, true] {
            let directory = tempfile::tempdir().expect("owned fixture");
            let conn = current(&directory);
            seed(&conn, 1, 6_400);
            conn.execute_batch(
                "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<3000)
                 INSERT INTO background_jobs(id,kind,payload_version,payload_json,dedupe_key,priority,state,
                     not_before_ms,created_at_ms,updated_at_ms)
                 SELECT 'old'||i,'library_scan',1,'{}','old'||i,1,
                     CASE WHEN i%3=0 THEN 'queued' ELSE 'succeeded' END,0,1,1 FROM n;",
            )
            .expect("seed jobs");
            statistics(&conn, analyzed);
            let plans: Vec<String> = [
                "job_dispatch_background_job_maintenance_command",
                "job_dispatch_background_job_enqueue_command",
            ]
            .iter()
            .flat_map(|name| trigger_statements(&conn, name))
            .filter_map(|sql| plan(&conn, &sql))
            .flatten()
            .collect();
            assert_eq!(indexes().len(), 6);
            for (name, _) in indexes() {
                assert!(
                    plans
                        .iter()
                        .any(|line| line.split_whitespace().any(|word| word == name)),
                    "statistics {analyzed}: no statement uses {name}: {plans:#?}"
                );
            }
        }
    }

    /// A lookup of one job's waiters or of one request must keep its key. With
    /// `consumer_kind` leading, the delivery index took two of the first kind;
    /// an index on waiter deadlines took the second kind once it had
    /// statistics.
    #[test]
    fn no_keyed_waiter_lookup_is_lost() {
        let directory = tempfile::tempdir().expect("owned fixture");
        let conn = current(&directory);
        let mut statements = trigger_statements(&conn, "*");
        statements.retain(|sql| sql.contains("background_job_waiters"));
        statements.extend(
            conn.prepare(
                "SELECT 'SELECT * FROM '||name FROM sqlite_master
                  WHERE type='view' AND sql LIKE '%background_job_waiters%'",
            )
            .expect("views over the queue")
            .query_map([], |row| row.get::<_, String>(0))
            .expect("view rows")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("view names"),
        );
        let keyed = || -> Vec<Option<usize>> {
            statements
                .iter()
                .map(|sql| {
                    plan(&conn, sql).map(|lines| {
                        lines
                            .iter()
                            .filter(|line| {
                                line.contains("background_job_waiters_job (job_id=?")
                                    || line.contains(
                                        "sqlite_autoindex_background_job_waiters_1 (request_scope=? AND request_id=?",
                                    )
                            })
                            .count()
                    })
                })
                .collect()
        };
        let plain = keyed();
        // Clearing statistics would leave their row estimates behind, so the
        // control without them runs before any exist.
        conn.execute_batch("SAVEPOINT control").expect("savepoint");
        drop_indexes(&conn);
        let without = keyed();
        conn.execute_batch("ROLLBACK TO control; RELEASE control")
            .expect("restore v168");
        seed(&conn, 1, 6_400);
        statistics(&conn, true);
        let analyzed = keyed();
        drop_indexes(&conn);
        let analyzed_without = keyed();
        assert!(
            without.iter().flatten().filter(|count| **count > 0).count() >= 20,
            "the guard lost sight of the keyed lookups: {without:?}"
        );
        for (index, sql) in statements.iter().enumerate() {
            assert!(
                plain[index] >= without[index],
                "v168 took a keyed lookup from {sql}"
            );
            assert!(
                analyzed[index] >= analyzed_without[index],
                "with statistics, v168 took a keyed lookup from {sql}"
            );
        }
    }
}
