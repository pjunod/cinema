//! The terminal history sweep against the definition it replaces, its work,
//! its plans and its shape, on the full SQLite migration chain.
use super::super::apply_indexes::tests::{
    assert_no, current, plan, seed_catalogue, trigger_statements, with_stats,
};
use super::super::sqlite::{SqliteStore, MIGRATIONS};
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
        // Staleness belongs to the file, so every request of one (file,
        // component, target) agrees on it (see `rule_candidates`).
        let stale = file_id % 5 == 0;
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

/// The sweep's age gate: 30 days by the firing transition's clock, the age
/// arm of the hourly prune version 2 replaced.
const AGE_MS: i64 = 30 * 24 * 60 * 60 * 1_000;

/// The retention rule as the removed hourly `prune_analysis_requests`
/// stated it, without its batch limit: `{old}` is its age threshold.
const PRUNE_RULE: &str = "WITH ranked AS (
   SELECT request_id, updated_at_ms, file_id, source_size, source_mtime, force_rebuild,
          ROW_NUMBER() OVER (PARTITION BY file_id, component, target_node_id
            ORDER BY updated_at_ms DESC, request_id DESC) AS generation_rank,
          ROW_NUMBER() OVER (PARTITION BY file_id, component, target_node_id, force_rebuild
            ORDER BY updated_at_ms DESC, request_id DESC) AS priority_generation_rank,
          ROW_NUMBER() OVER (PARTITION BY file_id, source_size, source_mtime, component,
                                          pipeline_version, requested_generation,
                                          target_node_id, force_rebuild
            ORDER BY updated_at_ms DESC, request_id DESC) AS identity_rank
     FROM analysis_requests WHERE state IN ('ready', 'failed', 'cancelled'))
 SELECT request_id FROM ranked
  WHERE (updated_at_ms < {old} OR generation_rank > 20)
    AND (force_rebuild = 1 OR identity_rank > 1 OR priority_generation_rank > 1
      OR NOT EXISTS (SELECT 1 FROM files WHERE files.id = ranked.file_id
           AND files.size = ranked.source_size AND files.mtime = ranked.source_mtime))";

/// What the prune would delete with age threshold `old`: `i64::MAX` admits
/// every age, `i64::MIN` only rows beyond their group's 20 newest. Deleting a row
/// can only change another's standing through a newer row of its group
/// that was itself deleted, which needs a stale newest row beside an older
/// row that matches its file; the fixtures keep staleness per file.
fn rule_candidates(conn: &Connection, old: i64) -> BTreeSet<String> {
    ids(conn, &PRUNE_RULE.replace("{old}", &old.to_string()))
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

/// What the prune would delete, older than the age gate when `fired`
/// transitions at its own `updated_at_ms`, `fired` excepted.
fn aged_rule_candidates(conn: &Connection, fired: &str) -> BTreeSet<String> {
    let at: i64 = conn
        .query_row(
            "SELECT updated_at_ms FROM analysis_requests WHERE request_id = ?1",
            [fired],
            |row| row.get(0),
        )
        .expect("firing clock");
    let mut candidates = rule_candidates(conn, at - AGE_MS);
    candidates.remove(fired);
    candidates
}

/// Moves terminal `request` back to an active state and into its terminal
/// state again: only a transition into a terminal state fires the sweep.
/// Returns the virtual machine steps of the transition alone.
fn fire(conn: &Connection, request: &str) -> i32 {
    let state: String = conn
        .query_row(
            "SELECT state FROM analysis_requests WHERE request_id = ?1",
            [request],
            |row| row.get(0),
        )
        .expect("terminal state");
    conn.execute(
        "UPDATE analysis_requests SET state = 'submitted' WHERE request_id = ?1",
        [request],
    )
    .expect("back to active");
    let mut statement = conn
        .prepare_cached("UPDATE analysis_requests SET state = ?2 WHERE request_id = ?1")
        .expect("terminal transition");
    assert_eq!(statement.execute([request, &state]).expect("transition"), 1);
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

/// Enough firings to complete one cursor cycle delete exactly what the
/// removed hourly prune deleted past 30 days by the firing clock (a superset
/// of the v47 trigger's candidates), never the request that fired, never a
/// younger candidate, and never anything outside that set.
#[test]
fn a_full_cursor_cycle_deletes_exactly_the_prune_candidates() {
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
            // A pipeline of its own: its transition repeats no other request.
            pipeline: "p-fired",
            generation: "g0".into(),
            target: "node-a",
            force: 1,
            state: "ready",
            // History is stamped 0..12: rows before 8 are past the age gate
            // when this request transitions, rows from 8 on are not.
            updated: AGE_MS + 8,
        },
    );
    let fired = "8000000000000000-fired";
    let all = ids(&conn, "SELECT request_id FROM analysis_requests");
    let largest_group: i64 = conn
        .query_row(
            "SELECT max(n) FROM (SELECT count(*) AS n FROM analysis_requests
              WHERE state IN ('ready','failed','cancelled')
              GROUP BY file_id, component, target_node_id)",
            [],
            |row| row.get(0),
        )
        .expect("group sizes");
    assert!(largest_group <= 20, "no group reaches the generation cap");
    let expected = aged_rule_candidates(&conn, fired);
    let young = rule_candidates(&conn, i64::MAX)
        .difference(&expected)
        .filter(|id| id.as_str() != fired)
        .cloned()
        .collect::<BTreeSet<_>>();
    let legacy = legacy_candidates(&conn, fired);
    assert!(
        legacy.is_subset(&rule_candidates(&conn, i64::MAX)),
        "the prune's rule covers the v47 candidates"
    );
    assert!(
        expected.len() > legacy.intersection(&expected).count(),
        "the fixture has candidates only the prune's coarser rule finds"
    );
    assert!(!expected.contains(fired));
    assert!(
        young.len() > 30,
        "the fixture has candidates the age gate keeps: {}",
        young.len()
    );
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
    assert!(
        expected.len() > 100 && all.len() - expected.len() > 100,
        "fixture balance: {} candidates past the gate, {} kept, {} young",
        expected.len(),
        all.len() - expected.len(),
        young.len()
    );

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
    assert!(remaining.is_superset(&young), "a young candidate is kept");
    assert_eq!(wraps, 1, "the firings made exactly one cycle");
}

