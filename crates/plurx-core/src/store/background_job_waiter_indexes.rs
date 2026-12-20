//! Waiters by the consumer they serve. Both backends install the same
//! statement: standalone SQLite as migration v165, Hiqlite through an
//! idempotent install step. No query names the index, so a voter that has not
//! installed it yet plans the same rows the slow way instead of failing to
//! prepare.

/// Waiters by consumer reference, consumer kind and state. These replicated
/// writes find their waiters by the consumer, not the job:
///
/// - exact FEL publication settles the `playback_qualification` waiters whose
///   reference is the published identity (`dv_title_jobs.rs`);
/// - `background_offline_package_changed` and `_deleted` cancel the pending
///   `offline_preparation` waiters of the package that changed.
///
/// Before, both range-scanned every waiter in the state they name through
/// `background_job_waiters_retention`, so each apply grew with the open
/// backlog of every other consumer. The hot-copy pressure read's artwork
/// demand lookup scanned the whole table once per artwork location.
///
/// The reference leads. Standalone SQLite plans without `sqlite_stat1`, and a
/// leading `consumer_kind` (a handful of values) looked cheaper there than
/// `background_job_waiters_job` to job-scoped probes that also name a kind and
/// a state list, which then walked every waiter of that kind. Every statement
/// this index serves binds the reference.
pub(crate) const CONSUMER_INDEX: &str = "CREATE INDEX background_job_waiters_consumer ON background_job_waiters(consumer_ref,consumer_kind,state)";

/// The index name, for the replicated installer's same-transaction replace.
#[cfg(feature = "hiqlite-store")]
pub(crate) const CONSUMER_INDEX_NAME: &str = "background_job_waiters_consumer";

#[cfg(test)]
mod tests {
    /// Copy one committed statement out of its source file, so a later edit to
    /// the statement is planned here too.
    fn committed(source: &str, start: &str, end: &str) -> String {
        let at = source
            .find(start)
            .unwrap_or_else(|| panic!("committed statement moved: {start}"));
        let tail = &source[at..];
        let stop = tail
            .find(end)
            .unwrap_or_else(|| panic!("committed statement ends: {start}"));
        assert_eq!(
            source.matches(start).count(),
            1,
            "ambiguous committed statement: {start}"
        );
        tail[..stop].to_owned()
    }

