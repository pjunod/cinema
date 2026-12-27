use super::*;

const EAGER: ScanLimits = ScanLimits {
    work: Duration::ZERO,
    rest: Duration::ZERO,
    deadline: Duration::from_secs(60),
    wal_growth_bytes: u64::MAX,
};

fn database(sql: &str) -> rusqlite::Connection {
    let connection = rusqlite::Connection::open_in_memory().expect("replica check fixture");
    connection
        .execute_batch(sql)
        .expect("replica check fixture");
    connection
}

fn digest(connection: &rusqlite::Connection) -> ReplicaDigest {
    digest_replica(connection, EAGER, &|| false).expect("replica check fixture")
}

const BASE: &str = "CREATE TABLE jobs (id TEXT PRIMARY KEY, state, fence);
    CREATE TABLE _metadata (key TEXT PRIMARY KEY, data BLOB);
    CREATE TABLE _migrations (id INTEGER PRIMARY KEY, name TEXT, ts INTEGER, hash TEXT);
    CREATE VIRTUAL TABLE words USING fts5(terms);
    INSERT INTO jobs VALUES ('a', 'queued', 0), ('b', 'done', 1);
    INSERT INTO words VALUES ('one'), ('two');
    INSERT INTO _metadata VALUES ('meta', x'01');
    INSERT INTO _migrations VALUES (1, 'first', 100, 'h');";

#[test]
fn what_each_node_keeps_for_itself_is_not_compared() {
    let one = database(BASE);
    let other = database(BASE);
    other
        .execute_batch(
            "UPDATE _metadata SET data = x'02'; UPDATE _migrations SET ts = 200;
             DELETE FROM jobs WHERE id = 'a'; INSERT INTO jobs VALUES ('a', 'queued', 0);
             INSERT INTO words (words) VALUES ('optimize'); ANALYZE;",
        )
        .expect("replica check fixture");
    let compared = digest(&one);
    assert_eq!(
        compared,
        digest(&other),
        "local state, clocks, statistics, row order and index layout"
    );
    assert_eq!(
        compared.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "_migrations",
            "jobs",
            "sqlite_schema",
            "words_config",
            "words_content",
            "words_docsize",
        ]
    );
    assert_eq!(compared["jobs"].0, 2);
}

#[test]
fn every_kind_of_difference_changes_its_own_table_only() {
    let base = digest(&database(BASE));
    for (change, table) in [
        ("UPDATE jobs SET fence = 2 WHERE id = 'b'", "jobs"),
        ("UPDATE jobs SET fence = '1' WHERE id = 'b'", "jobs"),
        ("UPDATE jobs SET fence = 1.0 WHERE id = 'b'", "jobs"),
        ("UPDATE jobs SET fence = NULL WHERE id = 'b'", "jobs"),
        ("UPDATE jobs SET state = CAST(state AS BLOB)", "jobs"),
        ("DELETE FROM jobs WHERE id = 'a'", "jobs"),
        ("UPDATE _migrations SET hash = 'x'", "_migrations"),
        (
            "UPDATE words SET terms = 'six' WHERE rowid = 1",
            "words_content",
        ),
        ("CREATE INDEX jobs_state ON jobs(state)", "sqlite_schema"),
    ] {
        let changed = database(BASE);
        changed
            .execute_batch(change)
            .expect("replica check fixture");
        let changed = digest(&changed);
        let differing = base
            .keys()
            .filter(|key| base[*key] != changed[*key])
            .collect::<Vec<_>>();
        assert_eq!(differing, [table], "{change}");
    }
}

#[test]
fn a_scan_gives_up_at_each_of_its_limits() {
    let root = tempfile::tempdir().expect("replica check fixture");
    let path = root.path().join("live.db");
    let writer = rusqlite::Connection::open(&path).expect("replica check fixture");
    writer
        .execute_batch(
            "PRAGMA journal_mode=WAL; CREATE TABLE t (v); INSERT INTO t VALUES (1), (2);",
        )
        .expect("replica check fixture");
    let reader = rusqlite::Connection::open(&path).expect("replica check fixture");
    assert!(matches!(
        digest_replica(&reader, EAGER, &|| true),
        Err(ScanError::Stopped)
    ));
    let late = ScanLimits {
        deadline: Duration::ZERO,
        ..EAGER
    };
    assert!(matches!(
        digest_replica(&reader, late, &|| false),
        Err(ScanError::Deadline)
    ));
    // Writes that land during the scan grow the WAL.
    let bounded = ScanLimits {
        wal_growth_bytes: 1024,
        ..EAGER
    };
    let grow = || {
        writer
            .execute("INSERT INTO t VALUES (zeroblob(65536))", [])
            .expect("replica check fixture");
        false
    };
    assert!(matches!(
        digest_replica(&reader, bounded, &grow),
        Err(ScanError::WalGrowth)
    ));
}