/// A request deleted by the sweep takes its attempts with it, a short table
/// is swept whole by one firing, and a candidate younger than 30 days by
/// the firing clock stays.
#[test]
fn a_swept_request_takes_its_attempt_history() {
    let conn = current();
    seed_files(&conn);
    for (id, updated, force) in [
        ("a-old", 1, 0),
        // A forced rebuild that finished one millisecond inside the gate.
        ("c-young-force", 2, 1),
        ("b-new", AGE_MS + 2, 0),
    ] {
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
                force,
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
        BTreeSet::from(["b-new".to_owned(), "c-young-force".to_owned()])
    );
    assert_eq!(
        ids(&conn, "SELECT DISTINCT request_id FROM analysis_attempts"),
        BTreeSet::from(["b-new".to_owned()])
    );
}

/// A coordination-contract request whose role still holds custody is a
/// candidate the sweep cannot delete: its BEFORE DELETE guard ignores that
/// one row, and the rest of the window is still swept.
#[test]
fn a_protected_coordination_row_is_skipped_alone() {
    let conn = current();
    seed_files(&conn);
    for (id, pipeline, updated) in [
        ("a-stale", "p1", 1),
        ("b-protected", "coordination-contract:1", 1),
        ("c-stale", "p1", 1),
        ("d-fired", "p1", AGE_MS + 2),
    ] {
        insert(
            &conn,
            &Request {
                id: id.into(),
                // File 21 does not exist: every row but the firing one is a
                // stale-source candidate past the gate.
                file_id: if id == "d-fired" { 1 } else { 21 },
                size: 10,
                mtime: 1,
                component: "fragment_index",
                pipeline,
                generation: format!("g-{id}"),
                target: "node-a",
                force: 0,
                state: "ready",
                updated,
            },
        );
    }
    conn.execute(
        "INSERT INTO analysis_coordination_roles(request_id,file_id,source_size,source_mtime,origin_node_id,
           object_version,video_identity,contract_version,requested_generation,active_custody_id,
           physical_node_id,physical_fence)
         VALUES('b-protected',21,10,1,'node-a','v1','',1,'g-b-protected','custody-1','node-a',1)",
        [],
    )
    .expect("live coordination role");
    fire(&conn, "d-fired");
    assert_eq!(
        ids(&conn, "SELECT request_id FROM analysis_requests"),
        BTreeSet::from(["b-protected".to_owned(), "d-fired".to_owned()])
    );
}

/// One UPDATE that moves several requests to a terminal state fires the
/// sweep once per row. Each firing spares its own row, and a row the same
/// statement just finished is younger than the gate, so it stays too.
#[test]
fn a_multi_row_transition_fires_once_per_row() {
    let conn = current();
    seed_files(&conn);
    for (id, file_id, state, updated) in [
        ("a-old", 21, "failed", 1),
        // x has a deleted source: a candidate the moment it is terminal.
        ("x-active", 22, "queued", 1),
        ("y-active", 2, "queued", 1),
    ] {
        insert(
            &conn,
            &Request {
                id: id.into(),
                file_id,
                size: 10 * file_id,
                mtime: file_id,
                component: "fragment_index",
                pipeline: "p1",
                generation: format!("g-{id}"),
                target: "node-a",
                force: 0,
                state,
                updated,
            },
        );
    }
    let changed = conn
        .execute(
            "UPDATE analysis_requests SET state = 'cancelled', updated_at_ms = ?1
              WHERE request_id IN ('x-active', 'y-active')",
            [AGE_MS + 10],
        )
        .expect("bulk cancel");
    assert_eq!(changed, 2);
    assert_eq!(
        ids(&conn, "SELECT request_id FROM analysis_requests"),
        BTreeSet::from(["x-active".to_owned(), "y-active".to_owned()])
    );
    // Two firings over a three-row table: two short windows, two wraps.
    assert_eq!(cursor(&conn).0, "");
}