    /// The consumer-addressed waiter statements seek
    /// `background_job_waiters_consumer` (v165), with and without the retained
    /// production copy's statistics. Without v165 the writes range-scanned
    /// every waiter in their state and the artwork demand read scanned the
    /// table; the control plans them with the index dropped and must still
    /// show that, or the test proves nothing.
    #[test]
    fn consumer_addressed_waiter_statements_seek_the_consumer_index() {
        use crate::store::sqlite::SqliteStore;
        // `sqlite_stat1` for the waiter table: ANALYZE of the retained
        // production copy with this index built on it (15,268 waiters).
        const COPY_STATISTICS: &str = "ANALYZE;
            DELETE FROM sqlite_stat1;
            INSERT INTO sqlite_stat1(tbl, idx, stat) VALUES
                ('background_job_waiters', 'background_job_waiters_retention', '15268 3054 1'),
                ('background_job_waiters', 'background_job_waiters_job', '15268 1 1'),
                ('background_job_waiters', 'sqlite_autoindex_background_job_waiters_1', '15268 478 1'),
                ('background_job_waiters', 'background_job_waiters_consumer', '15268 2 2 2');
            ANALYZE sqlite_master;";
        let fel = committed(
            include_str!("dv_title_jobs.rs"),
            "UPDATE background_job_waiters SET state='succeeded',\n result_ref='dv-fel:'",
            "\"#",
        );
        let schema = include_str!("background_jobs_schema.sql");
        let changed = committed(
            schema,
            "UPDATE background_job_waiters SET state = 'cancelled', updated_at_ms = MAX(updated_at_ms, NEW.updated_at * 1000)\n    WHERE consumer_kind = 'offline_preparation' AND consumer_ref = NEW.id",
            ";",
        )
        .replace("NEW.updated_at", "?2")
        .replace("NEW.id", "?3");
        let deleted = committed(
            schema,
            "UPDATE background_job_waiters SET state = 'cancelled'\n    WHERE consumer_kind = 'offline_preparation' AND consumer_ref = OLD.id",
            ";",
        )
        .replace("OLD.id", "?3");
        let artwork = committed(
            include_str!("background_jobs_preparation.rs"),
            "SELECT MAX(waiter.updated_at_ms) FROM background_job_waiters waiter\n  WHERE waiter.consumer_kind = 'artwork' AND waiter.consumer_ref = location.artifact_key",
            ")\n",
        )
        .replace("location.artifact_key", "?4");
        let statements = [fel, changed, deleted, artwork];
        assert!(
            statements.iter().all(|sql| !sql.contains("NEW.")
                && !sql.contains("OLD.")
                && !sql.contains("location.")),
            "a statement reads a column this test does not bind: {statements:?}"
        );
        let directory = tempfile::tempdir().expect("owned plan fixture");
        let path = directory.path().join("store.db");
        drop(SqliteStore::open(&path).expect("current standalone schema"));
        let conn = rusqlite::Connection::open(&path).expect("plan connection");
        let plans = || -> Vec<String> {
            statements
                .iter()
                .map(|sql| {
                    let sql = sql.replace("$1", "?1");
                    let mut statement = conn
                        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                        .expect("plan");
                    let count = statement.parameter_count();
                    let values: [&dyn rusqlite::ToSql; 4] =
                        [&r#"{"identity":"fel"}"#, &1_i64, &"package", &"artwork"];
                    let lines = statement
                        .query_map(rusqlite::params_from_iter(&values[..count]), |row| {
                            row.get::<_, String>(3)
                        })
                        .expect("plan rows")
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .expect("plan details");
                    // The outer waiter access is the first line that names the table.
                    lines
                        .into_iter()
                        .find(|line| {
                            line.contains("background_job_waiters") || line.contains(" waiter")
                        })
                        .expect("waiter access")
                })
                .collect()
        };
        let control = || {
            conn.execute_batch("SAVEPOINT control; DROP INDEX background_job_waiters_consumer;")
                .expect("plan the control without v165");
            let control = plans();
            conn.execute_batch("ROLLBACK TO control; RELEASE control;")
                .expect("restore v165");
            control
        };
        let without = plans();
        let control_without = control();
        conn.execute_batch(COPY_STATISTICS)
            .expect("load the copy's statistics");
        let with = plans();
        let control_with = control();
        for control in [&control_without, &control_with] {
            assert!(
                control.iter().all(|line| !line.contains("(consumer_ref=")),
                "the control must not seek by consumer: {control:?}"
            );
        }
        for plans in [&without, &with] {
            assert_eq!(plans.len(), 4);
            for (index, line) in plans.iter().enumerate() {
                let keys = if index == 3 {
                    "(consumer_ref=? AND consumer_kind=?)"
                } else {
                    "(consumer_ref=? AND consumer_kind=? AND state=?)"
                };
                assert!(
                    line.contains("INDEX background_job_waiters_consumer ") && line.ends_with(keys),
                    "statement {index} must seek its consumer's waiters: {line}"
                );
            }
        }
    }

    /// v165 moves no other waiter plan on a database without statistics,
    /// which is how standalone SQLite always plans. Every view over the
    /// waiters and the M7 maintenance authority's job-scoped probes plan the
    /// same with the index as without it. A leading `consumer_kind` failed
    /// this: kind-and-state probes left `background_job_waiters_job` for a
    /// walk over every waiter of the kind.
    #[test]
    fn consumer_index_moves_no_job_scoped_plan_without_statistics() {
        use crate::store::sqlite::SqliteStore;
        let directory = tempfile::tempdir().expect("owned plan fixture");
        let path = directory.path().join("store.db");
        drop(SqliteStore::open(&path).expect("current standalone schema"));
        let conn = rusqlite::Connection::open(&path).expect("plan connection");
        let stats: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='sqlite_stat1'",
                [],
                |row| row.get(0),
            )
            .expect("statistics table probe");
        assert_eq!(stats, 0, "this guard plans without statistics");
        let mut statements: Vec<String> = conn
            .prepare(
                "SELECT 'SELECT * FROM ' || name FROM sqlite_master
                 WHERE type='view' AND sql LIKE '%background_job_waiters%' ORDER BY name",
            )
            .expect("views over the waiters")
            .query_map([], |row| row.get(0))
            .expect("view rows")
            .collect::<rusqlite::Result<_>>()
            .expect("view names");
        assert!(
            statements.len() >= 3,
            "views over the waiters moved: {statements:?}"
        );
        let authority = committed(
            include_str!("dv_m7_receipts.rs"),
            "WITH input AS (SELECT json($1) AS body), owned AS (",
            "\n)\n\"#",
        )
        .replace("__TITLE_JOB_OWNS__", "1");
        statements.push(format!("{authority}\n) SELECT id FROM owned"));
        let plans = || -> Vec<Vec<String>> {
            statements
                .iter()
                .map(|sql| {
                    let mut statement = conn
                        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                        .unwrap_or_else(|error| panic!("plan {sql}: {error}"));
                    let count = statement.parameter_count();
                    let values: [&dyn rusqlite::ToSql; 1] =
                        [&r#"{"token":{"job_id":"j"},"now_ms":1}"#];
                    statement
                        .query_map(rusqlite::params_from_iter(&values[..count]), |row| {
                            row.get::<_, String>(3)
                        })
                        .expect("plan rows")
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .expect("plan details")
                })
                .collect()
        };
        let with = plans();
        conn.execute_batch("DROP INDEX background_job_waiters_consumer;")
            .expect("plan without v165");
        let without = plans();
        assert!(
            without
                .last()
                .expect("authority plan")
                .iter()
                .any(|line| line.contains("background_job_waiters_job")),
            "the authority's probes seek by job: {without:?}"
        );
        for ((sql, with), without) in statements.iter().zip(&with).zip(&without) {
            assert_eq!(with, without, "v165 moved the plan of {sql}");
        }
    }
}
