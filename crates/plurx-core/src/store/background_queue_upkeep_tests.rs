use super::*;
use crate::store::background_job_dispatch;
use crate::store::background_jobs_maintenance::MAINTENANCE_SQL;
use crate::store::sqlite::SqliteStore;
use rusqlite::{Connection, OptionalExtension, StatementStatus};

const DAY: i64 = 86_400_000;
const NOW: i64 = 1_000 * DAY;

fn current(directory: &tempfile::TempDir, name: &str) -> Connection {
    let path = directory.path().join(name);
    drop(SqliteStore::open(&path).expect("current standalone schema"));
    let conn = Connection::open(&path).expect("queue connection");
    conn.execute_batch("PRAGMA foreign_keys=OFF")
        .expect("the fixture has no source rows");
    conn
}

fn request(now: i64) -> String {
    serde_json::json!({"command_id": "pass", "now_ms": now}).to_string()
}

fn candidates(conn: &Connection, now: i64) -> Option<String> {
    let request = candidates_request("pass", now).to_string();
    conn.query_row(CANDIDATES_SQL, [request], |row| row.get(0))
        .optional()
        .expect("due rows")
}

fn run(conn: &Connection, sql: &str, request: &str) -> i32 {
    let mut statement = conn.prepare(sql).expect("pass");
    let result: String = statement
        .query_row([request], |row| row.get(0))
        .expect("pass result");
    assert_eq!(result, "{}");
    statement.get_status(StatementStatus::VmStep)
}

/// Every row a pass can change, in one order.
fn queue(conn: &Connection) -> Vec<String> {
    [
        "SELECT json_array('job',id,state,priority,revision,failed_attempts,last_error_code,owner_node_id,claim_id,lease_expires_ms,updated_at_ms) FROM background_jobs ORDER BY id",
        "SELECT json_array('waiter',request_scope,request_id,state,last_error_code,updated_at_ms) FROM background_job_waiters ORDER BY request_scope,request_id",
        "SELECT json_array('attempt',job_id,fence) FROM background_job_attempts ORDER BY job_id,fence",
        "SELECT json_array('command',id) FROM queue_upkeep_commands",
        "SELECT json_array('command',id) FROM background_job_maintenance_commands",
        "SELECT json_array('prediction',request_id,state,updated_at_ms) FROM background_predictions ORDER BY request_id",
    ]
    .iter()
    .flat_map(|sql| {
        let mut statement = conn.prepare(sql).expect("queue rows");
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .expect("queue rows")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("queue row")
    })
    .collect()
}