/// A statement that moves terminal requests to another terminal state (a
/// subtitle retire, `retire_subtitle_source_ready_for_ordinal`) fires no
/// sweep: a delete there could reach a row the statement has yet to change,
/// skipping that row's own triggers and its count. Here a group of 25 old
/// ready requests, the ten oldest forced, is retired at once.
#[test]
fn a_terminal_retire_changes_every_row_it_matches() {
    let conn = current();
    seed_files(&conn);
    let triggers = ids(
        &conn,
        "SELECT sql FROM sqlite_master WHERE type = 'trigger'
            AND name IN ('analysis_requests_bound_terminal_history',
                         'analysis_requests_bound_terminal_generations')",
    );
    assert_eq!(triggers.len(), 2);
    conn.execute_batch(
        "DROP TRIGGER analysis_requests_bound_terminal_generations;
         DROP TRIGGER analysis_requests_bound_terminal_history;",
    )
    .expect("seed a group past 20");
    for index in 0..25_i64 {
        insert(
            &conn,
            &Request {
                id: format!("retire-{index:02}"),
                file_id: 1,
                size: 10,
                mtime: 1,
                component: "subtitle_source",
                pipeline: "p1",
                generation: format!("g{index}"),
                target: "node-a",
                force: i64::from(index < 10),
                state: "ready",
                updated: index,
            },
        );
    }
    for trigger in &triggers {
        conn.execute_batch(trigger).expect("sweep triggers");
    }
    let changed = conn
        .execute(
            "UPDATE analysis_requests SET state = 'cancelled', last_error_code = 'artifact_lost',
                    updated_at_ms = ?1
              WHERE file_id = 1 AND component = 'subtitle_source' AND state = 'ready'",
            [2 * AGE_MS],
        )
        .expect("retire");
    assert_eq!(changed, 25);
    let epochs: i64 = conn
        .query_row(
            "SELECT next_epoch FROM subtitle_source_repair_epochs WHERE file_id = 1",
            [],
            |row| row.get(0),
        )
        .expect("repair epoch");
    assert_eq!(epochs, 25, "one repair epoch per retired request");
    assert_eq!(
        ids(
            &conn,
            "SELECT request_id FROM analysis_requests WHERE state = 'cancelled'"
        )
        .len(),
        25
    );
}

/// The rows of the generation-cap fixture: group `node-a` mixes forced
/// rebuilds, pipelines and `updated_at_ms` ties; in group `node-b` the one
/// current request is older than 24 forced rebuilds, so it ranks beyond 20.
fn generation_fixture() -> Vec<Request<'static>> {
    let mut rows = Vec::new();
    for i in 0..30_i64 {
        rows.push(Request {
            id: format!("a-{i:02}"),
            file_id: 1,
            size: 10,
            mtime: 1,
            component: "fragment_index",
            pipeline: ["p1", "p2"][(i % 2) as usize],
            generation: format!("g{i}"),
            target: "node-a",
            force: i64::from(i % 4 == 3),
            state: "ready",
            updated: (i / 2) * 10,
        });
    }
    for i in 0..25_i64 {
        rows.push(Request {
            id: format!("b-{i:02}"),
            file_id: 2,
            size: 20,
            mtime: 2,
            component: "fragment_index",
            pipeline: "p1",
            generation: format!("g{i}"),
            target: "node-b",
            force: i64::from(i > 0),
            state: "ready",
            updated: i * 10,
        });
    }
    rows
}