fn answer(index: u64, tables: &[(&str, u64, &str)]) -> StoredResult {
    StoredResult {
        applied_index: index,
        tables: tables
            .iter()
            .map(|(table, rows, digest)| {
                (
                    (*table).to_owned(),
                    TableDigest(*rows, (*digest).to_owned()),
                )
            })
            .collect(),
    }
}

fn check(id: i64, requested_at_ms: i64, results: &[(&str, StoredResult)]) -> StoredCheck {
    StoredCheck {
        id,
        requested_at_ms,
        results: results
            .iter()
            .map(|(node, result)| ((*node).to_owned(), result.clone()))
            .collect(),
    }
}

fn member(node_id: &str, is_voter: bool) -> ReplicaMember<'_> {
    ReplicaMember {
        node_id,
        is_voter,
        reachable: true,
    }
}

const SAME: &[(&str, u64, &str)] = &[("files", 4, "f"), ("jobs", 2, "j")];

#[test]
fn a_differing_learner_or_voter_is_named_with_its_tables() {
    let members = [
        member("a", true),
        member("b", true),
        member("c", true),
        member("learner", false),
    ];
    let checks = [check(
        7,
        0,
        &[
            ("a", answer(9, SAME)),
            ("b", answer(9, SAME)),
            ("c", answer(9, &[("files", 4, "other"), ("jobs", 2, "j")])),
            ("learner", answer(9, &[("jobs", 5, "k"), ("extra", 0, "")])),
        ],
    )];
    let report = latest_report(&checks, &members, 1).expect("replica check fixture");
    assert_eq!(report.state, ReplicaCheckState::Complete);
    assert_eq!(report.applied_index, Some(9));
    assert!(report.undecided_tables.is_empty());
    let found = report
        .mismatches
        .iter()
        .map(|mismatch| (mismatch.node_id.as_str(), mismatch.summary()))
        .collect::<Vec<_>>();
    assert_eq!(
        found,
        [
            (
                "c",
                "this node's database differs from most voters in 1 table: \
                 files (4 rows, different content)"
                    .to_owned()
            ),
            (
                "learner",
                "this node's database differs from most voters in 3 tables: \
                 extra (unexpected table), files (missing), jobs (5 rows, expected 2)"
                    .to_owned()
            ),
        ]
    );
}

#[test]
fn an_answer_from_another_entry_is_missing_not_different() {
    let members = [member("a", true), member("b", true), member("c", true)];
    let checks = [check(
        1,
        0,
        &[
            ("a", answer(9, SAME)),
            ("b", answer(9, SAME)),
            ("c", answer(12, &[("jobs", 3, "later")])),
        ],
    )];
    let running = latest_report(&checks, &members, SETTLE_MS - 1).expect("replica check fixture");
    assert_eq!(running.state, ReplicaCheckState::Running);
    let settled = latest_report(&checks, &members, SETTLE_MS).expect("replica check fixture");
    assert_eq!(settled.state, ReplicaCheckState::Incomplete);
    assert_eq!(settled.missing_nodes, ["c"]);
    assert!(settled.mismatches.is_empty());
}

#[test]
fn voters_without_a_majority_name_the_table_and_no_node() {
    let members = [member("a", true), member("b", true)];
    let checks = [check(
        1,
        0,
        &[
            ("a", answer(9, SAME)),
            ("b", answer(9, &[("files", 4, "f"), ("jobs", 3, "x")])),
        ],
    )];
    let report = latest_report(&checks, &members, 1).expect("replica check fixture");
    assert_eq!(report.undecided_tables, ["jobs"]);
    assert!(report.mismatches.is_empty());
}

#[test]
fn a_running_check_does_not_hide_the_last_settled_one() {
    let members = [member("a", true), member("b", true)];
    let agreed = [("a", answer(9, SAME)), ("b", answer(9, SAME))];
    let checks = [check(2, 100, &[]), check(1, 0, &agreed)];
    let report = latest_report(&checks, &members, 200).expect("replica check fixture");
    assert_eq!(
        (report.check_id, report.state),
        (1, ReplicaCheckState::Complete)
    );
    assert_eq!(latest_report(&[], &members, 200), None);
    // A stopped node is reported by the roster, not awaited here.
    let stopped = [
        members[0],
        members[1],
        ReplicaMember {
            reachable: false,
            ..member("c", true)
        },
    ];
    let report = latest_report(&checks, &stopped, 200).expect("replica check fixture");
    assert_eq!(report.state, ReplicaCheckState::Complete);
}