/// Jobs in every state, most with waiters in a mix of states and dates, so
/// that each search of a pass has rows that are due and rows that are not.
fn seed(conn: &Connection, jobs: i64, finished: i64, receipts: i64, attempts: i64) {
    // Enough attempts each that some have sixteen newer ones.
    let attempted = (attempts / 40).max(20);
    conn.execute_batch(&format!(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<{jobs})
         INSERT INTO background_jobs(id,kind,payload_version,payload_json,dedupe_key,priority,state,
             owner_node_id,owner_boot_id,claim_id,fence,revision,lease_expires_ms,failed_attempts,attempt_limit,
             retry_deadline_ms,not_before_ms,created_at_ms,updated_at_ms)
         SELECT printf('job%06d',i),CASE WHEN i%7=0 THEN 'fragment_index_build' ELSE 'library_scan' END,1,
             json_object('cache_key',i),'job'||i,i%4,s.state,
             CASE WHEN s.held THEN 'node' END,CASE WHEN s.held THEN 'boot' END,CASE WHEN s.held THEN 'claim'||i END,
             i%5+1,1,CASE WHEN s.held THEN {NOW}+(i%3-1)*1000 END,i%5,5,
             CASE WHEN i%11=0 THEN {NOW}-i ELSE 0 END,0,1,{NOW}-i
         FROM n JOIN (SELECT 0 AS k,'queued' AS state,0 AS held UNION ALL SELECT 1,'running',1
             UNION ALL SELECT 2,'cancelling',1 UNION ALL SELECT 3,'queued',0) s ON s.k=i%4;
         WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<{finished})
         INSERT INTO background_jobs(id,kind,payload_version,payload_json,dedupe_key,priority,state,
             not_before_ms,created_at_ms,updated_at_ms)
         SELECT printf('old%06d',i),'library_scan',1,'{{}}','old'||i,1,
             CASE i%3 WHEN 0 THEN 'succeeded' WHEN 1 THEN 'failed' ELSE 'cancelled' END,
             0,1,{NOW}-(i%14)*{DAY} FROM n;
         WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<{jobs}*2)
         INSERT INTO background_job_waiters(request_scope,request_id,request_digest,job_id,consumer_kind,
             consumer_ref,target_node_id,priority,state,deadline_ms,retry_deadline_ms,receipt_expires_ms,
             retain_identity,created_at_ms,updated_at_ms)
         SELECT CASE i%3 WHEN 0 THEN 'user:1' ELSE 'internal' END,printf('open%06d',i),'digest',
             printf('job%06d',(i%({jobs}*2/3))+1),
             CASE WHEN i%13=0 THEN 'background_delivery' ELSE 'library' END,
             printf('job%06d',i%{jobs}+1),'node',i%4,
             CASE i%5 WHEN 0 THEN 'awaiting_hydration' WHEN 4 THEN 'cancelled' ELSE 'pending' END,
             CASE i%4 WHEN 0 THEN {NOW}-i WHEN 1 THEN {NOW}+i END,
             CASE WHEN i%17=0 THEN {NOW}-i ELSE 0 END,{NOW}+(i%9-4)*{DAY},i%2,1,{NOW}-i FROM n;
         WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<{receipts})
         INSERT INTO background_job_waiters(request_scope,request_id,request_digest,job_id,consumer_kind,
             consumer_ref,priority,state,receipt_expires_ms,retain_identity,created_at_ms,updated_at_ms)
         SELECT CASE i%10 WHEN 0 THEN 'user:2' ELSE 'internal' END,printf('done%06d',i),'digest',
             printf('old%06d',i%max({finished},1)+1),'library',i,1,
             CASE i%3 WHEN 0 THEN 'succeeded' WHEN 1 THEN 'failed' ELSE 'cancelled' END,
             {NOW}+9*{DAY},i%4=0,1,{NOW}-i-{DAY} FROM n;
         WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<{attempts})
         INSERT INTO background_job_attempts(job_id,fence,owner_node_id,owner_boot_id,claim_id,
             started_at_ms,finished_at_ms,outcome,resolve_until_ms)
         SELECT printf('job%06d',i%{attempted}+1),i/{attempted}+100,'node','boot','attempt'||i,1,{NOW}-i,'failed',
             {NOW}+(i%5-3)*1000 FROM n;"
    ))
    .expect("seed the queue");
    // The last twenty jobs have no waiter above. Here each waits only for a
    // prediction that expires in one of the first passes, so a pass that
    // retires the prediction must also find the job it orphans. Import records
    // keep some of the other jobs nobody waits for.
    conn.execute_batch(&format!(
        "WITH RECURSIVE n(i) AS (VALUES({jobs}-19) UNION ALL SELECT i+1 FROM n WHERE i<{jobs})
         INSERT INTO background_job_waiters(request_scope,request_id,request_digest,job_id,consumer_kind,
             consumer_ref,priority,state,receipt_expires_ms,retain_identity,created_at_ms,updated_at_ms)
         SELECT 'subtitle',printf('guess%06d',i),'digest',printf('job%06d',i),'library',i,1,'pending',
             {NOW}+9*{DAY},0,1,{NOW} FROM n;
         WITH RECURSIVE n(i) AS (VALUES({jobs}-19) UNION ALL SELECT i+1 FROM n WHERE i<{jobs})
         INSERT INTO background_predictions(request_id,file_id,request_json,expires_ms,state,created_at_ms,updated_at_ms)
         SELECT printf('guess%06d',i),i,'{{}}',{NOW}+(i%5)*700,'pending',1,{NOW} FROM n;
         INSERT INTO background_predictions(request_id,file_id,request_json,expires_ms,state,created_at_ms,updated_at_ms)
         VALUES ('forgotten',1,'{{}}',1,'retired',1,{NOW}-8*{DAY});
         WITH RECURSIVE n(i) AS (VALUES({jobs}*2/3+1) UNION ALL SELECT i+1 FROM n WHERE i<{jobs}-20)
         INSERT INTO background_job_legacy(legacy_key,kind,snapshot_json,state)
         SELECT 'import'||i,'fragment_index_build',json_object('cache_key',i),'awaiting_import'
         FROM n WHERE i%7=0;"
    ))
    .expect("seed predictions and import records");
}