/// The survivors of the prune's rule over `rows`, evaluated once over all
/// of them with no trigger installed.
fn generation_survivors(rows: &[Request<'_>]) -> BTreeSet<String> {
    let conn = current();
    seed_files(&conn);
    conn.execute_batch(
        "DROP TRIGGER analysis_requests_bound_terminal_generations;
         DROP TRIGGER analysis_requests_bound_terminal_history;",
    )
    .expect("oracle fixture only");
    for row in rows {
        insert(&conn, row);
    }
    let all = ids(&conn, "SELECT request_id FROM analysis_requests");
    all.difference(&rule_candidates(&conn, i64::MIN))
        .cloned()
        .collect()
}

/// A (file, component, target) that gains terminal requests keeps what the
/// prune's generation arm kept: its 20 newest, and beyond them only a
/// current request. Requests inserted already terminal and requests that
/// become terminal one at a time are trimmed the same way.
#[test]
fn a_group_beyond_twenty_keeps_what_the_prune_kept() {
    let rows = generation_fixture();
    let expected = generation_survivors(&rows);
    assert!(
        expected.contains("b-00"),
        "the current request beyond 20 stays"
    );
    assert_eq!(
        expected.iter().filter(|id| id.starts_with("b-")).count(),
        21,
        "group node-b keeps its 20 newest and its current request"
    );
    assert!(
        expected.iter().filter(|id| id.starts_with("a-")).count() == 20,
        "group node-a keeps its 20 newest: {expected:?}"
    );

    // Inserted already terminal.
    let conn = current();
    seed_files(&conn);
    for row in &rows {
        insert(&conn, row);
    }
    assert_eq!(
        ids(&conn, "SELECT request_id FROM analysis_requests"),
        expected,
        "terminal inserts"
    );

    // Becoming terminal one at a time, oldest first.
    let conn = current();
    seed_files(&conn);
    for row in &rows {
        insert(
            &conn,
            &Request {
                id: row.id.clone(),
                file_id: row.file_id,
                size: row.size,
                mtime: row.mtime,
                component: row.component,
                pipeline: row.pipeline,
                generation: row.generation.clone(),
                target: row.target,
                // Active requests: one forced rebuild per source at a time.
                force: 0,
                state: "queued",
                updated: 0,
            },
        );
        conn.execute(
            "UPDATE analysis_requests SET state = ?2, force_rebuild = ?3, updated_at_ms = ?4
              WHERE request_id = ?1",
            params![row.id, row.state, row.force, row.updated],
        )
        .expect("terminal transition");
    }
    assert_eq!(
        ids(&conn, "SELECT request_id FROM analysis_requests"),
        expected,
        "terminal transitions"
    );
}

/// One run of a copy-video recipe of file 1 at `updated`, forced or ordinary.
fn insert_run(conn: &Connection, id: &str, recipe: &str, force: bool, state: &str, updated: i64) {
    insert(
        conn,
        &Request {
            id: id.into(),
            file_id: 1,
            size: 10,
            mtime: 1,
            component: "fragment_index",
            pipeline: "p1",
            // An ordinary generation is derived from the work, a forced one
            // is unique.
            generation: if force { id } else { recipe }.into(),
            target: "node-a",
            force: i64::from(force),
            state,
            updated,
        },
    );
    conn.execute(
        "UPDATE analysis_requests SET video_identity = ?2 WHERE request_id = ?1",
        [id, recipe],
    )
    .expect("recipe");
}

fn finish(conn: &Connection, id: &str, state: &str, at: i64) {
    let changed = conn
        .execute(
            "UPDATE analysis_requests SET state = ?2, updated_at_ms = ?3 WHERE request_id = ?1",
            params![id, state, at],
        )
        .expect("finish");
    assert_eq!(changed, 1, "{id}");
}

fn all_ids(conn: &Connection) -> BTreeSet<String> {
    ids(conn, "SELECT request_id FROM analysis_requests")
}

fn set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

/// A failed admin retry goes when the same work next finishes or fails, and
/// only then: not on a cancelled run, not while it has a fragment-index job,
/// and never a row that differs in revision, component, pipeline, recipe or
/// target, nor the request that fired.
#[test]
fn a_failed_forced_repeat_goes_at_the_next_run_of_the_same_work() {
    let seed = || {
        let conn = current();
        seed_files(&conn);
        insert_run(&conn, "marker", "x", false, "failed", 1);
        insert_run(&conn, "forced-1", "x", true, "failed", 2);
        insert_run(&conn, "forced-ready", "x", true, "ready", 3);
        insert_run(&conn, "forced-job", "x", true, "failed", 4);
        conn.execute_batch(
            "UPDATE analysis_requests SET result_cache_key='job' WHERE request_id='forced-job';
             INSERT INTO cluster_fragment_index_jobs(cache_key,target_node_id,file_id,source_size,
               source_mtime,source_sha256,pipeline_sha256,state,not_before_ms,created_at_ms,updated_at_ms)
             VALUES('job','node-a',1,10,1,'s','p','failed',1,1,4);",
        )
        .expect("a forced request with a job");
        for (id, change) in [
            ("other-revision", "source_mtime = 7"),
            ("other-component", "component = 'skip_markers'"),
            ("other-pipeline", "pipeline_version = 'p2'"),
            ("other-recipe", "video_identity = 'y'"),
            ("other-target", "target_node_id = 'node-b'"),
        ] {
            insert_run(&conn, id, "x", true, "failed", 5);
            conn.execute_batch(&format!(
                "UPDATE analysis_requests SET {change} WHERE request_id = '{id}'"
            ))
            .expect("other work");
        }
        conn
    };
    for (state, force) in [("failed", true), ("ready", true), ("failed", false)] {
        let conn = seed();
        if !force {
            conn.execute_batch("DELETE FROM analysis_requests WHERE request_id = 'marker'")
                .expect("the ordinary generation is free");
        }
        insert_run(&conn, "fired", "x", force, "queued", 6);
        let before = all_ids(&conn);
        finish(&conn, "fired", state, 10);
        assert_eq!(
            &before - &all_ids(&conn),
            set(&["forced-1"]),
            "{state}, forced {force}"
        );
    }
    let conn = seed();
    insert_run(&conn, "fired", "x", true, "queued", 6);
    let before = all_ids(&conn);
    finish(&conn, "fired", "cancelled", 10);
    assert_eq!(
        all_ids(&conn),
        before,
        "a cancelled run replaces no failure"
    );
}

/// Two copy-video recipes of one file share a (file, component, target)
/// group, and each one's ordinary failed request is what stops discovery
/// asking for it again. However often either is retried, both markers stay.
#[test]
fn recipes_of_one_file_never_delete_each_others_failed_markers() {
    let conn = current();
    seed_files(&conn);
    insert_run(&conn, "marker-x", "x", false, "queued", 1);
    insert_run(&conn, "marker-y", "y", false, "queued", 1);
    finish(&conn, "marker-x", "failed", 2);
    finish(&conn, "marker-y", "failed", 3);
    assert_eq!(all_ids(&conn), set(&["marker-x", "marker-y"]));
    for round in 0..15_i64 {
        for (offset, recipe) in [(0, "x"), (1, "y")] {
            let id = format!("forced-{recipe}-{round:02}");
            let at = 10 + round * 10 + offset;
            insert_run(&conn, &id, recipe, true, "queued", at);
            finish(&conn, &id, "failed", at);
        }
    }
    assert_eq!(
        all_ids(&conn),
        set(&["marker-x", "marker-y", "forced-x-14", "forced-y-14"]),
        "thirty retries leave one failure each beside the markers"
    );
}

/// The protected row of a group whose target is fenced as removed goes past
/// 30 days; the same row of an unfenced target, and a younger one, stay.
#[test]
fn history_for_a_removed_node_is_not_protected_past_the_age_gate() {
    let conn = current();
    seed_files(&conn);
    conn.execute(
        "INSERT INTO settings(key,value) VALUES(?1,'1')",
        [format!(
            "{}gone",
            super::super::fragment_index_cluster::REMOVED_TARGET_FENCE_PREFIX
        )],
    )
    .expect("removed-node fence");
    for (id, file_id, target, updated) in [
        ("a-gone-old", 1, "gone", 1),
        ("b-member-old", 1, "node-a", 1),
        ("c-gone-young", 2, "gone", 2),
        ("d-untargeted-old", 3, "", 1),
        ("e-fired", 4, "node-a", AGE_MS + 2),
    ] {
        insert(
            &conn,
            &Request {
                id: id.into(),
                file_id,
                size: 10 * file_id,
                mtime: file_id,
                component: "fragment_index",
                pipeline: "p1",
                generation: "g".into(),
                target,
                force: 0,
                state: "failed",
                updated,
            },
        );
    }
    fire(&conn, "e-fired");
    assert_eq!(
        all_ids(&conn),
        set(&[
            "b-member-old",
            "c-gone-young",
            "d-untargeted-old",
            "e-fired"
        ])
    );
}

/// A version 2 database with stored repeats keeps the newest run of each
/// work and every ordinary row, and ends with a fresh database's triggers.
#[test]
fn upgrading_version_2_trims_stored_repeats_and_matches_a_fresh_database() {
    const V3_STEP: usize = 175;
    assert_eq!(MIGRATIONS[V3_STEP - 1], MIGRATION_V3);
    let conn = SqliteStore::open_migrated_through(V3_STEP - 1).expect("version 2");
    assert_eq!(
        sqlite_version(&conn).expect("dispatch kept version 2"),
        Some(2)
    );
    seed_files(&conn);
    for recipe in ["x", "y"] {
        insert_run(
            &conn,
            &format!("marker-{recipe}"),
            recipe,
            false,
            "failed",
            1,
        );
        for run in 0..4_i64 {
            let id = format!("forced-{recipe}-{run}");
            insert_run(&conn, &id, recipe, true, "failed", 10 + run);
        }
    }
    // Recipe y was then finished by an ordinary run, and x cancelled.
    insert_run(&conn, "ready-y", "y", false, "ready", 20);
    insert_run(&conn, "cancelled-x", "x", true, "cancelled", 20);
    conn.execute_batch("UPDATE analysis_history_sweep SET after_request_id = 'kept'")
        .expect("cursor");
    SqliteStore::migrate(&conn).expect("upgrade");
    assert_eq!(
        all_ids(&conn),
        set(&[
            "marker-x",
            "marker-y",
            "forced-x-3",
            "ready-y",
            "cancelled-x"
        ])
    );
    assert_eq!(cursor(&conn).0, "kept");
    verify_sqlite(&conn).expect("version 3");
    assert_eq!(
        rows(&conn).expect("upgraded shape"),
        rows(&current()).expect("fresh shape")
    );
}

/// Every table whose rows go with their request by `ON DELETE CASCADE`,
/// directly or through another of these, and the column naming the request.
const REQUEST_CHILDREN: [(&str, &str); 4] = [
    ("analysis_attempts", "request_id"),
    ("analysis_coordination_roles", "request_id"),
    (
        "analysis_coordination_source_interests",
        "analysis_request_id",
    ),
    ("analysis_source_checkpoints", "request_id"),
];

/// The same list, read from the schema's foreign keys.
fn request_children(conn: &Connection) -> BTreeSet<String> {
    ids(
        conn,
        "WITH RECURSIVE reference(child, parent) AS MATERIALIZED (
           SELECT schema.name, key.\"table\"
             FROM sqlite_schema schema JOIN pragma_foreign_key_list(schema.name) key
            WHERE schema.type = 'table'),
         child(name) AS (
           SELECT 'analysis_requests'
           UNION SELECT reference.child FROM reference JOIN child ON reference.parent = child.name)
         SELECT name FROM child WHERE name <> 'analysis_requests'",
    )
}

