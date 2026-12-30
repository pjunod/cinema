//! The statements that start, answer and prune checks.
use super::*;

const HOUR: i64 = 60 * 60 * 1000;

fn schema() -> rusqlite::Connection {
    let connection = rusqlite::Connection::open_in_memory().expect("database");
    for statement in MEMBERSHIP_SCHEMA {
        if statement.contains("TABLE IF NOT EXISTS cluster_replica_check") {
            connection.execute_batch(statement).expect(statement);
        }
    }
    connection
}

fn start(connection: &rusqlite::Connection, now: i64, interval: i64) -> usize {
    let started = connection
        .execute(START_SQL, rusqlite::params![now, "[]", interval])
        .expect("start");
    connection.execute(PRUNE_RESULTS_SQL, []).expect("prune");
    connection.execute(PRUNE_CHECKS_SQL, []).expect("prune");
    started
}

fn answer(connection: &rusqlite::Connection, node: &str, check: i64) {
    connection
        .execute(STORE_RESULT_SQL, rusqlite::params![node, 7, "{}", check])
        .expect("answer");
}

fn ids(connection: &rusqlite::Connection, table: &str, column: &str) -> Vec<i64> {
    connection
        .prepare(&format!("SELECT DISTINCT {column} FROM {table} ORDER BY 1"))
        .expect("ids")
        .query_map([], |row| row.get(0))
        .expect("ids")
        .collect::<Result<_, _>>()
        .expect("ids")
}

#[test]
fn a_check_starts_once_per_interval_and_a_wrong_clock_does_not_hold_it_back() {
    let connection = schema();
    assert_eq!(start(&connection, 100 * HOUR, 24 * HOUR), 1);
    assert_eq!(start(&connection, 100 * HOUR, 24 * HOUR), 0, "two leaders");
    assert_eq!(start(&connection, 123 * HOUR, 24 * HOUR), 0);
    assert_eq!(
        start(&connection, 123 * HOUR, 6 * HOUR),
        1,
        "after an incomplete one"
    );
    assert_eq!(
        start(&connection, 90 * HOUR, 24 * HOUR),
        1,
        "started in the future"
    );
}

#[test]
fn a_silent_nodes_last_answer_outlives_the_newest_checks() {
    let connection = schema();
    for check in 1..=70 {
        assert_eq!(start(&connection, check * 24 * HOUR, 24 * HOUR), 1);
        answer(&connection, "a", check);
        if check == 2 {
            answer(&connection, "silent", check);
        }
        if check == 10 {
            assert_eq!(
                ids(&connection, "cluster_replica_checks", "id"),
                [2, 8, 9, 10]
            );
        }
    }
    for (table, column) in [
        ("cluster_replica_checks", "id"),
        ("cluster_replica_check_results", "check_id"),
    ] {
        assert_eq!(ids(&connection, table, column), [68, 69, 70]);
    }
    // An answer to a check that was pruned meanwhile is dropped.
    answer(&connection, "late", 5);
    assert_eq!(
        ids(&connection, "cluster_replica_check_results", "check_id"),
        [68, 69, 70]
    );
}