/// The old pass on one database, the new pass on its twin, until both settle.
fn same_passes(jobs: i64, finished: i64, receipts: i64, attempts: i64, analyzed: bool) {
    let directory = tempfile::tempdir().expect("owned fixture");
    let first = current(&directory, "first.db");
    let second = current(&directory, "second.db");
    for conn in [&first, &second] {
        seed(conn, jobs, finished, receipts, attempts);
        if analyzed {
            conn.execute_batch("ANALYZE").expect("statistics");
        }
    }
    let mut changed = 0;
    for pass in 0..12 {
        // The later passes move the clock past more deadlines and leases.
        let now = NOW + pass * 700;
        let before = queue(&first);
        run(&first, MAINTENANCE_SQL, &request(now));
        let due = candidates(&second, now).expect("the command is installed");
        run(&second, UPKEEP_SQL, &due);
        let (expected, actual) = (queue(&first), queue(&second));
        if let Some(row) =
            (0..expected.len().max(actual.len())).find(|&row| expected.get(row) != actual.get(row))
        {
            panic!(
                "pass {pass}, statistics {analyzed}: {:?} became {:?}",
                expected.get(row),
                actual.get(row)
            );
        }
        changed += i32::from(before != expected);
    }
    assert!(changed > 3, "only {changed} passes had work");
    let count = |sql: &str| -> i64 {
        second
            .query_row(sql, [], |row| row.get(0))
            .expect("count rows")
    };
    assert_eq!(
        count("SELECT count(*) FROM background_predictions WHERE state='pending' OR request_id='forgotten'"),
        0
    );
    let orphaned = count(
        "SELECT count(*) FROM background_job_waiters waiter JOIN background_jobs job ON job.id=waiter.job_id
         WHERE waiter.request_scope='subtitle' AND waiter.state='cancelled' AND job.state='cancelled'",
    );
    assert!(orphaned > 0, "no job lost its only waiter to a prediction");
    let kept = count(
        "SELECT count(*) FROM background_job_legacy import JOIN background_jobs job
           ON json_extract(job.payload_json,'$.cache_key')=json_extract(import.snapshot_json,'$.cache_key')
         WHERE job.kind='fragment_index_build' AND job.state='queued'",
    );
    assert!(kept > 0, "no import record kept its job");
}

#[test]
fn a_told_pass_changes_the_same_rows_as_a_searching_one() {
    for analyzed in [false, true] {
        same_passes(900, 400, 300, 600, analyzed);
    }
}

#[test]
fn a_told_pass_changes_the_same_rows_above_both_caps() {
    same_passes(300, 9_000, 15_500, 600, true);
}

/// More due rows than the reader hands over, and enough attempts (39,872) for
/// their size limit.
#[test]
fn a_told_pass_changes_the_same_rows_when_the_lists_are_full() {
    same_passes(4_000, 400, 300, 40_100, true);
}