/// Give each stored request a row in every table that references it.
fn seed_request_children(conn: &Connection) {
    conn.execute_batch(
        "INSERT INTO analysis_attempts(request_id,attempt,claim_node_id,claim_epoch,
           claim_expires_at_ms,phase,started_at_ms,phase_updated_at_ms)
         SELECT request_id,1,'node-a',1,1,'failed',1,1 FROM analysis_requests;
         INSERT INTO analysis_coordination_roles(request_id,file_id,source_size,source_mtime,
           origin_node_id,object_version,video_identity,contract_version,requested_generation)
         SELECT request_id,file_id,source_size,source_mtime,'node-a','v','x',1,request_id
           FROM analysis_requests;
         INSERT INTO analysis_coordination_source_interests(analysis_request_id,
           source_incarnation_id,association_json,authority_phase,expires_at_ms,updated_at_ms)
         SELECT request_id,'source','{}','preparing',1,1 FROM analysis_requests;
         INSERT INTO analysis_source_checkpoints(request_id,fence,owner_node_id,artifact_json)
         SELECT request_id,1,'node-a','{}' FROM analysis_requests;",
    )
    .expect("request children");
}

/// A stored request that ran has an attempt. The one-time trims of version 2
/// (v158) and version 3 (v175) must take every child of the requests they
/// delete, or the step's integrity check refuses to start the server.
#[test]
fn one_time_trims_take_the_children_of_the_requests_they_delete() {
    for step in [158_usize, 175] {
        let conn = SqliteStore::open_migrated_through(step - 1).expect("predecessor");
        seed_files(&conn);
        // More than a group's 20 newest, all failed forced repeats.
        for run in 0..25_i64 {
            let id = format!("forced-{run:02}");
            insert_run(&conn, &id, "x", true, "failed", 10 + run);
        }
        seed_request_children(&conn);
        SqliteStore::migrate(&conn).unwrap_or_else(|error| panic!("upgrade at v{step}: {error}"));
        assert_eq!(all_ids(&conn), set(&["forced-24"]), "v{step}");
        assert_eq!(
            request_children(&conn),
            set(&REQUEST_CHILDREN.map(|(table, _)| table)),
            "seed every table that references a request"
        );
        for (table, column) in REQUEST_CHILDREN {
            assert_eq!(
                ids(&conn, &format!("SELECT {column} FROM {table}")),
                set(&["forced-24"]),
                "{table} at v{step}"
            );
        }
        let enforced: bool = conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .expect("foreign keys");
        assert!(enforced, "v{step} leaves foreign keys on");
    }
}

