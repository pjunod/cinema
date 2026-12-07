//! The terminal history sweep against the definition it replaces, its work,
//! its plans and its shape, on the full SQLite migration chain.
use super::super::apply_indexes::tests::{
    assert_no, current, plan, seed_catalogue, trigger_statements, with_stats,
};
use super::*;
use rusqlite::{params, Connection, StatementStatus};
use std::collections::BTreeSet;

/// A request row: everything the candidate predicate reads.
struct Request<'a> {
    id: String,
    file_id: i64,
    size: i64,
    mtime: i64,
    component: &'a str,
    pipeline: &'a str,
    generation: String,
    target: &'a str,
    force: i64,
    state: &'a str,
    updated: i64,
}

fn insert(conn: &Connection, r: &Request<'_>) {
    conn.prepare_cached(
        "INSERT INTO analysis_requests(request_id,file_id,source_size,source_mtime,component,pipeline_version,\
           requested_generation,force_rebuild,target_node_id,state,not_before_ms,created_at_ms,updated_at_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,1,1,?11)",
    )
    .expect("request insert")
    .execute(params![
            r.id,
            r.file_id,
            r.size,
            r.mtime,
            r.component,
            r.pipeline,
            r.generation,
            r.force,
            r.target,
            r.state,
            r.updated
    ])
    .unwrap_or_else(|error| panic!("request {}: {error}", r.id));
}

/// Files 1..=20 with size 10·id and mtime id; files 21 and 22 do not exist.
fn seed_files(conn: &Connection) {
    conn.execute_batch(
        "INSERT INTO libraries(id,name,kind,paths) VALUES(1,'Films','movies','[\"/films\"]');",
    )
    .expect("library");
    for id in 1..=20 {
        conn.execute(
            "INSERT INTO items(id,library_id,kind,title,sort_title) VALUES(?1,1,'movie','t','t')",
            [id],
        )
        .expect("item");
        conn.execute(
            "INSERT INTO files(id,item_id,path,size,mtime) VALUES(?1,?1,'/films/'||?1,?2,?1)",
            params![id, 10 * id],
        )
        .expect("file");
    }
}

/// A deterministic mix of every kind of row the predicate distinguishes:
/// current and superseded terminal history (with `updated_at_ms` ties
/// decided by `request_id`), forced rebuilds, stale and deleted sources, and
/// active requests that would be candidates if they were terminal.
fn seed_mixed_history(conn: &Connection, count: u64) {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |bound: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % bound
    };
    for index in 0..count {
        let file_id = 1 + next(22) as i64;
        let stale = next(10) == 0;
        let state = [
            "queued",
            "running",
            "submitted",
            "ready",
            "failed",
            "cancelled",
        ][next(6) as usize];
        // Active requests are unique per identity, and forced ones per
        // source: give each its own generation and no forced flag.
        let active = matches!(state, "queued" | "running" | "submitted");
        insert(
            conn,
            &Request {
                id: format!("{:016x}-{index:04}", next(u64::MAX)),
                file_id,
                size: 10 * file_id + i64::from(stale),
                mtime: file_id,
                component: ["fragment_index", "skip_markers"][next(2) as usize],
                pipeline: ["p1", "p2"][next(2) as usize],
                generation: if active {
                    format!("active-{index}")
                } else {
                    format!("g{}", next(3))
                },
                target: ["node-a", "node-b"][next(2) as usize],
                force: i64::from(!active && next(8) == 0),
                state,
                updated: next(12) as i64,
            },
        );
    }
}

fn ids(conn: &Connection, sql: &str) -> BTreeSet<String> {
    conn.prepare(sql)
        .expect("id query")
        .query_map([], |row| row.get(0))
        .expect("ids")
        .collect::<rusqlite::Result<_>>()
        .expect("id rows")
}

/// The candidates the replaced trigger's own predicate selects when
/// `fired` transitions, taken from the published trigger text.
fn legacy_candidates(conn: &Connection, fired: &str) -> BTreeSet<String> {
    let legacy = legacy_trigger();
    let start = legacy
        .find("SELECT candidate.request_id FROM analysis_requests candidate")
        .expect("legacy candidate query");
    let end = start
        + legacy[start..]
            .find("\n        ORDER BY")
            .expect("legacy candidate order");
    let query = legacy[start..end].replace("NEW.request_id", &format!("'{fired}'"));
    ids(conn, &query)
}