/// A replica can lag behind the write, so any candidate may be out of date.
#[test]
fn candidates_that_are_not_due_change_nothing() {
    let directory = tempfile::tempdir().expect("owned fixture");
    let conn = current(&directory, "store.db");
    seed(&conn, 300, 100, 100, 600);
    for pass in 0..20 {
        let due = candidates(&conn, NOW + pass).expect("the command is installed");
        run(&conn, UPKEEP_SQL, &due);
    }
    let settled = queue(&conn);
    let list = |sql: &str| -> serde_json::Value {
        let text: String = conn
            .query_row(sql, [], |row| row.get(0))
            .expect("every key");
        serde_json::from_str(&text).expect("key list")
    };
    let waiters = list(
        "SELECT json_group_array(json_array(request_scope,request_id)) FROM background_job_waiters",
    );
    let mut jobs = list("SELECT json_group_array(id) FROM background_jobs");
    jobs.as_array_mut().expect("job list").extend([
        "unknown".into(),
        "job000001".into(),
        "job000001".into(),
    ]);
    let everything = serde_json::json!({
        "command_id": "pass", "now_ms": NOW + 19, "expired_waiters": waiters, "orphan_jobs": jobs,
        "old_attempts": list("SELECT json_group_array(json_array(job_id,fence)) FROM background_job_attempts"),
        "pressure_receipts": waiters,
    })
    .to_string();
    run(&conn, UPKEEP_SQL, &everything);
    assert_eq!(queue(&conn), settled);
}