/// Terminal requests that are all current, each the only request of its
/// target: none is a candidate.
fn seed_current_history(conn: &Connection, count: usize) {
    let mut insert = conn
        .prepare(
            "INSERT INTO analysis_requests(request_id,file_id,source_size,source_mtime,component,pipeline_version,
               requested_generation,force_rebuild,target_node_id,state,not_before_ms,created_at_ms,updated_at_ms)
             VALUES(?1,2,30,40,'fragment_index','pipeline-a',?1,0,'node-'||?1,?2,1,1,1)",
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
 ('analysis_requests','analysis_requests_terminal_generation','30000 3 2 2 1 1'),
 ('analysis_requests','analysis_requests_source_identity','32000 4 3 3 2 2 1'),
 ('settings',NULL,'400'),
 ('files',NULL,'50000')";

/// Statistics that tempt the planner off the primary key: a state and an
/// identity that look unique, a primary key that looks useless, few files.
const ADVERSARIAL_STATS: &str = "
 ('analysis_requests',NULL,'32000'),
 ('analysis_requests','sqlite_autoindex_analysis_requests_1','32000 32000'),
 ('analysis_requests','analysis_requests_status','32000 1 1 1'),
 ('analysis_requests','analysis_requests_due','32000 1 1 1 1 1'),
 ('analysis_requests','analysis_requests_terminal_identity','30000 1 1 1 1 1 1 1 1 1'),
 ('analysis_requests','analysis_requests_terminal_generation','30000 30000 30000 30000 30000 1'),
 ('analysis_requests','analysis_requests_source_identity','32000 1 1 1 1 1 1'),
 ('settings',NULL,'2'),
 ('cluster_fragment_index_jobs',NULL,'2'),
 ('files',NULL,'3')";

/// The trim walks NEW's group in the generation index, newest first, and
/// probes each row's newer requests in the same index.
fn assert_trim_plan(conn: &Connection, trim: &str, stats: &str) {
    let trim = plan(conn, trim);
    assert!(
        trim.contains(
            "SEARCH generation USING INDEX analysis_requests_terminal_generation (file_id=? AND component=? AND target_node_id=?)"
        ) && trim.contains(
            "SEARCH newer USING INDEX analysis_requests_terminal_generation (file_id=? AND component=? AND target_node_id=? AND updated_at_ms>?)"
        ) && trim.contains("SEARCH files USING INTEGER PRIMARY KEY (rowid=?)"),
        "{stats}: the trim does not seek the generation index:\n{trim}"
    );
    assert_no(&trim, stats, &["SCAN", "AUTOMATIC", "TEMP B-TREE"]);
}

fn assert_sweep_plans(conn: &Connection, stats: &str) {
    let statements = trigger_statements(conn, "analysis_requests_bound_terminal_history");
    assert_eq!(statements.len(), 4, "{statements:#?}");
    assert_trim_plan(conn, &statements[0], stats);
    const FENCE: &str = "SEARCH settings USING COVERING INDEX sqlite_autoindex_settings_1 (key=?)";
    assert!(plan(conn, &statements[0]).contains(FENCE), "{stats}");
    let inserted = trigger_statements(conn, "analysis_requests_bound_terminal_generations");
    assert_eq!(inserted.len(), 1, "{inserted:#?}");
    assert_trim_plan(conn, &inserted[0], stats);
    let repeats = plan(conn, &statements[1]);
    assert!(
        repeats.contains(
            "SEARCH repeat USING INDEX analysis_requests_terminal_generation (file_id=? AND component=? AND target_node_id=? AND updated_at_ms<?)"
        ) && repeats.contains("SEARCH job USING COVERING INDEX sqlite_autoindex_cluster_fragment_index_jobs"),
        "{stats}: repeats are not sought in NEW's group:\n{repeats}"
    );
    assert_no(&repeats, stats, &["SCAN", "AUTOMATIC", "TEMP B-TREE"]);
    let window = plan(conn, &statements[2]);
    assert_eq!(
        window
            .matches("SEARCH analysis_requests USING COVERING INDEX sqlite_autoindex_analysis_requests_1 (request_id>?)")
            .count(),
        3,
        "{stats}: the window does not seek the primary key:\n{window}"
    );
    assert_no(&window, stats, &["SCAN", "TEMP B-TREE"]);
    let delete = plan(conn, &statements[3]);
    assert!(delete.contains(FENCE), "{stats}: {delete}");
    assert!(
        delete.contains(
            "SEARCH analysis_requests USING INDEX sqlite_autoindex_analysis_requests_1 (request_id>? AND request_id<?)"
        ) && delete.contains("SEARCH files USING INTEGER PRIMARY KEY (rowid=?)")
            && delete.contains(
                "SEARCH newer USING INDEX analysis_requests_terminal_generation (file_id=? AND component=? AND target_node_id=? AND updated_at_ms>?)"
            ),
        "{stats}: the sweep does not delete through the window:\n{delete}"
    );
    assert_no(&delete, stats, &["SCAN", "AUTOMATIC", "TEMP B-TREE"]);
}

/// The window and the delete seek by primary key with no statistics and
/// under production and adversarial `sqlite_stat1`.
#[test]
fn the_sweep_seeks_under_any_statistics() {
    let conn = current();
    assert!(MIGRATION_V3.contains(&format!("LIMIT 1 OFFSET {}", WINDOW - 1)));
    assert!(MIGRATION_V3.contains(&format!(
        "AND +updated_at_ms < NEW.updated_at_ms - {AGE_MS}"
    )));
    assert!(MIGRATION_V3.contains("LIMIT -1 OFFSET 20)"));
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
    assert_eq!(shape.len(), 5, "{shape:?}");
    assert_eq!(version(&shape).expect("exact"), Some(3));
    assert_eq!(version(&V2_SHAPE).expect("version 2"), Some(2));
    assert_eq!(version(&V1_SHAPE).expect("version 1"), Some(1));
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
        for sql in migration_statements(None, BEFORE_DISPATCH) {
            replica.execute_batch(&sql).expect("replica statement");
        }
        assert_eq!(
            version(&rows(&replica).expect("v2 shape")).expect("v2"),
            Some(BEFORE_DISPATCH)
        );
        for sql in migration_statements(Some(BEFORE_DISPATCH), VERSION) {
            replica.execute_batch(&sql).expect("replica statement");
        }
        assert_eq!(rows(&replica).expect("replica shape"), shape);
        // A replica at version 1 upgrades in place to the same shape.
        let upgraded = Connection::open_in_memory().expect("version 1 replica");
        upgraded.execute_batch(DEPENDENCIES).expect("dependencies");
        upgraded
            .execute_batch(legacy_trigger())
            .expect("published trigger");
        upgraded.execute_batch(SCHEMA).expect("version 1");
        assert_eq!(
            version(&rows(&upgraded).expect("v1 shape")).expect("v1"),
            Some(1)
        );
        for sql in migration_statements(Some(1), VERSION) {
            upgraded.execute_batch(&sql).expect("upgrade statement");
        }
        assert_eq!(rows(&upgraded).expect("upgraded shape"), shape);
    }
    conn.execute_batch("DELETE FROM analysis_history_sweep")
        .expect("damage");
    assert!(verify_sqlite(&conn).is_err(), "a missing cursor is refused");
}