fn fire(conn: &Connection, request: &str) -> i32 {
    let mut statement = conn
        .prepare_cached("UPDATE analysis_requests SET state = state WHERE request_id = ?1")
        .expect("terminal transition");
    assert_eq!(statement.execute([request]).expect("transition"), 1);
    let steps = statement.get_status(StatementStatus::VmStep);
    statement.reset_status(StatementStatus::VmStep);
    steps
}

fn cursor(conn: &Connection) -> (String, String, Option<String>) {
    conn.query_row(
        "SELECT after_request_id, window_after, window_through FROM analysis_history_sweep WHERE id=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .expect("cursor")
}

/// Enough firings to complete one cursor cycle delete exactly the set the
/// replaced trigger's predicate defines (without its 8192 floor), never the
/// request that fired, and never anything outside that set along the way.
#[test]
fn a_full_cursor_cycle_deletes_exactly_the_legacy_candidates() {
    let conn = current();
    seed_files(&conn);
    seed_mixed_history(&conn, 700);
    // The request that fires is itself a candidate (a forced rebuild): the
    // sweep must leave it.
    insert(
        &conn,
        &Request {
            id: "8000000000000000-fired".into(),
            file_id: 3,
            size: 30,
            mtime: 3,
            component: "fragment_index",
            pipeline: "p1",
            generation: "g0".into(),
            target: "node-a",
            force: 1,
            state: "ready",
            updated: 5,
        },
    );
    let fired = "8000000000000000-fired";
    let all = ids(&conn, "SELECT request_id FROM analysis_requests");
    let expected = legacy_candidates(&conn, fired);
    assert!(!expected.contains(fired));
    let forced_fired = ids(
        &conn,
        "SELECT request_id FROM analysis_requests WHERE force_rebuild=1 AND state='ready' AND request_id LIKE '%-fired'",
    );
    assert_eq!(forced_fired.len(), 1, "the firing request is a candidate");
    // Every kind of candidate and of survivor is present.
    for (what, sql) in [
        (
            "forced",
            "SELECT request_id FROM analysis_requests WHERE force_rebuild=1 AND state IN ('ready','failed','cancelled')",
        ),
        (
            "stale source",
            "SELECT r.request_id FROM analysis_requests r LEFT JOIN files f ON f.id=r.file_id \
             WHERE r.state IN ('ready','failed','cancelled') AND (f.id IS NULL OR f.size<>r.source_size)",
        ),
        (
            "active",
            "SELECT request_id FROM analysis_requests WHERE state IN ('queued','running','submitted')",
        ),
    ] {
        assert!(ids(&conn, sql).len() > 10, "fixture lacks {what} requests");
    }
    assert!(expected.len() > 100 && all.len() - expected.len() > 100);

    let firings = all.len().div_ceil(WINDOW) + 1;
    let mut wraps = 0;
    for firing in 0..firings {
        let (after, _, _) = cursor(&conn);
        let ahead = ids(
            &conn,
            &format!("SELECT request_id FROM analysis_requests WHERE request_id > '{after}'"),
        );
        fire(&conn, fired);
        let (next, window_after, window_through) = cursor(&conn);
        assert_eq!(window_after, after, "the window starts at the cursor");
        if ahead.len() >= WINDOW {
            // A full window: the cursor moves to its last request.
            let last = ahead.iter().nth(WINDOW - 1).expect("window end");
            assert_eq!(
                (next.as_str(), window_through.as_deref()),
                (last.as_str(), Some(last.as_str()))
            );
        } else {
            // A short window reaches the end and wraps.
            assert_eq!(next, "", "a short window wraps");
            assert_eq!(window_through.as_ref(), ahead.last());
            wraps += 1;
        }
        let gone: BTreeSet<_> = all
            .difference(&ids(&conn, "SELECT request_id FROM analysis_requests"))
            .cloned()
            .collect();
        assert!(
            gone.is_subset(&expected),
            "firing {firing} deleted a non-candidate: {:?}",
            gone.difference(&expected).collect::<Vec<_>>()
        );
    }
    let remaining = ids(&conn, "SELECT request_id FROM analysis_requests");
    let survivors: BTreeSet<_> = all.difference(&expected).cloned().collect();
    assert_eq!(
        remaining, survivors,
        "one cycle removes exactly the candidates"
    );
    assert!(remaining.contains(fired));
    assert_eq!(wraps, 1, "the firings made exactly one cycle");
}

/// A request deleted by the sweep takes its attempts with it, and a short
/// table is swept whole by one firing.
#[test]
fn a_swept_request_takes_its_attempt_history() {
    let conn = current();
    seed_files(&conn);
    for (id, updated) in [("a-old", 1), ("b-new", 2)] {
        insert(
            &conn,
            &Request {
                id: id.into(),
                file_id: 1,
                size: 10,
                mtime: 1,
                component: "fragment_index",
                pipeline: "p1",
                generation: "g".into(),
                target: "node-a",
                force: 0,
                state: "ready",
                updated,
            },
        );
    }
    conn.execute_batch(
        "INSERT INTO analysis_attempts(request_id,attempt,claim_node_id,claim_epoch,claim_expires_at_ms,phase,started_at_ms,phase_updated_at_ms)
         VALUES('a-old',1,'node-a',1,1,'published',1,1),('a-old',2,'node-a',2,1,'published',1,1),
               ('b-new',1,'node-a',1,1,'published',1,1);",
    )
    .expect("attempts");
    fire(&conn, "b-new");
    assert_eq!(
        ids(&conn, "SELECT request_id FROM analysis_requests"),
        BTreeSet::from(["b-new".to_owned()])
    );
    assert_eq!(
        ids(&conn, "SELECT DISTINCT request_id FROM analysis_attempts"),
        BTreeSet::from(["b-new".to_owned()])
    );
}

/// Terminal requests that are all current: none is a candidate.
fn seed_current_history(conn: &Connection, count: usize) {
    let mut insert = conn
        .prepare(
            "INSERT INTO analysis_requests(request_id,file_id,source_size,source_mtime,component,pipeline_version,
               requested_generation,force_rebuild,target_node_id,state,not_before_ms,created_at_ms,updated_at_ms)
             VALUES(?1,2,30,40,'fragment_index','pipeline-a',?1,0,'node-a',?2,1,1,1)",
        )
        .expect("history fixture");
    for index in 0..count {
        let state = ["ready", "failed", "cancelled"][index % 3];
        insert
            .execute(params![
                format!("{:08x}{index:08}", index * 2_654_435_761),
                state
            ])
            .expect("history request");
    }
}