/// More candidates than one page still change one page.
#[test]
fn a_told_pass_keeps_the_page_limit() {
    let directory = tempfile::tempdir().expect("owned fixture");
    let conn = current(&directory, "store.db");
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<400)
         INSERT INTO background_jobs(id,kind,payload_version,payload_json,dedupe_key,priority,state,
             not_before_ms,created_at_ms,updated_at_ms)
         SELECT printf('job%06d',i),'library_scan',1,'{}','job'||i,1,'queued',0,1,1 FROM n;",
    )
    .expect("queued jobs nobody waits for");
    let jobs: String = conn
        .query_row(
            "SELECT json_group_array(id) FROM background_jobs",
            [],
            |row| row.get(0),
        )
        .expect("job list");
    let told = format!(r#"{{"command_id":"pass","now_ms":{NOW},"orphan_jobs":{jobs}}}"#);
    run(&conn, UPKEEP_SQL, &told);
    let cancelled: (i64, String) = conn
        .query_row(
            "SELECT count(*),max(id) FROM background_jobs WHERE state='cancelled'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("cancelled jobs");
    assert_eq!(cancelled, (128, "job000128".to_owned()));
}

/// Open work that is not due, below both caps.
fn seed_open(conn: &Connection, from: i64, to: i64) {
    conn.execute_batch(&format!(
        "WITH RECURSIVE n(i) AS (VALUES({from}) UNION ALL SELECT i+1 FROM n WHERE i<{to})
         INSERT INTO background_jobs(id,kind,payload_version,payload_json,dedupe_key,priority,state,
             not_before_ms,created_at_ms,updated_at_ms)
         SELECT printf('job%06d',i),'library_scan',1,'{{}}','job'||i,1,
             CASE WHEN i%4=0 THEN 'succeeded' ELSE 'queued' END,0,1,{NOW} FROM n;
         WITH RECURSIVE n(i) AS (VALUES({from}) UNION ALL SELECT i+1 FROM n WHERE i<{to})
         INSERT INTO background_job_waiters(request_scope,request_id,request_digest,job_id,consumer_kind,
             consumer_ref,priority,state,deadline_ms,receipt_expires_ms,retain_identity,created_at_ms,updated_at_ms)
         SELECT 'internal',printf('%06d',i),'digest',printf('job%06d',i),'library',i,1,
             CASE WHEN i%4=0 THEN 'succeeded' ELSE 'pending' END,{NOW}+{DAY},{NOW}+{DAY},0,1,{NOW} FROM n;"
    ))
    .expect("open work");
}

#[test]
fn a_pass_with_nothing_due_does_not_read_the_queue() {
    for analyzed in [false, true] {
        let directory = tempfile::tempdir().expect("owned fixture");
        let conn = current(&directory, "store.db");
        let mut cost = Vec::new();
        for (from, to) in [(1, 400), (401, 6_400)] {
            seed_open(&conn, from, to);
            if analyzed {
                conn.execute_batch("ANALYZE").expect("statistics");
            }
            let before = queue(&conn);
            let due = candidates(&conn, NOW).expect("the command is installed");
            let told = run(&conn, UPKEEP_SQL, &due);
            let searching = run(&conn, MAINTENANCE_SQL, &request(NOW));
            assert_eq!(queue(&conn), before, "nothing was due");
            cost.push((told, searching));
        }
        let [(small, _), (large, searching)] = cost[..] else {
            unreachable!("two sizes")
        };
        assert!(
            large < small + 200 && searching > large * 20,
            "statistics {analyzed}: {small} -> {large} VM steps, {searching} for the search"
        );
    }
}

/// The table's other triggers are the first command's, word for word, in the
/// same order. SQLite gives same-event triggers no documented order, so only
/// equal installs keep them equal.
#[test]
fn the_other_upkeep_triggers_are_the_first_commands() {
    let first: Vec<String> = background_job_dispatch::SCHEMA
        .split("-- next statement")
        .filter(|sql| {
            sql.split("BEGIN")
                .next()
                .is_some_and(|head| head.contains("background_job_maintenance_commands"))
        })
        .map(|sql| {
            sql[sql.find("CREATE ").expect("statement")..]
                .trim()
                .trim_end_matches(';')
                .replace(
                    "background_job_maintenance_commands",
                    "queue_upkeep_commands",
                )
                .replacen("TRIGGER job_dispatch_", "TRIGGER queue_upkeep_", 1)
        })
        .collect();
    let objects = objects();
    assert_eq!(objects.len(), 8);
    assert_eq!(first.len(), objects.len());
    let (_, name, _) = objects[objects.len() - 1];
    assert_eq!(name, "queue_upkeep_command", "the pass itself is last");
    for (expected, (_, name, actual)) in first.iter().zip(&objects[..objects.len() - 1]) {
        assert_eq!(expected, actual, "{name}");
    }
}

/// An older binary compares the dispatch catalogue when it starts, and must
/// still find its own.
#[test]
fn the_startup_check_does_not_see_the_upkeep_command() {
    let directory = tempfile::tempdir().expect("owned fixture");
    let conn = current(&directory, "store.db");
    background_job_dispatch::verify_sqlite(&conn).expect("dispatch catalogue");
    let mut statement = conn
        .prepare(background_job_dispatch::SHAPE_SQL)
        .expect("checked objects");
    let checked: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .expect("checked objects")
        .collect::<rusqlite::Result<_>>()
        .expect("checked names");
    for (_, name, sql) in objects() {
        assert!(!checked.iter().any(|checked| checked == name), "{name}");
        let installed: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name=?1",
                [name],
                |row| row.get(0),
            )
            .expect("installed object");
        assert_eq!(installed, sql, "the install check compares this text");
    }
}

/// The first command is used unless the whole command, and both indexes it
/// names, are installed word for word.
#[test]
fn an_incomplete_command_is_not_used() {
    let directory = tempfile::tempdir().expect("owned fixture");
    let conn = current(&directory, "store.db");
    assert!(candidates(&conn, NOW).is_some());
    for older in [
        "DROP TABLE queue_upkeep_commands",
        "DROP TRIGGER queue_upkeep_command",
        "DROP TRIGGER queue_upkeep_command;
         CREATE TRIGGER queue_upkeep_command AFTER INSERT ON queue_upkeep_commands BEGIN SELECT 1; END",
        "DROP INDEX background_job_waiters_settled_at",
        "DROP INDEX background_jobs_settled_at;
         CREATE INDEX background_jobs_settled_at ON background_jobs(updated_at_ms)",
    ] {
        conn.execute_batch(&format!("SAVEPOINT older; {older}"))
            .expect("an older catalogue");
        assert_eq!(candidates(&conn, NOW), None, "{older}");
        conn.execute_batch("ROLLBACK TO older; RELEASE older")
            .expect("the current catalogue");
    }
}