/// Two nodes start at once and both upgrade. Read apart, one node's shape and
/// marker can straddle the other's commit and look corrupt; the one-statement
/// snapshot, even while it is being stepped, is one version or the other. A
/// marker or cursor that is really gone is still refused.
#[cfg(feature = "hiqlite-store")]
#[test]
fn a_peers_upgrade_between_two_reads_is_not_a_missing_marker() {
    fn snapshot(
        conn: &Connection,
        mut after_first: impl FnMut(),
    ) -> Result<Option<i64>, StoreError> {
        let mut statement = conn.prepare(&snapshot_sql()).expect("snapshot");
        let mut found = statement.query([]).expect("read");
        let (mut shape, mut marker) = (Vec::new(), 0);
        while let Some(row) = found.next().expect("row") {
            shape.push((row.get(0).expect("name"), row.get(1).expect("sql")));
            marker = row.get(2).expect("marker");
            if shape.len() == 1 {
                after_first();
            }
        }
        marked_version(&shape, marker)
    }
    for (before, upgrade) in [(1, MIGRATION_V2), (2, MIGRATION_V3)] {
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("sweep.db");
        let peer = Connection::open(&path).expect("peer");
        peer.execute_batch("PRAGMA journal_mode = WAL")
            .expect("wal");
        peer.execute_batch(DEPENDENCIES).expect("dependencies");
        peer.execute_batch(legacy_trigger()).expect("published");
        for migration in &[SCHEMA, MIGRATION_V2][..before] {
            peer.execute_batch(migration).expect("installed");
        }
        let before = i64::try_from(before).expect("version");
        let reader = Connection::open(&path).expect("reader");

        let shape = rows(&reader).expect("the shape alone");
        let seen = snapshot(&reader, || {
            peer.execute_batch(&format!("BEGIN IMMEDIATE; {upgrade}; COMMIT"))
                .expect("the peer upgrades");
        });
        assert_eq!(seen.expect("one snapshot"), Some(before));
        let marker = reader
            .query_row(MARKER_SQL, [], |row| row.get(0))
            .expect("the marker alone");
        assert_eq!(
            (version(&shape).expect("shape"), marker),
            (Some(before), before + 1),
            "separate reads straddle the upgrade"
        );
        assert!(marked_version(&shape, marker).is_err());
        assert_eq!(snapshot(&reader, || {}).expect("settled"), Some(before + 1));

        for lost in ["analysis_history_sweep", "analysis_history_sweep_schema"] {
            peer.execute_batch(&format!("BEGIN; DELETE FROM {lost}"))
                .expect("lose a row");
            assert!(snapshot(&peer, || {}).is_err(), "{lost}");
            peer.execute_batch("ROLLBACK").expect("restore");
        }
        peer.execute_batch("DROP TRIGGER analysis_requests_bound_terminal_generations")
            .expect("partial");
        assert!(snapshot(&peer, || {}).is_err(), "a partial shape");
    }
}