/// VM steps of the next `samples` terminal transitions of one request, the
/// triggers included.
fn transition_steps(conn: &Connection, samples: usize) -> Vec<i32> {
    conn.execute_batch("SAVEPOINT steps")
        .expect("rollback-only");
    let steps = (0..samples).map(|_| fire(conn, "fired-request")).collect();
    conn.execute_batch("ROLLBACK TO steps; RELEASE steps")
        .expect("discard transitions");
    steps
}

/// One terminal transition does the same work beside N and 8N terminal
/// requests, where the replaced trigger walked all of them (above its 8192
/// floor) on every transition.
#[test]
fn terminal_transition_work_does_not_grow_with_history() {
    const N: usize = 1_200;
    let mut swept = Vec::new();
    let mut legacy = Vec::new();
    for count in [N, 8 * N] {
        let conn = current();
        seed_catalogue(&conn);
        seed_current_history(&conn, count);
        conn.execute_batch(
            "INSERT INTO analysis_requests(request_id,file_id,source_size,source_mtime,component,pipeline_version,
               requested_generation,force_rebuild,target_node_id,state,not_before_ms,created_at_ms,updated_at_ms)
             VALUES('fired-request',1,10,20,'fragment_index','pipeline-a','g',0,'node-a','ready',1,1,1);
             ANALYZE;",
        )
        .expect("fired request");
        // Windows across the table, wrap included, cost the same.
        let samples = transition_steps(&conn, count.div_ceil(WINDOW) + 2);
        swept.push(*samples.iter().max().expect("samples"));
        conn.execute_batch(&format!(
            "DROP TRIGGER analysis_requests_bound_terminal_history; {}",
            legacy_trigger()
        ))
        .expect("baseline fixture only");
        legacy.push(transition_steps(&conn, 1)[0]);
    }
    eprintln!("terminal transition VM steps: swept(max)={swept:?} legacy={legacy:?}");
    assert!(
        legacy[1] > legacy[0] + 8 * N as i32,
        "the step counter must see the replaced trigger's walk: {legacy:?}"
    );
    assert!(
        swept[1] <= swept[0] + swept[0] / 20,
        "swept transition work grew with history: {swept:?}"
    );
}

/// Statistics as a loaded node has them.
const PRODUCTION_STATS: &str = "
 ('analysis_requests',NULL,'32000'),
 ('analysis_requests','sqlite_autoindex_analysis_requests_1','32000 1'),
 ('analysis_requests','analysis_requests_status','32000 5000 1 1'),
 ('analysis_requests','analysis_requests_terminal_identity','30000 3 2 2 2 2 2 2 1 1'),
 ('analysis_requests','analysis_requests_source_identity','32000 4 3 3 2 2 1'),
 ('files',NULL,'50000')";

/// Statistics that tempt the planner off the primary key: a state and an
/// identity that look unique, a primary key that looks useless, few files.
const ADVERSARIAL_STATS: &str = "
 ('analysis_requests',NULL,'32000'),
 ('analysis_requests','sqlite_autoindex_analysis_requests_1','32000 32000'),
 ('analysis_requests','analysis_requests_status','32000 1 1 1'),
 ('analysis_requests','analysis_requests_due','32000 1 1 1 1 1'),
 ('analysis_requests','analysis_requests_terminal_identity','30000 1 1 1 1 1 1 1 1 1'),
 ('analysis_requests','analysis_requests_source_identity','32000 1 1 1 1 1 1'),
 ('files',NULL,'3')";

fn assert_sweep_plans(conn: &Connection, stats: &str) {
    let statements = trigger_statements(conn, "analysis_requests_bound_terminal_history");
    assert_eq!(statements.len(), 2, "{statements:#?}");
    let window = plan(conn, &statements[0]);
    assert_eq!(
        window
            .matches("SEARCH analysis_requests USING COVERING INDEX sqlite_autoindex_analysis_requests_1 (request_id>?)")
            .count(),
        3,
        "{stats}: the window does not seek the primary key:\n{window}"
    );
    assert_no(&window, stats, &["SCAN", "TEMP B-TREE"]);
    let delete = plan(conn, &statements[1]);
    assert!(
        delete.contains(
            "SEARCH analysis_requests USING INDEX sqlite_autoindex_analysis_requests_1 (request_id>? AND request_id<?)"
        ) && delete.contains("SEARCH files USING INTEGER PRIMARY KEY (rowid=?)")
            && delete.contains("SEARCH newer USING"),
        "{stats}: the sweep does not delete through the window:\n{delete}"
    );
    assert_no(&delete, stats, &["SCAN", "AUTOMATIC", "TEMP B-TREE"]);
}

/// The window and the delete seek by primary key with no statistics and
/// under production and adversarial `sqlite_stat1`.
#[test]
fn the_sweep_seeks_under_any_statistics() {
    let conn = current();
    assert!(SCHEMA.contains(&format!("LIMIT 1 OFFSET {}", WINDOW - 1)));
    assert_sweep_plans(&conn, "no statistics");
    with_stats(&conn, PRODUCTION_STATS);
    assert_sweep_plans(&conn, "production statistics");
    with_stats(&conn, ADVERSARIAL_STATS);
    assert_sweep_plans(&conn, "adversarial statistics");
}

/// The SQLite chain and the hiqlite extension install the same objects; the
/// published trigger alone reads as not installed, and anything else is
/// refused.
#[test]
fn history_sweep_extension_is_exact() {
    let conn = current();
    verify_sqlite(&conn).expect("current schema carries the extension");
    let shape = rows(&conn).expect("shape");
    assert_eq!(shape.len(), 3, "{shape:?}");
    assert_eq!(version(&shape).expect("exact"), Some(1));
    assert_eq!(version(&LEGACY_SHAPE).expect("published trigger"), None);
    assert!(version(&[]).is_err(), "no trigger at all is refused");
    assert!(version(&shape[1..]).is_err(), "partial is refused");
    #[cfg(feature = "hiqlite-store")]
    {
        let replica = Connection::open_in_memory().expect("replica");
        replica.execute_batch(DEPENDENCIES).expect("dependencies");
        replica
            .execute_batch(legacy_trigger())
            .expect("published trigger");
        for sql in statements() {
            replica.execute_batch(&sql).expect("replica statement");
        }
        assert_eq!(rows(&replica).expect("replica shape"), shape);
    }
    conn.execute_batch("DELETE FROM analysis_history_sweep")
        .expect("damage");
    assert!(verify_sqlite(&conn).is_err(), "a missing cursor is refused");
}
