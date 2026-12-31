//! Source-only fixture helpers shared without discovering extra test bodies.
#[path = "title_extension_fixture.rs"]
pub(crate) mod title_extension_fixture;

#[allow(dead_code)]
pub(crate) const MANAGED_FIXTURE_SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE (name GLOB 'subtitle_managed_*' OR name GLOB 'subtitle_model_receipts*' OR tbl_name GLOB 'subtitle_managed_*' OR tbl_name GLOB 'subtitle_model_receipts*' OR name='background_job_required_resources') AND sql IS NOT NULL ORDER BY name";

pub(crate) fn managed_fixture_connection(version: i64) -> rusqlite::Connection {
    assert!(
        matches!(version, 1..=7),
        "only published managed fixture versions are recognized"
    );
    let expected = rusqlite::Connection::open_in_memory().expect("closed managed metadata witness");
    expected.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(id TEXT,kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT,target_node_id TEXT); CREATE TABLE background_job_commands(id TEXT,operation TEXT,request_json TEXT,result_json TEXT); CREATE VIEW background_job_required_resources AS SELECT 1;").expect("closed metadata dependencies");
    expected
        .execute_batch(include_str!("../../src/store/subtitle_managed_schema.sql"))
        .expect("published managed v1 objects");
    if version >= 2 {
        expected
            .execute_batch(include_str!(
                "../../src/store/subtitle_managed_resources_v2.sql"
            ))
            .expect("published managed v2 objects");
    }
    if version >= 3 {
        expected
            .execute_batch(include_str!(
                "../../src/store/subtitle_managed_resources_v3.sql"
            ))
            .expect("published managed v3 objects");
    }
    if version >= 4 {
        expected
            .execute_batch(include_str!(
                "../../src/store/subtitle_managed_resources_v4.sql"
            ))
            .expect("published managed v4 objects");
    }
    if version >= 5 {
        expected
            .execute_batch(include_str!(
                "../../src/store/subtitle_managed_resources_v5.sql"
            ))
            .expect("published managed v5 objects");
    }
    if version >= 6 {
        expected
            .execute_batch(include_str!(
                "../../src/store/subtitle_managed_resources_v6.sql"
            ))
            .expect("published managed v6 objects");
    }
    if version == 7 {
        expected
            .execute_batch(include_str!(
                "../../src/store/subtitle_managed_resources_v7.sql"
            ))
            .expect("published managed v7 objects");
    }
    expected
}
pub(crate) fn managed_fixture_rows(connection: &rusqlite::Connection) -> Vec<(String, String)> {
    connection
        .prepare(MANAGED_FIXTURE_SHAPE_SQL)
        .expect("managed shape query")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("managed shape rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("complete managed shape")
}
pub(crate) const SOURCE_FIXTURE_SCHEMA: &str = concat!(
    include_str!("../../src/store/background_jobs_foreground.sql"),
    include_str!("../../src/store/source_checkpoints.sql"),
    include_str!("../../src/store/background_jobs_source_interest.sql"),
    include_str!("../../src/store/background_jobs_source_service.sql"),
);

// These two receipt triggers attach to a Source table but belong to the
// command dispatch catalogue, which its own exact rewind checks separately.
pub(crate) const SOURCE_TAIL_SHAPE: &str = "SELECT type,name,sql FROM sqlite_master
 WHERE sql IS NOT NULL AND name NOT IN (
 'job_dispatch_source_lease_receipt_insert', 'job_dispatch_source_lease_receipt_update'
 ) AND (
 name GLOB 'foreground_source_*' OR name GLOB 'background_source_*'
 OR name GLOB 'playback_analysis_*' OR name='analysis_source_checkpoints'
 OR name='source_io_occupancy' OR name GLOB 'dispatch_turn_*'
 OR tbl_name GLOB 'foreground_source_*' OR tbl_name GLOB 'background_source_*'
 OR tbl_name GLOB 'playback_analysis_*' OR tbl_name='analysis_source_checkpoints'
 OR tbl_name GLOB 'dispatch_turn_*') ORDER BY type,name";

pub(crate) fn source_tail_objects(
    connection: &rusqlite::Connection,
) -> Vec<(String, String, String)> {
    connection
        .prepare(SOURCE_TAIL_SHAPE)
        .expect("source extension fixture inventory")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .expect("source extension fixture objects")
        .collect::<Result<_, _>>()
        .expect("complete source extension fixture objects")
}

/// The published v1 (v122 source, v124 dispatch, optional v136 live-title
/// dispatch) source tail objects.
pub(crate) fn published_source_tail(
    dispatch: bool,
    live_titles: bool,
) -> Vec<(String, String, String)> {
    source_tail_objects(&published_source_tail_witness(dispatch, live_titles))
}

/// The source tail of a store migrated by this binary (contracted leases).
#[allow(dead_code)]
pub(crate) fn current_source_tail() -> Vec<(String, String, String)> {
    let directory = tempfile::tempdir().expect("current source tail witness");
    let path = directory.path().join("current.db");
    drop(plurx_core::store::SqliteStore::open(&path).expect("current SQLite store"));
    source_tail_objects(&rusqlite::Connection::open(&path).expect("current catalogue"))
}

fn published_source_tail_witness(dispatch: bool, live_titles: bool) -> rusqlite::Connection {
    let expected = rusqlite::Connection::open_in_memory().expect("published source tail witness");
    expected.execute_batch(
        "CREATE TABLE background_jobs(id TEXT PRIMARY KEY,state TEXT,fence INTEGER);
         CREATE TABLE background_job_commands(id TEXT,operation TEXT,request_json TEXT,result_json TEXT);
         CREATE TABLE background_job_waiters(request_scope TEXT,request_id TEXT,state TEXT,updated_at_ms INTEGER);
         CREATE TABLE analysis_requests(request_id TEXT);",
    ).expect("published source tail dependencies");
    expected
        .execute_batch(SOURCE_FIXTURE_SCHEMA)
        .expect("published v122 source extension");
    if dispatch {
        expected
            .execute_batch(include_str!("../../src/store/background_job_turns.sql"))
            .expect("published v124 dispatch extension");
        if live_titles {
            expected
                .execute_batch(include_str!("../../src/store/background_job_turns_v2.sql"))
                .expect("published v136 dispatch migration");
        }
    }
    expected
}

/// The subtitle dispatch migration replaces just the held-viewer view.
/// An expanded cluster can carry either authority generation.
pub(crate) fn source_tail_matches_authority(
    installed: &[(String, String, String)],
    predecessor: &[(String, String, String)],
) -> bool {
    if installed == predecessor {
        return true;
    }
    if installed.len() != predecessor.len() {
        return false;
    }
    static AI_VIEWER: std::sync::OnceLock<(String, String, String)> = std::sync::OnceLock::new();
    let ai_viewer = AI_VIEWER.get_or_init(|| {
        let witness = published_source_tail_witness(true, true);
        witness
            .execute_batch(include_str!("../../src/store/background_job_turns_v3.sql"))
            .expect("published v145 dispatch authority");
        source_tail_objects(&witness)
            .into_iter()
            .find(|(_, name, _)| name == "dispatch_turn_translation_viewer")
            .expect("published AI viewer view")
    });
    installed.iter().zip(predecessor).all(|(actual, before)| {
        actual
            == if before.1 == ai_viewer.1 {
                ai_viewer
            } else {
                before
            }
    })
}

pub(crate) fn validated_source_tail_drops(
    objects: &[(String, String, String)],
    counts: &[(String, i64)],
    dispatch: bool,
    live_titles: bool,
    remove: impl Fn(&str) -> bool,
) -> Vec<String> {
    let expected = published_source_tail(dispatch, live_titles);
    assert!(
        objects == expected.as_slice()
            || live_titles && source_tail_matches_authority(objects, &expected),
        "exact published source tail required"
    );
    let expected_counts = objects
        .iter()
        .filter(|(kind, _, _)| kind == "table")
        .map(|(_, name, _)| (name.clone(), i64::from(name == "background_source_schema")))
        .collect::<Vec<_>>();
    assert_eq!(
        counts, expected_counts,
        "source custody, grants, checkpoints or dispatch demand must not be discarded"
    );
    let mut statements = Vec::new();
    for kind in ["trigger", "view", "table"] {
        for (_, name, _) in objects
            .iter()
            .filter(|(object_kind, name, _)| object_kind == kind && remove(name))
        {
            statements.push(format!(
                "DROP {} \"{}\";",
                kind.to_ascii_uppercase(),
                name.replace('"', "\"\"")
            ));
        }
    }
    statements
}

pub(crate) const SCAN_REQUEST_FIXTURE_SHAPE_SQL: &str = "SELECT type,name,sql FROM sqlite_master WHERE sql IS NOT NULL AND (name GLOB 'background_scan_request_v2*' OR tbl_name GLOB 'background_scan_request_v2*') ORDER BY type,name";

fn scan_request_fixture_objects(
    connection: &rusqlite::Connection,
) -> Vec<(String, String, String)> {
    connection
        .prepare(SCAN_REQUEST_FIXTURE_SHAPE_SQL)
        .expect("scan request sidecar inventory")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .expect("scan request sidecar objects")
        .collect::<Result<_, _>>()
        .expect("complete scan request sidecar objects")
}

/// The published v125 sidecar objects, built from the migration's own SQL.
pub(crate) fn scan_request_fixture_shape() -> Vec<(String, String, String)> {
    let expected = rusqlite::Connection::open_in_memory().expect("scan request witness");
    expected
        .execute_batch("CREATE TABLE background_library_requests(request_id TEXT PRIMARY KEY);")
        .expect("scan request sidecar dependency");
    expected
        .execute_batch(include_str!("../../src/store/scan_request_v2.sql"))
        .expect("published v125 scan request sidecar");
    scan_request_fixture_objects(&expected)
}

/// The pure removal plan for the v125 contract v2 scan request sidecar: the
/// exact published DDL, its one marker and no request facts, or no plan. Triggers first, then the tables;
/// the unique index goes with its table.
pub(crate) fn validated_scan_request_drops(
    objects: &[(String, String, String)],
    marker: (i64, i64),
    requests: i64,
) -> Vec<String> {
    assert_eq!(
        objects,
        scan_request_fixture_shape(),
        "exact published scan request sidecar required"
    );
    assert_eq!(
        marker,
        (1, 1),
        "the scan request sidecar requires its exact singleton marker"
    );
    assert_eq!(
        requests, 0,
        "targeted scan request facts must not be discarded"
    );
    let mut statements = Vec::new();
    for kind in ["trigger", "table"] {
        for (_, name, _) in objects
            .iter()
            .filter(|(object_kind, _, _)| object_kind == kind)
        {
            statements.push(format!(
                "DROP {} \"{}\";",
                kind.to_ascii_uppercase(),
                name.replace('"', "\"\"")
            ));
        }
    }
    statements
}

/// At v125, the validated sidecar removal; below it the sidecar must be absent.
fn scan_request_rewind_plan(connection: &rusqlite::Connection, version: i64) -> Vec<String> {
    let objects = scan_request_fixture_objects(connection);
    if version < 125 {
        assert!(
            objects.is_empty(),
            "a fixture before v125 cannot carry the scan request sidecar"
        );
        return Vec::new();
    }
    // Validate DDL before using any table identity in the inventory.
    assert_eq!(
        objects,
        scan_request_fixture_shape(),
        "exact published scan request sidecar required"
    );
    let marker: (i64, i64) = connection
        .query_row(
            "SELECT count(*),COALESCE(sum(singleton=1 AND version=1),0) FROM background_scan_request_v2_schema",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("scan request marker inventory");
    let requests: i64 = connection
        .query_row(
            "SELECT count(*) FROM background_scan_request_v2",
            [],
            |row| row.get(0),
        )
        .expect("scan request data inventory");
    validated_scan_request_drops(&objects, marker, requests)
}

/// Rewind an owned v126 fixture to published v125: the exact managed v5
/// resource view and marker return to v4. Managed operations, receipts and
/// every reservation stay as they are; only the requirement view changes.
#[allow(dead_code)]
pub(crate) fn rewind_empty_targeted_managed_to_v125(connection: &rusqlite::Connection) {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("fixture targeted managed ordinal");
    assert_eq!(
        version, 126,
        "only the published v126 managed generation may be rewound"
    );
    assert_eq!(
        managed_fixture_rows(connection),
        managed_fixture_rows(&managed_fixture_connection(5)),
        "exact published managed v5 shape required"
    );
    let marker: i64 = connection
        .query_row(
            "SELECT count(*) FROM subtitle_managed_schema WHERE singleton=1 AND version=5",
            [],
            |row| row.get(0),
        )
        .expect("managed v5 marker");
    assert_eq!(marker, 1, "managed v5 requires its exact singleton marker");
    connection
        .execute_batch(&format!(
            "SAVEPOINT targeted_managed_fixture; {} PRAGMA user_version=125; RELEASE targeted_managed_fixture;",
            include_str!("../../src/store/subtitle_managed_resources_v4.sql")
        ))
        .expect("atomic targeted managed fixture rewind");
}

/// Rewind an owned v125 fixture to published v124: only the exact empty
/// scan request sidecar is removed.
#[allow(dead_code)]
pub(crate) fn rewind_empty_scan_request_to_v124(connection: &rusqlite::Connection) {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("fixture scan request ordinal");
    assert_eq!(
        version, 125,
        "only the published v125 sidecar may be rewound"
    );
    let statements = scan_request_rewind_plan(connection, version).join("\n");
    connection
        .execute_batch(&format!(
            "SAVEPOINT scan_request_fixture; {statements} PRAGMA user_version=124; RELEASE scan_request_fixture;"
        ))
        .expect("atomic scan request fixture rewind");
}

/// Rewind an owned, empty v122-v126 source tail to published v121 (the v125
/// scan request sidecar first, through its own validated plan).
/// Managed operations and receipts remain intact while their exact resource
/// view and marker return to v3. Source custody, grants and checkpoints refuse.
fn source_extension_rewind_plan(
    connection: &rusqlite::Connection,
    restore_managed: bool,
) -> String {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("fixture source extension ordinal");
    assert!(
        matches!(version, 122..=126),
        "only published source extensions may be rewound"
    );
    let sidecar = scan_request_rewind_plan(connection, version);
    let objects = source_tail_objects(connection);
    let counts = objects
        .iter()
        .filter(|(kind, _, _)| kind == "table")
        .map(|(_, name, _)| {
            let count: i64 = connection
                .query_row(
                    &format!(r#"SELECT count(*) FROM "{}""#, name.replace('"', r#""""#)),
                    [],
                    |row| row.get(0),
                )
                .expect("source tail accepted data inventory");
            (name.clone(), count)
        })
        .collect::<Vec<_>>();
    let mut statements = sidecar;
    statements.extend(validated_source_tail_drops(
        &objects,
        &counts,
        version >= 124,
        false,
        |_| true,
    ));
    let marker: i64 = connection
        .query_row(
            "SELECT count(*) FROM background_source_schema WHERE singleton=1 AND version=1",
            [],
            |row| row.get(0),
        )
        .expect("source tail exact marker");
    assert_eq!(marker, 1, "source tail requires its exact singleton marker");
    let managed_version = match version {
        122 => 3,
        123..=125 => 4,
        _ => 5,
    };
    assert_eq!(
        managed_fixture_rows(connection),
        managed_fixture_rows(&managed_fixture_connection(managed_version)),
        "source tail requires its exact published managed generation"
    );
    let marker: i64 = connection
        .query_row(
            "SELECT count(*) FROM subtitle_managed_schema WHERE singleton=1 AND version=?1",
            [managed_version],
            |row| row.get(0),
        )
        .expect("managed generation marker");
    assert_eq!(
        marker, 1,
        "managed generation marker must match the source ordinal"
    );
    if restore_managed && managed_version >= 4 {
        statements
            .push(include_str!("../../src/store/subtitle_managed_resources_v3.sql").to_owned());
    }
    if restore_managed {
        statements.push("PRAGMA user_version=121;".to_owned());
    }
    statements.join("\n")
}

/// The v127 adjunct exactly as published: metadata-only index coordination
/// and the v3 copy index, spelled as the migration spells them.
const COORDINATION_FIXTURE_SCHEMA: &str = concat!(
    include_str!("../../src/store/analysis_coordination.sql"),
    "\n-- next statement\n",
    include_str!("../../src/store/copy_index_v3.sql"),
);

/// v127 replaces this v124 trigger rather than adding it.
const REPLACED_RESERVATION_TRIGGER: &str = "analysis_source_reserve_on_claim";

pub(crate) fn coordination_tail_witness() -> Vec<(String, String, String)> {
    let witness = rusqlite::Connection::open_in_memory().expect("published coordination witness");
    witness
        .execute_batch(
            "CREATE TABLE analysis_requests(request_id TEXT PRIMARY KEY,state TEXT,fence INTEGER);
             CREATE TABLE analysis_source_reservations(request_id TEXT);
             CREATE TABLE background_job_commands(id TEXT,operation TEXT,request_json TEXT,result_json TEXT);",
        )
        .expect("published coordination dependencies");
    witness
        .execute_batch(COORDINATION_FIXTURE_SCHEMA)
        .expect("published v127 coordination extension");
    let mut inventory = witness
        .prepare(
            "SELECT type,name,sql FROM sqlite_master WHERE sql IS NOT NULL
              AND name NOT IN ('analysis_requests','analysis_source_reservations','background_job_commands')
              ORDER BY type,name",
        )
        .expect("coordination witness inventory");
    inventory
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .expect("coordination witness objects")
        .collect::<Result<_, _>>()
        .expect("complete coordination witness")
}

/// The v124 definition v127 replaced, from its own published migration.
pub(crate) fn published_v124_reservation_trigger() -> &'static str {
    let mut statements = include_str!("../../src/store/background_jobs_viewer_analysis.sql")
        .split("-- next statement")
        .filter(|statement| {
            statement.contains(&format!(
                "CREATE TRIGGER IF NOT EXISTS {REPLACED_RESERVATION_TRIGGER}\n"
            ))
        });
    let statement = statements
        .next()
        .expect("published v124 reservation trigger");
    assert!(
        statements.next().is_none(),
        "one published v124 reservation trigger"
    );
    statement
}

/// Plan the rewind of an owned, empty v127/v128 tail to published v126.
/// Coordination roles, interests, designations and every v3 copy index row
/// refuse; the v124 claim reservation trigger and the managed v5 view return.
fn coordination_tail_rewind_plan(connection: &rusqlite::Connection) -> Option<String> {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("fixture coordination ordinal");
    if version <= 126 {
        return None;
    }
    assert!(
        matches!(version, 127 | 128),
        "only published coordination tails may be rewound"
    );
    let expected = coordination_tail_witness();
    let names = expected
        .iter()
        .map(|(_, name, _)| format!("'{}'", name.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(",");
    let installed: Vec<(String, String, String)> = connection
        .prepare(&format!(
            "SELECT type,name,sql FROM sqlite_master WHERE sql IS NOT NULL
              AND (name IN ({names}) OR tbl_name IN ({names})) ORDER BY type,name"
        ))
        .expect("coordination fixture inventory")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .expect("coordination fixture objects")
        .collect::<Result<_, _>>()
        .expect("complete coordination fixture objects");
    assert_eq!(
        installed, expected,
        "exact published coordination tail required"
    );
    let counts = expected
        .iter()
        .filter(|(kind, _, _)| kind == "table")
        .map(|(_, name, _)| {
            let count: i64 = connection
                .query_row(
                    &format!(r#"SELECT count(*) FROM "{}""#, name.replace('"', r#""""#)),
                    [],
                    |row| row.get(0),
                )
                .expect("coordination tail accepted data inventory");
            (name.clone(), count)
        })
        .collect::<Vec<_>>();
    let expected_counts = expected
        .iter()
        .filter(|(kind, _, _)| kind == "table")
        .map(|(_, name, _)| {
            (
                name.clone(),
                i64::from(name == "analysis_coordination_schema"),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        counts, expected_counts,
        "coordination roles, designations or copy index rows must not be discarded"
    );
    let marker: i64 = connection
        .query_row(
            "SELECT count(*) FROM analysis_coordination_schema WHERE singleton=1 AND version=1",
            [],
            |row| row.get(0),
        )
        .expect("coordination tail exact marker");
    assert_eq!(
        marker, 1,
        "coordination tail requires its exact singleton marker"
    );
    let managed_version = if version == 128 { 6 } else { 5 };
    assert_eq!(
        managed_fixture_rows(connection),
        managed_fixture_rows(&managed_fixture_connection(managed_version)),
        "coordination tail requires its exact published managed generation"
    );
    let managed_marker: (i64, i64) = connection
        .query_row(
            "SELECT count(*),count(*) FILTER (WHERE singleton=1 AND version=?1) FROM subtitle_managed_schema",
            [managed_version],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("coordination tail managed marker");
    assert_eq!(
        managed_marker,
        (1, 1),
        "managed generation marker must match the coordination ordinal"
    );
    let mut statements = Vec::new();
    for kind in ["trigger", "table"] {
        for (_, name, _) in expected
            .iter()
            .filter(|(object_kind, _, _)| object_kind == kind)
        {
            statements.push(format!(
                "DROP {} \"{}\";",
                kind.to_ascii_uppercase(),
                name.replace('"', "\"\"")
            ));
        }
    }
    statements.push(published_v124_reservation_trigger().to_owned());
    if managed_version == 6 {
        statements
            .push(include_str!("../../src/store/subtitle_managed_resources_v5.sql").to_owned());
    }
    statements.push("PRAGMA user_version=126;".to_owned());
    Some(statements.join("\n"))
}

/// Run `body` inside one savepoint: a refusal anywhere in it leaves the
/// fixture exactly as it was, even inside an outer fixture transaction.
pub(crate) fn within_fixture_savepoint(connection: &rusqlite::Connection, body: impl FnOnce()) {
    connection
        .execute_batch("SAVEPOINT coordination_fixture;")
        .expect("open fixture savepoint");
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(()) => connection
            .execute_batch("RELEASE coordination_fixture;")
            .expect("release fixture savepoint"),
        Err(refusal) => {
            connection
                .execute_batch("ROLLBACK TO coordination_fixture; RELEASE coordination_fixture;")
                .expect("roll back refused fixture rewind");
            std::panic::resume_unwind(refusal);
        }
    }
}

/// The published trigger `name` from one migration's own statements.
pub(crate) fn published_trigger(migration: &str, name: &str) -> String {
    let mut statements = migration
        .split("-- next statement")
        .filter(|statement| statement.contains(&format!("CREATE TRIGGER IF NOT EXISTS {name}\n")));
    let statement = statements
        .next()
        .expect("published trigger")
        .trim()
        .to_owned();
    assert!(statements.next().is_none(), "one published {name}");
    statement
}

/// Rewind v134 (F+ curve fits) to v133: the exact marker is required and
/// stored fits refuse; the extension's own objects go.
pub(crate) fn rewind_dv_refit_to_v133(connection: &rusqlite::Connection) {
    rewind_empty_curation_to_v134(connection);
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("fixture F+ ordinal");
    if version != 134 {
        return;
    }
    let marker: i64 = connection
        .query_row(
            "SELECT count(*) FROM background_dv_refit_schema WHERE singleton=1 AND version=1",
            [],
            |row| row.get(0),
        )
        .expect("F+ marker");
    assert_eq!(marker, 1, "F+ curve fits require their exact marker");
    let rows: i64 = connection
        .query_row(
            "SELECT (SELECT count(*) FROM background_dv_refit_titles)
              + (SELECT count(*) FROM background_dv_refit_scenes)
              + (SELECT count(*) FROM background_dv_refit_outcomes)",
            [],
            |row| row.get(0),
        )
        .expect("F+ fixture data");
    assert_eq!(rows, 0, "stored F+ fits cannot be rewound");
    let objects: Vec<(String, String)> = connection
        .prepare(
            "SELECT type,name FROM sqlite_master WHERE name GLOB 'background_dv_refit_*'
              AND type IN ('trigger','table') ORDER BY type DESC,name",
        )
        .expect("F+ objects")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("F+ object rows")
        .collect::<Result<_, _>>()
        .expect("F+ object inventory");
    let mut plan: Vec<String> = objects
        .iter()
        .map(|(kind, name)| format!("DROP {} {name};", kind.to_ascii_uppercase()))
        .collect();
    plan.push("PRAGMA user_version=133;".into());
    connection
        .execute_batch(&plan.join("\n"))
        .expect("published F+ rewind");
}

/// The title-v2 extension is removed by the shared exact title teardown.
/// First validate its complete published shape and absence of accepted work;
/// keep the objects until that teardown while lowering the unrelated tail.
pub(crate) fn rewind_title_v2_to_v131(connection: &rusqlite::Connection) {
    rewind_dv_refit_to_v133(connection);
    rewind_empty_delegation_to_v132(connection);
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("title continuation ordinal");
    if version != 132 {
        return;
    }
    title_extension_fixture::require_fixture_marker(connection, "dv_title_jobs_schema", 2);
    let actual = connection
        .prepare(title_extension_fixture::TITLE_FIXTURE_SHAPE_SQL)
        .expect("title v2 shape")
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .expect("title v2 shape rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("complete title v2 shape");
    let marker: i64 = connection
        .query_row(
            "SELECT count(*) FROM dv_title_jobs_schema WHERE singleton=1 AND version=2",
            [],
            |row| row.get(0),
        )
        .expect("exact title v2 marker");
    let retained: i64 = connection.query_row(
        "SELECT (SELECT count(*) FROM dv_title_jobs_demand) + (SELECT count(*) FROM background_jobs WHERE kind='dv_title_scan') + (SELECT count(*) FROM background_job_commands WHERE operation IN ('bind_dv_title','publish_dv_title')) + (SELECT count(*) FROM files WHERE json_valid(probe_json) AND (json_type(probe_json,'$.plurx_dv_title_v1') IS NOT NULL OR json_type(probe_json,'$.plurx_dv_fel_requests_v3') IS NOT NULL))",
        [], |row| row.get(0)).expect("complete title v2 retained data");
    let _ = title_extension_fixture::validated_empty_title_rewind(&actual, 2, marker, retained);
    within_fixture_savepoint(connection, || {
        connection
            .execute_batch(&title_extension_fixture::published_title_v1_restore_plan())
            .expect("restore exact published v1 title topology");
        title_extension_fixture::assert_title_fixture_generation(connection, 1);
        connection
            .execute_batch("PRAGMA user_version=131;")
            .expect("owned empty title v2 tail");
    });
}

fn storage_domain_pending_fixture_objects(
    catalogue: &rusqlite::Connection,
) -> Vec<(String, String, String)> {
    catalogue
        .prepare(STORAGE_PENDING_FIXTURE_SHAPE_SQL)
        .expect("storage domain fixture inventory")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .expect("storage domain fixture objects")
        .collect::<Result<_, _>>()
        .expect("complete storage domain fixture objects")
}

/// The exact published v131 pending-domain extension, before root overlays.
pub(crate) fn storage_domain_pending_fixture_shape() -> Vec<(String, String, String)> {
    published_storage_pending_fixture_shape()
}

/// Rewind an owned, empty v131 storage-domain extension to published v130.
/// Desired configuration is user data, including an already settled revision,
/// so no pending-table row may be discarded by a historical fixture.
pub(crate) const STORAGE_PENDING_FIXTURE_SHAPE_SQL: &str =
    "SELECT type,name,sql FROM sqlite_master WHERE sql IS NOT NULL AND (
        name IN ('background_storage_domain_pending','background_storage_domains_live',
        'background_storage_domain_changed_roots','background_storage_domain_disturbed',
        'background_storage_domain_holders','background_storage_domain_affected_jobs',
        'background_storage_domains_apply','background_storage_domain_pending_schema')
        OR tbl_name IN ('background_storage_domain_pending','background_storage_domains_live',
        'background_storage_domain_changed_roots','background_storage_domain_disturbed',
        'background_storage_domain_holders','background_storage_domain_affected_jobs',
        'background_storage_domains_apply','background_storage_domain_pending_schema'))
        ORDER BY type,name";

pub(crate) const STORAGE_PENDING_REWIND_SQL: &str =
    "DROP TRIGGER IF EXISTS adaptive_source_scope_legacy_apply;
             DROP VIEW IF EXISTS adaptive_source_scope_mapping_blockers;
             DROP VIEW IF EXISTS adaptive_source_scope_changes;
             DROP VIEW IF EXISTS adaptive_source_scope_holders;
             DROP TRIGGER background_storage_domains_apply;
             DROP VIEW background_storage_domain_affected_jobs;
             DROP VIEW background_storage_domain_disturbed;
             DROP VIEW background_storage_domain_changed_roots;
             DROP VIEW background_storage_domain_holders;
             DROP VIEW background_storage_domains_live;
             DROP TABLE background_storage_domain_pending_schema;
             DROP TABLE background_storage_domain_pending;
             PRAGMA user_version=130;";

/// The exact published pending-domain extension, before root overlays.
pub(crate) fn published_storage_pending_fixture_shape() -> Vec<(String, String, String)> {
    let witness = rusqlite::Connection::open_in_memory().expect("published storage domain witness");
    witness.execute_batch("CREATE TABLE background_job_commands(id TEXT,operation TEXT,request_json TEXT,result_json TEXT);")
        .expect("storage domain trigger dependency");
    witness
        .execute_batch(include_str!("../../src/store/storage_domain_pending.sql"))
        .expect("published v131 storage domain extension");
    storage_domain_pending_fixture_objects(&witness)
}

fn rewind_empty_storage_domain_pending_to_v130(connection: &rusqlite::Connection) {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("fixture storage domain pending ordinal");
    if version <= 130 {
        return;
    }
    assert_eq!(
        version, 131,
        "only the published v131 storage domain tail may be rewound"
    );
    assert_eq!(
        storage_domain_pending_fixture_objects(connection),
        storage_domain_pending_fixture_shape(),
        "exact published storage domain tail required"
    );
    let marker: (i64, i64) = connection.query_row(
        "SELECT count(*),count(*) FILTER (WHERE singleton=1 AND version=1) FROM background_storage_domain_pending_schema",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).expect("storage domain pending exact marker");
    assert_eq!(
        marker,
        (1, 1),
        "storage domain pending requires its exact singleton marker"
    );
    let accepted: i64 = connection
        .query_row(
            "SELECT count(*) FROM background_storage_domain_pending",
            [],
            |row| row.get(0),
        )
        .expect("storage domain pending accepted data inventory");
    assert_eq!(
        accepted, 0,
        "desired storage domain configuration must not be discarded"
    );
    // Validate the entire extension before removing anything. The savepoint
    // also protects direct callers from a refused or failed DDL statement.
    within_fixture_savepoint(connection, || {
        connection
            .execute_batch(STORAGE_PENDING_REWIND_SQL)
            .expect("published storage domain pending rewind");
    });
}

/// Rewind v130 (offload: `items.offloaded_at` and its two clearing triggers)
/// to v129. No item may still be offloaded: an offload mark is accepted data
/// the rewind would silently discard, so it refuses like every other tail.
fn rewind_offload_to_v129(connection: &rusqlite::Connection) {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("fixture offload ordinal");
    if version != 130 {
        return;
    }
    let offloaded: i64 = connection
        .query_row(
            "SELECT count(*) FROM items WHERE offloaded_at IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .expect("offload marks");
    assert_eq!(
        offloaded, 0,
        "historical fixture must not discard offloaded items"
    );
    connection
        .execute_batch(
            "DROP TRIGGER items_offloaded_clear_on_file_insert;
             DROP TRIGGER items_offloaded_clear_on_file_move;
             ALTER TABLE items DROP COLUMN offloaded_at;
             PRAGMA user_version=129;",
        )
        .expect("published offload rewind");
}

pub(crate) const CUSTODY_RETENTION_FIXTURE_SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name IN ('background_custody_retention_schema','background_job_enqueue_command','background_job_maintenance_command','background_source_custody_owner_work') AND sql IS NOT NULL ORDER BY name";

fn custody_retention_shape(connection: &rusqlite::Connection) -> Vec<(String, String)> {
    connection
        .prepare(CUSTODY_RETENTION_FIXTURE_SHAPE_SQL)
        .expect("custody retention fixture inventory")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("custody retention fixture objects")
        .collect::<Result<_, _>>()
        .expect("complete custody retention fixture objects")
}

pub(crate) fn validated_custody_retention_rewind(shape: &[(String, String)]) -> [String; 6] {
    let expected =
        rusqlite::Connection::open_in_memory().expect("published custody retention witness");
    expected
        .execute_batch(
            "CREATE TABLE background_job_commands(id TEXT);
         CREATE TABLE background_source_custody(owner_kind TEXT,work_id TEXT);",
        )
        .expect("published custody retention dependencies");
    expected
        .execute_batch(include_str!(
            "../../src/store/background_jobs_custody_retention.sql"
        ))
        .expect("published v129 custody retention");
    assert_eq!(
        shape,
        custody_retention_shape(&expected),
        "exact published custody retention required"
    );
    custody_retention_rewind_plan()
}

pub(crate) fn custody_retention_rewind_plan() -> [String; 6] {
    [
        "DROP TABLE background_custody_retention_schema;".to_owned(),
        "DROP INDEX background_source_custody_owner_work;".to_owned(),
        "DROP TRIGGER background_job_enqueue_command;".to_owned(),
        "DROP TRIGGER background_job_maintenance_command;".to_owned(),
        format!(
            "{};",
            published_trigger(
                include_str!("../../src/store/background_jobs_retention.sql"),
                "background_job_enqueue_command"
            )
            .trim_end_matches(';')
        ),
        format!(
            "{};",
            published_trigger(
                include_str!("../../src/store/background_jobs_receipt_pressure.sql"),
                "background_job_maintenance_command"
            )
            .trim_end_matches(';')
        ),
    ]
}

/// Rewind v129 (retention keeps a charged custody's owner job) to v128: the
/// exact marker is required; the v85 enqueue and v86 upkeep triggers return.
fn rewind_custody_retention_to_v128(connection: &rusqlite::Connection) {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("fixture custody retention ordinal");
    if version != 129 {
        return;
    }
    let marker: i64 = connection
        .query_row(
            "SELECT count(*) FROM background_custody_retention_schema WHERE singleton=1 AND version=1",
            [],
            |row| row.get(0),
        )
        .expect("custody retention marker");
    assert_eq!(marker, 1, "custody retention requires its exact marker");
    let plan = validated_custody_retention_rewind(&custody_retention_shape(connection));
    connection
        .execute_batch(&format!("{}\nPRAGMA user_version=128;", plan.join("\n")))
        .expect("published custody retention rewind");
}

/// One published statement of a migration, found by its opening text.
fn published_statement(migration: &str, opening: &str) -> String {
    let mut statements = migration
        .split("-- next statement")
        .map(str::trim)
        .filter(|statement| {
            statement
                .lines()
                .skip_while(|line| line.trim_start().starts_with("--"))
                .collect::<Vec<_>>()
                .join("\n")
                .starts_with(opening)
        });
    let statement = statements.next().expect("published statement").to_owned();
    assert!(statements.next().is_none(), "one published {opening}");
    format!("{};", statement.trim_end_matches(';'))
}

// Inventory every lease-owned object (including foreign-named indexes/triggers)
// and every existing object the rewind replaces. Validate before any DROP can
// hide hostile drift from the older extensions' own strict validators.
// The reader turns charge from two triggers on `source_leases` and are
// rewound on their own.
pub(crate) const SOURCE_LEASE_REWIND_SHAPE_SQL: &str = "SELECT type,name,sql FROM sqlite_master
 WHERE sql IS NOT NULL AND name NOT GLOB 'reader_turn_*' AND (
 name GLOB 'source_lease*' OR tbl_name GLOB 'source_lease*'
 OR name IN (
 'background_job_required_resources','analysis_required_resources',
 'dispatch_turn_library_resources','dispatch_turn_contenders',
 'dispatch_turn_ordinary_occupancy','dispatch_turn_independent',
 'background_storage_domain_holders','background_storage_domain_disturbed',
 'background_storage_domain_affected_jobs','background_source_pause_effects',
 'background_source_resume_effects','background_job_enqueue_command',
 'background_job_maintenance_command','background_custody_retention_schema',
 'background_source_custody_owner_work')
 OR tbl_name IN (
 'background_job_required_resources','analysis_required_resources',
 'dispatch_turn_library_resources','dispatch_turn_contenders',
 'dispatch_turn_ordinary_occupancy','dispatch_turn_independent',
 'background_storage_domain_holders','background_storage_domain_disturbed',
 'background_storage_domain_affected_jobs','background_source_pause_effects',
 'background_source_resume_effects','background_job_enqueue_command',
 'background_job_maintenance_command','background_custody_retention_schema',
 'background_source_custody_owner_work')) ORDER BY type,name";

pub(crate) fn source_lease_rewind_objects(
    connection: &rusqlite::Connection,
) -> Vec<(String, String, String)> {
    connection
        .prepare(SOURCE_LEASE_REWIND_SHAPE_SQL)
        .expect("source lease rewind inventory")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .expect("source lease rewind rows")
        .collect::<Result<_, _>>()
        .expect("complete source lease rewind inventory")
}

pub(crate) const M7_FIXTURE_SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_schema WHERE sql IS NOT NULL AND (name GLOB 'dv_m7_*' OR tbl_name GLOB 'dv_m7_*') ORDER BY name";
pub(crate) const M7_FIXTURE_COUNT_SQL: &str =
    "SELECT (SELECT count(*) FROM dv_m7_candidate_attempts_v1)
    + (SELECT count(*) FROM dv_m7_title_outcomes_v1)
    + (SELECT count(*) FROM dv_m7_rate_supersessions_v1) AS value";

fn m7_fixture_shape(connection: &rusqlite::Connection) -> Vec<(String, String)> {
    connection
        .prepare(M7_FIXTURE_SHAPE_SQL)
        .expect("fixture M7 objects")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("fixture M7 rows")
        .collect::<Result<_, _>>()
        .expect("complete fixture M7 catalog")
}

struct CurrentRewindShapes {
    leases: Vec<(String, String, String)>,
    m7: Vec<(String, String)>,
}

fn current_rewind_shapes() -> &'static CurrentRewindShapes {
    static EXPECTED: std::sync::OnceLock<CurrentRewindShapes> = std::sync::OnceLock::new();
    EXPECTED.get_or_init(|| {
        let directory = tempfile::tempdir().expect("current rewind witness");
        let path = directory.path().join("current.db");
        drop(plurx_core::store::SqliteStore::open(&path).expect("canonical current SQLite store"));
        let witness = rusqlite::Connection::open(&path).expect("current rewind catalogue");
        CurrentRewindShapes {
            leases: source_lease_rewind_objects(&witness),
            m7: m7_fixture_shape(&witness),
        }
    })
}

pub(crate) fn current_source_lease_rewind_shape() -> &'static [(String, String, String)] {
    &current_rewind_shapes().leases
}

pub(crate) fn validated_empty_m7_rewind(
    shape: &[(String, String)],
    records: i64,
) -> [&'static str; 5] {
    // SQLite executes the migration batch with its semicolon, while the
    // replicated installer executes individual statements without it. The
    // stored SQL can differ in trailing whitespace between those paths.
    let catalogue = shape.iter().map(|(name, sql)| (name, sql.trim_end()));
    let expected = current_rewind_shapes()
        .m7
        .iter()
        .map(|(name, sql)| (name, sql.trim_end()));
    assert_eq!(
        catalogue.collect::<Vec<_>>(),
        expected.collect::<Vec<_>>(),
        "exact M7 catalog required"
    );
    assert_eq!(records, 0, "historical fixture must not discard M7 records");
    [
        "DROP TRIGGER dv_m7_title_outcomes_v1_publish;",
        "DROP TRIGGER dv_m7_title_outcomes_v1_retire;",
        "DROP TABLE dv_m7_rate_supersessions_v1;",
        "DROP TABLE dv_m7_title_outcomes_v1;",
        "DROP TABLE dv_m7_candidate_attempts_v1;",
    ]
}

fn verify_current_source_lease_rewind_shape(connection: &rusqlite::Connection) {
    assert_eq!(
        source_lease_rewind_objects(connection).as_slice(),
        current_source_lease_rewind_shape(),
        "exact current source lease and overlaid catalogue required before rewind"
    );
    let marker: (i64, i64) = connection
        .query_row(
            "SELECT count(*),count(*) FILTER (WHERE singleton=1 AND version=3) FROM source_lease_schema",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("contracted source lease marker");
    assert_eq!(
        marker,
        (1, 1),
        "current lease rewind requires its singular contracted marker"
    );
}

/// Rewind the M7 tail on an owned, empty historical fixture.
fn rewind_empty_m7_to_v141(connection: &rusqlite::Connection) {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("fixture M7 ordinal");
    if version != 144 {
        return;
    }
    let shape = m7_fixture_shape(connection);
    let records = connection
        .query_row(M7_FIXTURE_COUNT_SQL, [], |row| row.get(0))
        .expect("count fixture M7 records");
    let drops = validated_empty_m7_rewind(&shape, records);
    within_fixture_savepoint(connection, || {
        connection
            .execute_batch(&drops.join("\n"))
            .expect("empty M7 fixture rewind");
        connection
            .pragma_update(None, "user_version", 141)
            .expect("rewind M7 ordinal");
    });
}

/// Rewind an owned, empty v140/v141 source-lease tail to pre-lease v139:
/// drop the lease objects and restore the v1 source owners and the four
/// dependents the expand replaced, from their own published text.
fn rewind_empty_source_leases_to_v139(connection: &rusqlite::Connection) {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("fixture source lease ordinal");
    if version != 141 {
        return;
    }
    verify_current_source_lease_rewind_shape(connection);
    // A job or analysis lease is also recorded by its owner's claim and
    // reservations; playback, attestation and offline leases are not.
    let leases: i64 = connection
        .query_row(SOURCE_LEASE_UNOWNED_SQL, [], |row| row.get(0))
        .expect("source leases");
    assert_eq!(
        leases, 0,
        "historical fixture must not discard source leases"
    );
    let mut plan = source_lease_rewind_plan();
    plan.push("PRAGMA user_version=139;".to_owned());
    connection
        .execute_batch(&plan.join("\n"))
        .expect("published source lease rewind");
}

/// Leases that only the lease table records (playback, attestation,
/// offline), plus receipt provenance the v1 catalogue cannot represent;
/// a rewind that would discard either is refused.
pub(crate) const SOURCE_LEASE_UNOWNED_SQL: &str =
    "SELECT count(*)+(SELECT count(*) FROM source_lease_receipt_sources) AS value FROM source_leases WHERE owner_kind NOT IN ('job','analysis')";

/// The statements that take a contracted (v3) source-lease tail back to
/// the published v1 source owners, on either backend: the managed v7 and
/// analysis-scope (v138) resource views the expand replaced come back
/// exactly. The claim effects are left as they are: the replicated rewind
/// restores their v1 text itself, SQLite's v132 already has the open-ended
/// text.
pub(crate) fn source_lease_rewind_plan() -> Vec<String> {
    let foreground = include_str!("../../src/store/background_jobs_foreground.sql");
    let turns = include_str!("../../src/store/background_job_turns.sql");
    let pending = include_str!("../../src/store/storage_domain_pending.sql");
    let retention = include_str!("../../src/store/background_jobs_custody_retention.sql");
    let managed_v7 = include_str!("../../src/store/subtitle_managed_resources_v7.sql");
    let analysis = include_str!("../../src/store/analysis_source_scope.sql");
    let mut plan = Vec::new();
    for trigger in [
        "source_lease_job_claim",
        "source_lease_job_renew",
        "source_lease_job_cancelling",
        "source_lease_job_settled",
        "source_lease_analysis_claim",
        "source_lease_analysis_renew",
        "source_lease_analysis_success",
        "source_lease_attestation_renew",
        "source_lease_offline_renew",
        "source_lease_offline_end",
        "source_lease_offline_delete",
        "source_lease_resume_admission",
        "source_lease_service_root_admission",
        "source_lease_receipt_insert",
        "source_lease_receipt_update",
        "dispatch_turn_independent",
        "background_source_pause_effects",
        "background_source_resume_effects",
        "background_job_enqueue_command",
        "background_job_maintenance_command",
    ] {
        plan.push(format!("DROP TRIGGER {trigger};"));
    }
    for view in [
        "dispatch_turn_ordinary_occupancy",
        "dispatch_turn_contenders",
        "dispatch_turn_library_resources",
        "background_storage_domain_holders",
        "background_storage_domain_disturbed",
        "background_storage_domain_affected_jobs",
        "background_job_required_resources",
        "analysis_required_resources",
        "source_lease_receipt_resources",
        "source_lease_service_scopes",
        "source_lease_permissions",
        "source_lease_effective_resources",
        "source_lease_owner_scopes",
        "source_lease_job_scopes",
        "source_lease_file_resources",
        "source_lease_limits",
        "source_lease_root_resources",
        "source_lease_roots",
    ] {
        plan.push(format!("DROP VIEW {view};"));
    }
    plan.extend([
        "DROP TABLE source_lease_receipt_sources;".to_owned(),
        "DROP TABLE source_leases;".to_owned(),
        "DROP TABLE source_lease_schema;".to_owned(),
    ]);
    plan.push(foreground.to_owned());
    for (sql, opening) in [
        (
            managed_v7,
            "CREATE VIEW IF NOT EXISTS background_job_required_resources AS",
        ),
        (
            analysis,
            "CREATE VIEW IF NOT EXISTS analysis_required_resources AS",
        ),
        (turns, "CREATE VIEW dispatch_turn_library_resources AS"),
        (
            pending,
            "CREATE VIEW IF NOT EXISTS background_storage_domain_disturbed AS",
        ),
        (
            pending,
            "CREATE VIEW IF NOT EXISTS background_storage_domain_affected_jobs AS",
        ),
    ] {
        plan.push(published_statement(sql, opening));
    }
    for opening in [
        "CREATE VIEW dispatch_turn_ordinary_occupancy",
        "CREATE VIEW dispatch_turn_contenders",
        "CREATE TRIGGER dispatch_turn_independent",
    ] {
        plan.push(published_statement(turns, opening));
    }
    plan.push(published_statement(
        pending,
        "CREATE VIEW IF NOT EXISTS background_storage_domain_holders",
    ));
    for opening in [
        "CREATE INDEX IF NOT EXISTS background_source_custody_owner_work",
        "CREATE TRIGGER IF NOT EXISTS background_job_enqueue_command",
        "CREATE TRIGGER IF NOT EXISTS background_job_maintenance_command",
    ] {
        plan.push(published_statement(retention, opening));
    }
    plan
}

/// The published v1 (two-slot) claim effects, as a v1 replicated store has
/// them: its base job schema is installed only when the cluster is created.
#[allow(dead_code)]
pub(crate) const CLAIM_EFFECTS_V1: [&str; 2] = [
    "DROP TRIGGER background_job_claim_effects;",
    include_str!("../fixtures/background-job-claim-effects-v1.sql"),
];

/// Rewind an owned, empty v127–v148 coordination tail to published v126;
/// a fixture already at or below v126 is left alone. The caller owns
/// atomicity (see [`within_fixture_savepoint`]).
pub(crate) fn rewind_empty_coordination_tail_to_v126(connection: &rusqlite::Connection) {
    rewind_title_v2_to_v131(connection);
    rewind_empty_storage_domain_pending_to_v130(connection);
    rewind_offload_to_v129(connection);
    rewind_custody_retention_to_v128(connection);
    if let Some(plan) = coordination_tail_rewind_plan(connection) {
        connection
            .execute_batch(&plan)
            .expect("published coordination tail rewind");
    }
}

#[allow(dead_code)]
pub(crate) fn validated_empty_source_tail_removal(connection: &rusqlite::Connection) -> String {
    source_extension_rewind_plan(connection, false)
}

pub(crate) fn rewind_empty_source_extensions_to_v121(connection: &rusqlite::Connection) {
    within_fixture_savepoint(connection, || {
        rewind_empty_coordination_tail_to_v126(connection);
        let statements = source_extension_rewind_plan(connection, true);
        if let Err(error) = connection.execute_batch(&statements) {
            panic!("atomic source fixture rewind: {error}");
        }
    });
}

const ANALYSIS_SCOPE_SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name IN ('analysis_required_resources','analysis_source_scope_schema') AND sql IS NOT NULL ORDER BY name";

/// Rewind the Plex source connector tables (v183 accounts, v184 imports, v185
/// sessions, v186 server epochs, v187 the session player key, v188 the
/// session predecessor and v189 its playing account, which go with their
/// table). The fixture drops them only while empty, before rewinding the
/// lost conversions (v182) and earlier migrations.
pub(crate) fn rewind_empty_plex_to_v182(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("Plex ordinal");
    if !(183..=189).contains(&version) {
        return;
    }
    let tables = [
        (186, "plex_server_epochs"),
        (185, "sharing_plex_sessions"),
        (184, "sharing_plex_imports"),
        (183, "plex_accounts"),
    ];
    within_fixture_savepoint(conn, || {
        for (introduced, table) in tables {
            if version < introduced {
                continue;
            }
            let rows: i64 = conn
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .expect("Plex row count");
            assert_eq!(rows, 0, "historical fixture must not discard {table}");
            conn.execute_batch(&format!("DROP TABLE {table};"))
                .expect("drop Plex table");
        }
        conn.pragma_update(None, "user_version", 182)
            .expect("Plex rewind ordinal");
    });
}

pub(crate) const DISPATCH_FIXTURE_SHAPE_SQL: &str =
    "SELECT name,sql FROM sqlite_schema WHERE sql IS NOT NULL AND ( \
     name GLOB 'job_dispatch_*' OR name GLOB 'background_job_*_commands' \
     OR name IN ('background_analysis_cancelled','background_prediction_retired', \
                 'background_artifact_repair_stopped','background_transcode_producer_recorded')) ORDER BY name";

fn dispatch_fixture_shape(conn: &rusqlite::Connection) -> Vec<(String, String)> {
    conn.prepare(DISPATCH_FIXTURE_SHAPE_SQL)
        .expect("command family fixture catalog")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("command family fixture query")
        .collect::<Result<_, _>>()
        .expect("command family fixture rows")
}

pub(crate) fn dispatch_fixture_empty_queries(shape: &[(String, String)]) -> Vec<String> {
    shape
        .iter()
        .filter(|(_, ddl)| ddl.starts_with("CREATE TABLE"))
        .map(|(name, _)| {
            if name == "job_dispatch_schema" {
                "SELECT 1 - count(*) AS value FROM job_dispatch_schema WHERE singleton=1 AND version=1"
                    .to_owned()
            } else {
                assert!(name.starts_with("background_job_") && name.ends_with("_commands"));
                assert!(name.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'_'));
                format!("SELECT count(*) AS value FROM {name}")
            }
        })
        .collect()
}

pub(crate) fn dispatch_fixture_rewind(shape: &[(String, String)]) -> Vec<String> {
    let witness = rusqlite::Connection::open_in_memory().expect("dispatch fixture");
    witness
        .execute_batch(
            "CREATE TABLE analysis_requests(id);
         CREATE TABLE background_predictions(id);
         CREATE TABLE background_artifact_repairs(id);
         CREATE TABLE background_job_waiters(id);
         CREATE TABLE background_transcode_artifacts(id);
         CREATE TABLE background_library_requests(id);
         CREATE TABLE background_source_service_grants(id);",
        )
        .expect("dispatch dependencies");
    let legacy = [
        (
            "background_analysis_cancelled",
            "analysis_requests",
            include_str!("../../src/store/background_jobs_schema.sql"),
        ),
        (
            "background_prediction_retired",
            "background_predictions",
            include_str!("../../src/store/background_jobs_predictions.sql"),
        ),
        (
            "background_artifact_repair_stopped",
            "background_artifact_repairs",
            include_str!("../../src/store/background_jobs_integrity.sql"),
        ),
        (
            "background_transcode_producer_recorded",
            "background_transcode_artifacts",
            include_str!("../../src/store/background_jobs_integrity.sql"),
        ),
    ];
    for (name, table, _) in legacy {
        witness
            .execute_batch(&format!(
                "CREATE TRIGGER {name} AFTER UPDATE ON {table} BEGIN SELECT 1; END;"
            ))
            .expect("legacy trigger fixture");
    }
    witness
        .execute_batch(include_str!(
            "../../src/store/background_job_dispatch_expand.sql"
        ))
        .expect("expanded dispatch fixture");
    assert_eq!(shape, dispatch_fixture_shape(&witness));
    let mut statements = Vec::new();
    for kind in ["TRIGGER", "VIEW", "TABLE"] {
        let prefix = format!("CREATE {kind} ");
        for (name, ddl) in shape {
            if ddl.starts_with(&prefix) {
                statements.push(format!("DROP {kind} {name};"));
            }
        }
    }
    for (name, _, sql) in legacy {
        let create = format!("CREATE TRIGGER IF NOT EXISTS {name}");
        let start = sql.find(&create).expect("published legacy trigger");
        let end = sql[start..].find("\nEND;").expect("legacy trigger end") + "\nEND;".len();
        statements.push(sql[start..start + end].to_owned());
    }
    statements
}

pub(super) fn rewind_dispatch_to_v159(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("dispatch ordinal");
    if !matches!(version, 160 | 161) {
        return;
    }
    let shape = dispatch_fixture_shape(conn);
    let mut plan = dispatch_fixture_rewind(&shape);
    for query in dispatch_fixture_empty_queries(&shape) {
        let count: i64 = conn
            .query_row(&query, [], |row| row.get(0))
            .expect("dispatch envelope inventory");
        assert_eq!(count, 0, "dispatch family must be empty: {query}");
    }
    if version == 161 {
        plan.push("DROP INDEX dvr_recordings_airing_page;".to_owned());
    }
    plan.push("PRAGMA user_version=159;".to_owned());
    conn.execute_batch(&plan.join("\n"))
        .expect("rewind empty dispatch fixture");
}

/// Remove the v169 watch signals (binge phase 1): four triggers, three outbox
/// indexes, the empty per-(user, show) counter, the object-set marker and
/// eight additive columns.
/// The columns' values are derived markers and outbox bookkeeping; a counter
/// row would be Curator ordering state, so the counter must be empty.
pub(super) fn rewind_watch_signals_to_v168(conn: &rusqlite::Connection) {
    rewind_binge_to_v169(conn);
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("watch signal ordinal");
    if version != 169 {
        return;
    }
    let counters: i64 = conn
        .query_row("SELECT count(*) FROM watched_seq", [], |r| r.get(0))
        .expect("watch signal counter inventory");
    assert_eq!(counters, 0, "watch signal counters cannot be discarded");
    // `IF EXISTS`: the v171 step removed the three changed triggers.
    conn.execute_batch(
        "DROP TRIGGER IF EXISTS watch_signal_insert; \
         DROP TRIGGER IF EXISTS watch_signal_update; \
         DROP TRIGGER IF EXISTS watch_signal_user_delete; \
         DROP TRIGGER watched_outbox_purge; \
         DROP INDEX watched_outbox_head; \
         DROP INDEX watched_outbox_seq; \
         DROP INDEX watched_outbox_done; \
         DROP TABLE watched_seq; \
         DROP TABLE watch_signal_schema; \
         ALTER TABLE watch_state DROP COLUMN signal_phase; \
         ALTER TABLE watch_state DROP COLUMN signal_watched; \
         ALTER TABLE watch_state DROP COLUMN signal_source; \
         ALTER TABLE watched_outbox DROP COLUMN event; \
         ALTER TABLE watched_outbox DROP COLUMN user_ref; \
         ALTER TABLE watched_outbox DROP COLUMN show_ref; \
         ALTER TABLE watched_outbox DROP COLUMN seq; \
         ALTER TABLE watched_outbox DROP COLUMN plan_show; \
         PRAGMA user_version=168;",
    )
    .expect("remove watch signals");
}

/// Drop the v177 nearby-prompt opt-ins, which must be empty.
fn rewind_device_sign_in_nearby_to_v176(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("nearby ordinal");
    if version != 177 {
        return;
    }
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM device_sign_in_nearby", [], |r| {
            r.get(0)
        })
        .expect("nearby inventory");
    assert_eq!(rows, 0, "nearby opt-ins cannot be discarded");
    conn.execute_batch("DROP TABLE device_sign_in_nearby; PRAGMA user_version=176;")
        .expect("remove nearby opt-ins");
}

/// Drop the v176 device sign-in requests, which must be empty.
fn rewind_device_sign_ins_to_v175(conn: &rusqlite::Connection) {
    rewind_device_sign_in_nearby_to_v176(conn);
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("device sign-in ordinal");
    if version != 176 {
        return;
    }
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM device_sign_ins", [], |r| r.get(0))
        .expect("device sign-in inventory");
    assert_eq!(rows, 0, "device sign-ins cannot be discarded");
    conn.execute_batch(
        "DROP TABLE device_sign_ins; \
         DROP TABLE device_sign_ins_schema; \
         PRAGMA user_version=175;",
    )
    .expect("remove device sign-ins");
}

/// Remove the v182 table of lost conversions and its triggers. A record
/// cannot be rewound, so the fixture must hold none.
fn rewind_empty_dv_lost_conversions_to_v181(conn: &rusqlite::Connection) {
    rewind_empty_plex_to_v182(conn);
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("lost conversion ordinal");
    if version != 182 {
        return;
    }
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM dv_lost_conversions", [], |r| r.get(0))
        .expect("lost conversion inventory");
    assert_eq!(rows, 0, "a film that is away cannot be forgotten");
    conn.execute_batch(
        "DROP TRIGGER dv_lost_conversions_library_delete; \
         DROP TRIGGER dv_lost_conversions_item_delete; \
         DROP TRIGGER dv_lost_conversions_file_delete; \
         DROP TABLE dv_lost_conversions; \
         PRAGMA user_version=181;",
    )
    .expect("remove lost conversions");
}

/// Step the v174 watch-signal object set (version 3) back: its insert and
/// update triggers go and the marker returns to version 2. The version-2
/// bodies are not restored, because every caller continues past v171, whose
/// rewind drops them; triggers hold no data.
fn rewind_watch_signal_v3_to_v173(conn: &rusqlite::Connection) {
    rewind_history_sweep_v3_to_v174(conn);
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("watch signal v3 ordinal");
    if version != 174 {
        return;
    }
    conn.execute_batch(
        "DROP TRIGGER watch_signal_insert; \
         DROP TRIGGER watch_signal_update; \
         UPDATE watch_signal_schema SET version=2; \
         PRAGMA user_version=173;",
    )
    .expect("remove watch signal version 3");
}

/// Step the v173 binge object set (version 3) back to version 2: the start
/// intents (which must be empty: they record what Curator was told), their
/// triggers and index go and the v172 user-delete trigger returns.
fn rewind_binge_v3_to_v172(conn: &rusqlite::Connection) {
    rewind_watch_signal_v3_to_v173(conn);
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("binge v3 ordinal");
    if version != 173 {
        return;
    }
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM binge_start_intent", [], |r| r.get(0))
        .expect("start intent inventory");
    assert_eq!(rows, 0, "started plans cannot be discarded");
    conn.execute_batch(
        "DROP TRIGGER binge_user_delete; \
         DROP TRIGGER binge_user_start_leave; \
         DROP TRIGGER binge_start_failed; \
         DROP TRIGGER binge_start_settled; \
         DROP INDEX binge_start_intent_user; \
         DROP TABLE binge_start_intent; \
         CREATE TRIGGER binge_user_delete AFTER DELETE ON users BEGIN \
         DELETE FROM binge_member WHERE user_id=OLD.id; \
         DELETE FROM binge_join_queued WHERE user_id=OLD.id; \
         DELETE FROM binge_invitation WHERE invitee=OLD.id OR inviter=OLD.id; \
         DELETE FROM binge_skip WHERE user_id=OLD.id; \
         DELETE FROM binge_holder_ref WHERE user_id=OLD.id; \
         DELETE FROM binge_holder_sent WHERE user_id=OLD.id; \
         END; \
         UPDATE binge_schema SET version=2; \
         PRAGMA user_version=172;",
    )
    .expect("remove binge version 3");
}

/// Step the v172 binge object set (version 2) back to version 1: the
/// queued-join table (which must be empty: it records what Curator was told)
/// goes and the published user-delete trigger returns.
fn rewind_binge_v2_to_v171(conn: &rusqlite::Connection) {
    rewind_binge_v3_to_v172(conn);
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("binge v2 ordinal");
    if version != 172 {
        return;
    }
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM binge_join_queued", [], |r| r.get(0))
        .expect("queued join inventory");
    assert_eq!(rows, 0, "queued plan joins cannot be discarded");
    conn.execute_batch(
        "DROP TRIGGER binge_user_delete; \
         DROP TRIGGER binge_join_delivered; \
         DROP TABLE binge_join_queued; \
         CREATE TRIGGER binge_user_delete AFTER DELETE ON users BEGIN \
         DELETE FROM binge_member WHERE user_id=OLD.id; \
         DELETE FROM binge_invitation WHERE invitee=OLD.id OR inviter=OLD.id; \
         DELETE FROM binge_skip WHERE user_id=OLD.id; \
         DELETE FROM binge_holder_ref WHERE user_id=OLD.id; \
         DELETE FROM binge_holder_sent WHERE user_id=OLD.id; \
         END; \
         UPDATE binge_schema SET version=1; \
         PRAGMA user_version=171;",
    )
    .expect("remove binge version 2");
}

/// Step the v171 watch-signal object set (version 2) back: its four
/// triggers and the `anon_user` lane key go, the published lane index
/// returns, and the marker returns to version 1. The version-1 trigger
/// bodies are not restored, because every caller continues past v169, whose
/// rewind drops them; triggers hold no data. `IF EXISTS`: the v174 rewind
/// already removed the insert and update triggers.
fn rewind_watch_signal_v2_to_v170(conn: &rusqlite::Connection) {
    rewind_binge_v2_to_v171(conn);
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("watch signal v2 ordinal");
    if version != 171 {
        return;
    }
    conn.execute_batch(
        "DROP TRIGGER IF EXISTS watch_signal_insert; \
         DROP TRIGGER IF EXISTS watch_signal_update; \
         DROP TRIGGER watch_signal_user_delete; \
         DROP TRIGGER watch_signal_user_leave; \
         DROP INDEX watched_outbox_head; \
         ALTER TABLE watched_outbox DROP COLUMN anon_user; \
         CREATE INDEX watched_outbox_head ON watched_outbox(user_ref, show_ref, id) \
         WHERE status = 'pending'; \
         UPDATE watch_signal_schema SET version=1; \
         PRAGMA user_version=170;",
    )
    .expect("remove watch signal version 2");
}

/// Remove the v170 binge-plan tables (binge phase 2): six tables, the
/// invitee index, the user-delete trigger, the object-set marker and the two
/// additive outbox columns. Every table must be empty: members, invitations
/// and skips are people's choices, and the mirror and holder rows are
/// rebuilt only by a running server.
fn rewind_binge_to_v169(conn: &rusqlite::Connection) {
    rewind_watch_signal_v2_to_v170(conn);
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("binge ordinal");
    if version != 170 {
        return;
    }
    let rows: i64 = conn
        .query_row(
            "SELECT (SELECT count(*) FROM binge_plan_show) + (SELECT count(*) FROM binge_member) \
             + (SELECT count(*) FROM binge_invitation) + (SELECT count(*) FROM binge_skip) \
             + (SELECT count(*) FROM binge_holder_ref) + (SELECT count(*) FROM binge_holder_sent)",
            [],
            |r| r.get(0),
        )
        .expect("binge inventory");
    assert_eq!(rows, 0, "binge plan rows cannot be discarded");
    conn.execute_batch(
        "DROP TRIGGER binge_user_delete; \
         DROP INDEX binge_invitation_invitee; \
         DROP TABLE binge_plan_show; \
         DROP TABLE binge_member; \
         DROP TABLE binge_invitation; \
         DROP TABLE binge_skip; \
         DROP TABLE binge_holder_ref; \
         DROP TABLE binge_holder_sent; \
         DROP TABLE binge_schema; \
         ALTER TABLE watched_outbox DROP COLUMN plan_ref; \
         ALTER TABLE watched_outbox DROP COLUMN consent; \
         PRAGMA user_version=169;",
    )
    .expect("remove binge plans");
}

/// Remove the v159 Activity later-run indexes: two indexes over tables that
/// stay, with no marker of their own. Indexes hold no data.
fn rewind_later_run_indexes_to_v158(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("later-run index ordinal");
    if version != 159 {
        return;
    }
    conn.execute_batch(
        "DROP INDEX background_jobs_later_run; \
         DROP INDEX analysis_requests_later_run; \
         PRAGMA user_version=158;",
    )
    .expect("remove later-run indexes");
}

/// Step v158 (terminal history sweep version 2) back to the published
/// version-1 trigger and marker. The index and the insert trim hold no data
/// of their own; requests and the cursor stay.
fn rewind_history_sweep_v2_to_v157(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("history sweep v2 ordinal");
    if version != 158 {
        return;
    }
    let marker: i64 = conn
        .query_row(
            "SELECT count(*) FROM analysis_history_sweep_schema WHERE singleton=1 AND version=2",
            [],
            |r| r.get(0),
        )
        .expect("history sweep v2 marker");
    assert_eq!(marker, 1, "exact history sweep v2 marker required");
    const V1: &str = include_str!("../../src/store/analysis_history_sweep.sql");
    let published = |needle: &str| {
        V1.split("-- next statement")
            .find(|sql| sql.contains(needle))
            .unwrap_or_else(|| panic!("published history sweep statement {needle}"))
            .trim()
            .to_owned()
    };
    let plan = [
        "DROP TRIGGER analysis_requests_bound_terminal_generations;".to_owned(),
        "DROP TRIGGER analysis_requests_bound_terminal_history;".to_owned(),
        "DROP INDEX analysis_requests_terminal_generation;".to_owned(),
        published("CREATE TRIGGER analysis_requests_bound_terminal_history\n"),
        "DROP TABLE analysis_history_sweep_schema;".to_owned(),
        published("CREATE TABLE IF NOT EXISTS analysis_history_sweep_schema"),
        "INSERT INTO analysis_history_sweep_schema (singleton, version) VALUES (1, 1);".to_owned(),
        "PRAGMA user_version=157;".to_owned(),
    ];
    conn.execute_batch(&plan.join("\n"))
        .expect("restore history sweep v1 trigger and marker");
}

/// Step v157 (provisional AI subtitle source proofs) back to v156. Only an
/// empty or full-digest catalogue can rewind: a local proof has no v156 form.
fn rewind_empty_provisional_proof_to_v156(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("provisional proof ordinal");
    if version != 157 {
        return;
    }
    let local: i64 = conn
        .query_row(
            "SELECT (SELECT count(*) FROM subtitle_translation_assets WHERE source_proof_kind!='sha256')
             +(SELECT count(*) FROM subtitle_translation_source_bindings WHERE source_proof_kind!='sha256')",
            [],
            |r| r.get(0),
        )
        .expect("provisional proof rows");
    assert_eq!(local, 0, "provisional source proofs cannot be discarded");
    // promoted_sha256's CHECK names source_proof_kind, so it goes first.
    conn.execute_batch(
        "ALTER TABLE subtitle_translation_assets DROP COLUMN promoted_sha256;
         ALTER TABLE subtitle_translation_assets DROP COLUMN source_proof_kind;
         ALTER TABLE subtitle_translation_source_bindings DROP COLUMN source_proof_kind;
         PRAGMA user_version=156;",
    )
    .expect("rewind provisional source proof schema");
}

/// Step v156 (F+ curve retention by key) back to the published version-1
/// publish and prune triggers and marker. Stored fits stay: only trigger
/// text and the marker generation change.
fn rewind_dv_refit_v2_to_v155(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("F+ v2 ordinal");
    if version != 156 {
        return;
    }
    let marker: i64 = conn
        .query_row(
            "SELECT count(*) FROM background_dv_refit_schema WHERE singleton=1 AND version=2",
            [],
            |r| r.get(0),
        )
        .expect("F+ v2 marker");
    assert_eq!(marker, 1, "exact F+ v2 marker required");
    const V1: &str = include_str!("../../src/store/dv_refit_jobs.sql");
    let marker_table = V1
        .split("-- next statement")
        .find(|sql| sql.contains("CREATE TABLE IF NOT EXISTS background_dv_refit_schema"))
        .expect("published F+ marker table")
        .trim()
        .to_owned();
    let mut plan = Vec::new();
    for trigger in ["background_dv_refit_publish", "background_dv_refit_prune"] {
        plan.push(format!("DROP TRIGGER {trigger};"));
        plan.push(published_trigger(V1, trigger));
    }
    plan.push("DROP TABLE background_dv_refit_schema;".to_owned());
    plan.push(marker_table);
    plan.push("INSERT INTO background_dv_refit_schema VALUES (1, 1);".to_owned());
    plan.push("PRAGMA user_version=155;".to_owned());
    conn.execute_batch(&plan.join("\n"))
        .expect("restore F+ v1 triggers and marker");
}

/// Step v155 (the terminal history sweep) back to the trigger v67 published
/// under the same name. The cursor and marker hold no request data.
fn rewind_history_sweep_to_v154(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("history sweep ordinal");
    if version != 155 {
        return;
    }
    let marker: i64 = conn
        .query_row(
            "SELECT count(*) FROM analysis_history_sweep_schema WHERE singleton=1 AND version=1",
            [],
            |r| r.get(0),
        )
        .expect("history sweep marker");
    assert_eq!(marker, 1, "exact history sweep marker required");
    conn.execute_batch(&format!(
        "DROP TRIGGER analysis_requests_bound_terminal_history;\n{}\n\
         DROP TABLE analysis_history_sweep;\n\
         DROP TABLE analysis_history_sweep_schema;\n\
         PRAGMA user_version=154;",
        published_terminal_history_trigger()
    ))
    .expect("restore published terminal history trigger");
}

/// The terminal-history trigger as SQLite v67 (the subtitle-source request
/// rebuild) last published it.
#[allow(dead_code)]
pub(crate) fn published_terminal_history_trigger() -> String {
    const SOURCE: &str = include_str!("../../src/store/fragment_index_cluster.rs");
    let start = SOURCE
        .rfind("CREATE TRIGGER analysis_requests_bound_terminal_history\n")
        .expect("published terminal history trigger");
    let end = start + SOURCE[start..].find("\nEND;").expect("trigger end") + "\nEND;".len();
    SOURCE[start..end].to_owned()
}

/// Remove the v154 apply-path index extension: three indexes over tables
/// that stay, and the marker. Indexes hold no data of their own; the exact
/// marker must be present, as for every other extension.
fn rewind_apply_indexes_to_v153(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("apply index ordinal");
    if version != 154 {
        return;
    }
    let marker: i64 = conn
        .query_row(
            "SELECT count(*) FROM apply_indexes_schema WHERE singleton=1 AND version=1",
            [],
            |r| r.get(0),
        )
        .expect("apply index marker");
    assert_eq!(marker, 1, "exact apply index marker required");
    conn.execute_batch(
        "DROP INDEX analysis_requests_source_identity; \
         DROP INDEX cluster_fragment_index_heads_generation; \
         DROP INDEX cluster_fragment_index_jobs_file; \
         DROP TABLE apply_indexes_schema; \
         PRAGMA user_version=153;",
    )
    .expect("remove apply index extension");
}

/// Step the v153 per-job required-resources overlay back to v152. The view
/// holds no data; like the v148 AI overlay it stays in place until the lease
/// rewind, which checks the exact current catalogue (per-job view included)
/// and restores the published view by name.
fn rewind_job_resources_to_v152(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("per-job resources ordinal");
    if version != 153 {
        return;
    }
    conn.pragma_update(None, "user_version", 152)
        .expect("step back the per-job resources ordinal");
}

/// Remove the v152 access-token extension. Personal access tokens and key
/// end dates cannot be rewound, so the fixture must hold none; the exact
/// marker must be present, as for every other extension.
fn rewind_empty_access_tokens_to_v151(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("access token ordinal");
    if version != 152 {
        return;
    }
    for table in ["access_tokens_personal", "access_tokens_key_expiry"] {
        let rows: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .expect("access token fixture data");
        assert_eq!(rows, 0, "historical fixture must not discard {table} rows");
    }
    let marker: i64 = conn
        .query_row(
            "SELECT count(*) FROM access_tokens_schema WHERE singleton=1 AND version=1",
            [],
            |r| r.get(0),
        )
        .expect("access token marker");
    assert_eq!(marker, 1, "exact access token marker required");
    within_fixture_savepoint(conn, || {
        conn.execute_batch(
            "DROP TABLE access_tokens_key_expiry; \
             DROP TABLE access_tokens_personal; \
             DROP TABLE access_tokens_schema; \
             PRAGMA user_version=151;",
        )
        .expect("remove access token extension");
    });
}

/// Rewind the v151 Prepare request column to the v3 title extension, keeping
/// every demand row and the AUTOINCREMENT sequence. A standing request would
/// be lost, so the fixture must hold none.
fn rewind_title_v4_to_v150(conn: &rusqlite::Connection) {
    use title_extension_fixture::{
        assert_title_fixture_generation, published_title_v3_restore_plan,
    };
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("title prepare ordinal");
    if version != 151 {
        return;
    }
    assert_title_fixture_generation(conn, 4);
    let requested: i64 = conn
        .query_row(
            "SELECT count(*) FROM dv_title_jobs_demand WHERE prepare_until_ms IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .expect("standing prepare requests");
    assert_eq!(
        requested, 0,
        "historical fixture must not discard a Prepare request"
    );
    let mut plan = published_title_v3_restore_plan();
    plan.push("PRAGMA user_version=150;".into());
    within_fixture_savepoint(conn, || {
        conn.execute_batch(&plan.join("\n"))
            .expect("restore v3 title extension");
        assert_title_fixture_generation(conn, 3);
    });
}

/// Restore the historical title extension without dropping revisions or
/// changing SQLite's AUTOINCREMENT sequence.
fn rewind_title_v3_to_v138(conn: &rusqlite::Connection) {
    use title_extension_fixture::{
        assert_title_fixture_generation, published_title_v2_restore_plan,
    };
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("title generation ordinal");
    if version != 139 {
        return;
    }
    assert_title_fixture_generation(conn, 3);
    let mut plan = published_title_v2_restore_plan();
    plan.push("PRAGMA user_version=138;".into());
    within_fixture_savepoint(conn, || {
        conn.execute_batch(&plan.join("\n"))
            .expect("restore v2 title extension");
        assert_title_fixture_generation(conn, 2);
    });
}

/// The published v112 object witness shared by SQLite and replicated fixtures.
#[allow(dead_code)]
pub(crate) const TRANSLATION_FIXTURE_SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE (name GLOB 'subtitle_translation_*' OR tbl_name GLOB 'subtitle_translation_*') AND sql IS NOT NULL ORDER BY name";

pub(crate) fn translation_fixture_shape_at(version: u8) -> Vec<(String, String)> {
    assert!(
        version <= 6,
        "only published translation shapes are recognized"
    );
    let expected = rusqlite::Connection::open_in_memory().expect("translation shape witness");
    expected.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT);")
        .expect("translation metadata dependencies");
    expected
        .execute_batch(include_str!("../../src/store/subtitle_translation.sql"))
        .expect("published legacy translation objects");
    if version >= 1 {
        expected
            .execute_batch(include_str!(
                "../../src/store/subtitle_translation_retarget.sql"
            ))
            .expect("published retarget translation objects");
    }
    if version >= 2 {
        expected
            .execute_batch(include_str!(
                "../../src/store/subtitle_translation_continuity.sql"
            ))
            .expect("published continuity translation objects");
    }
    if version >= 3 {
        expected
            .execute_batch(include_str!(
                "../../src/store/subtitle_translation_authority.sql"
            ))
            .expect("published translation authority");
    }
    if version >= 4 {
        expected
            .execute_batch(include_str!(
                "../../src/store/subtitle_translation_finish.sql"
            ))
            .expect("published translation finish extension");
    }
    if version >= 5 {
        expected
            .execute_batch(include_str!(
                "../../src/store/subtitle_translation_provisional.sql"
            ))
            .expect("published translation provisional proof extension");
    }
    if version >= 6 {
        expected
            .execute_batch(include_str!(
                "../../src/store/subtitle_translation_unconfirmed.sql"
            ))
            .expect("published translation unconfirmed binding extension");
    }
    translation_shape(&expected)
}

fn translation_shape(connection: &rusqlite::Connection) -> Vec<(String, String)> {
    connection
        .prepare(TRANSLATION_FIXTURE_SHAPE_SQL)
        .expect("translation shape query")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("translation shape rows")
        .collect::<Result<_, _>>()
        .expect("complete translation shape")
}

/// Restore the published predecessor trigger only when the exact finish
/// extension has no demands, stored tracks, or schedule exclusions.
fn rewind_empty_translation_finish_to_v146(conn: &rusqlite::Connection) {
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .expect("AI finish ordinal");
    if !matches!(version, 147 | 148) {
        return;
    }
    assert_eq!(
        translation_shape(conn),
        translation_fixture_shape_at(4),
        "exact AI finish schema"
    );
    let former_trigger = translation_fixture_shape_at(3)
        .into_iter()
        .find_map(|(name, sql)| (name == "subtitle_translation_mutate").then_some(sql))
        .expect("published translation mutation trigger");
    let count: i64 = conn
        .query_row(
            "SELECT (SELECT count(*) FROM subtitle_translation_finish_demands)
              + (SELECT count(*) FROM subtitle_translation_stored_tracks)
              + (SELECT count(*) FROM subtitle_translation_schedule_exclusions)",
            [],
            |r| r.get(0),
        )
        .expect("finish data inventory");
    assert_eq!(count, 0, "AI finish data cannot be discarded");
    conn.execute_batch(&format!(
        "SAVEPOINT rewind_ai_finish;
         DROP TRIGGER subtitle_translation_mutate;
         DROP TABLE subtitle_translation_finish_demands;
         DROP TABLE subtitle_translation_stored_tracks;
         DROP TABLE subtitle_translation_schedule_exclusions;
         {former_trigger};
         PRAGMA user_version=146;
         RELEASE rewind_ai_finish;"
    ))
    .expect("published AI finish rewind");
}

/// Restore the continuity trigger and dispatch view from before AI authority.
fn rewind_ai_authority_to_v144(conn: &rusqlite::Connection) {
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .expect("offline subtitle receipt ordinal");
    let has_bridge = conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='ai_subtitle_compat_state')",[],|r|r.get::<_,bool>(0)).expect("legacy bridge shape");
    if version == 150 || ((145..=149).contains(&version) && has_bridge) {
        // Only the derived singleton is discarded; real settings stay with the fixture.
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM ai_subtitle_compat_state WHERE singleton=1 AND mirroring=0",
                [],
                |r| r.get::<_, i64>(0)
            )
            .expect("count idle subtitle compatibility singletons"),
            1
        );
        conn.execute_batch(
            "DROP TRIGGER ai_subtitle_compat_insert; DROP TRIGGER ai_subtitle_compat_update;
            DROP TRIGGER ai_subtitle_compat_delete; DROP TRIGGER ai_subtitle_compat_publish;
            DROP VIEW ai_subtitle_compat_document; DROP VIEW ai_subtitle_compat_inputs;
            DROP TABLE ai_subtitle_compat_state;",
        )
        .expect("rewind rolling AI settings bridge");
        if version == 150 {
            conn.pragma_update(None, "user_version", 149)
                .expect("restore offline subtitle ordinal");
        }
    }
    if (149..=150).contains(&version) {
        let captured: i64 = conn
            .query_row(
                "SELECT count(*) FROM offline_packages WHERE subtitle_cache_identity IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .expect("offline subtitle receipt count");
        assert_eq!(captured, 0, "offline subtitle receipts cannot be discarded");
        conn.execute_batch("ALTER TABLE offline_packages DROP COLUMN subtitle_cache_identity; PRAGMA user_version=148;")
            .expect("rewind offline subtitle receipt schema");
    }
    rewind_empty_translation_finish_to_v146(conn);
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("AI authority ordinal");
    if version <= 144 {
        return;
    }
    assert!(
        version <= 146,
        "only the published AI authority tail can rewind"
    );
    let chunk = |source: &str, needle: &str| {
        source
            .split("-- next statement")
            .find(|sql| sql.contains(needle))
            .expect("published statement")
            .trim()
            .to_owned()
    };
    let mut plan = vec!["SAVEPOINT rewind_ai_authority;".to_owned()];
    if version == 146 {
        plan.push("DROP TRIGGER subtitle_translation_capture_continuity;".to_owned());
        plan.push(chunk(
            include_str!("../../src/store/subtitle_translation_continuity.sql"),
            "CREATE TRIGGER subtitle_translation_capture_continuity",
        ));
    }
    plan.push("DROP VIEW dispatch_turn_translation_viewer;".to_owned());
    plan.push(chunk(
        include_str!("../../src/store/background_job_turns.sql"),
        "CREATE VIEW dispatch_turn_translation_viewer",
    ));
    plan.push("PRAGMA user_version=144; RELEASE rewind_ai_authority;".to_owned());
    conn.execute_batch(&plan.join("\n"))
        .expect("published AI authority rewind");
}

/// Remove the v181 trigger. It holds no rows, and settled waiters stay settled.
fn rewind_analysis_ready_interest_to_v180(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("analysis ready interest ordinal");
    if version != 181 {
        return;
    }
    conn.execute_batch(
        "DROP TRIGGER analysis_ready_settles_build_interest; PRAGMA user_version=180;",
    )
    .expect("remove the analysis ready trigger");
}

/// Remove the v180 queue upkeep command. Its table keeps no rows, and dropping
/// it drops its triggers.
fn rewind_queue_upkeep_to_v179(conn: &rusqlite::Connection) {
    rewind_analysis_ready_interest_to_v180(conn);
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("queue upkeep ordinal");
    if version != 180 {
        return;
    }
    conn.execute_batch("DROP TABLE queue_upkeep_commands; PRAGMA user_version=179;")
        .expect("remove the queue upkeep command");
}

/// Remove the v179 reader turns. A want lasts a minute and a charge only as
/// long as wants do, so the rewind discards no durable state.
fn rewind_reader_turns_to_v178(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("reader turn ordinal");
    if version != 179 {
        return;
    }
    conn.execute_batch(
        "DROP TRIGGER reader_turn_charge;
         DROP TRIGGER reader_turn_start;
         DROP TABLE reader_turn_wants;
         DROP TABLE reader_turn_service;
         PRAGMA user_version=178;",
    )
    .expect("rewind the reader turns");
}

/// Step v175 (terminal history sweep version 3) back to the version-2
/// trigger and marker. Requests and the cursor stay.
fn rewind_history_sweep_v3_to_v174(conn: &rusqlite::Connection) {
    rewind_empty_dv_lost_conversions_to_v181(conn);
    rewind_queue_upkeep_to_v179(conn);
    rewind_reader_turns_to_v178(conn);
    rewind_empty_engine_receipts_to_v177(conn);
    rewind_device_sign_ins_to_v175(conn);
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("history sweep v3 ordinal");
    if version != 175 {
        return;
    }
    let mut plan = history_sweep_v3_rewind();
    plan.push("PRAGMA user_version=174".to_owned());
    conn.execute_batch(&plan.join(";\n"))
        .expect("restore history sweep v2 trigger and marker");
}

/// The statements that turn history sweep version 3 into version 2.
pub(crate) fn history_sweep_v3_rewind() -> Vec<String> {
    const V2: &str = include_str!("../../src/store/analysis_history_sweep_v2.sql");
    let published = |needle: &str| {
        V2.split("-- next statement")
            .find(|sql| sql.contains(needle))
            .unwrap_or_else(|| panic!("published history sweep statement {needle}"))
            .trim()
            .trim_end_matches(';')
            .to_owned()
    };
    vec![
        "DROP TRIGGER analysis_requests_bound_terminal_history".to_owned(),
        published("CREATE TRIGGER analysis_requests_bound_terminal_history\n"),
        "DROP TABLE analysis_history_sweep_schema".to_owned(),
        published("CREATE TABLE analysis_history_sweep_schema"),
        "INSERT INTO analysis_history_sweep_schema (singleton, version) VALUES (1, 2)".to_owned(),
    ]
}

/// Remove the v168 queue maintenance indexes. Indexes hold no data, so the
/// rewind discards nothing.
fn rewind_maintenance_indexes_to_v167(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("maintenance index ordinal");
    if version != 168 {
        return;
    }
    conn.execute_batch(
        "DROP INDEX background_job_waiters_retry_due;
         DROP INDEX background_job_waiters_receipt_due;
         DROP INDEX background_job_waiters_settled_at;
         DROP INDEX background_job_waiters_delivery;
         DROP INDEX background_jobs_retry_due;
         DROP INDEX background_jobs_settled_at;
         PRAGMA user_version=167;",
    )
    .expect("rewind the queue maintenance indexes");
}

/// Step v178 (speech engine receipts) back to v177. Only the empty tables can
/// be discarded.
fn rewind_empty_engine_receipts_to_v177(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("engine receipt ordinal");
    if version != 178 {
        return;
    }
    let receipts: i64 = conn
        .query_row("SELECT count(*) FROM subtitle_engine_receipts", [], |r| {
            r.get(0)
        })
        .expect("engine receipt rows");
    assert_eq!(receipts, 0, "engine receipts cannot be discarded");
    conn.execute_batch(
        "DROP TABLE subtitle_engine_receipts;
         DROP TABLE subtitle_engine_receipts_schema;
         PRAGMA user_version=177;",
    )
    .expect("rewind engine receipt schema");
}

/// Step v167 (unconfirmed AI subtitle source bindings) back to v166. Only a
/// catalogue whose every binding and core is confirmed can rewind: neither an
/// unconfirmed binding nor an unproved core has a v166 form.
fn rewind_confirmed_bindings_to_v166(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("unconfirmed binding ordinal");
    if version != 167 {
        return;
    }
    let unconfirmed: i64 = conn
        .query_row(
            "SELECT count(*) FROM subtitle_translation_source_bindings WHERE unconfirmed IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .expect("unconfirmed binding rows");
    assert_eq!(
        unconfirmed, 0,
        "unconfirmed source bindings cannot be discarded"
    );
    let unproved: i64 = conn
        .query_row(
            "SELECT count(*) FROM subtitle_translation_segments WHERE unproved_boot IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .expect("unproved core rows");
    assert_eq!(unproved, 0, "unproved cores cannot be discarded");
    conn.execute_batch(
        "DROP INDEX subtitle_translation_segments_unproved;
         ALTER TABLE subtitle_translation_segments DROP COLUMN unproved_boot;
         ALTER TABLE subtitle_translation_segments DROP COLUMN unproved_node;
         ALTER TABLE subtitle_translation_source_bindings DROP COLUMN unconfirmed;
         PRAGMA user_version=166;",
    )
    .expect("rewind unconfirmed source binding schema");
}

/// Remove the v166 Dolby Vision active-area table and its file trigger from a
/// historical Store fixture. An outcome cannot be rewound, so the fixture
/// must hold none.
fn rewind_empty_dv_active_area_to_v165(conn: &rusqlite::Connection) {
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("active-area ordinal");
    if version != 166 {
        return;
    }
    within_fixture_savepoint(conn, || {
        let outcomes: i64 = conn
            .query_row("SELECT count(*) FROM dv_active_area", [], |r| r.get(0))
            .expect("active-area row count");
        assert_eq!(
            outcomes, 0,
            "historical fixture must not discard an active-area outcome"
        );
        conn.execute_batch(
            "DROP TRIGGER dv_active_area_file_delete; \
             DROP TABLE dv_active_area; \
             PRAGMA user_version=165;",
        )
        .expect("rewind the empty active-area extension");
    });
}

/// Remove the v163 and v164 subtitle scheduling indexes and the v165 waiter
/// consumer index. Indexes hold no data, so the rewind discards nothing.
fn rewind_subtitle_indexes_to_v162(conn: &rusqlite::Connection) {
    rewind_empty_dv_active_area_to_v165(conn);
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("subtitle index ordinal");
    let plan = match version {
        165 => {
            "DROP INDEX background_job_waiters_consumer;
                DROP INDEX background_jobs_subtitle_operation;
                DROP INDEX live_subtitle_translation_operations;
                PRAGMA user_version=162;"
        }
        164 => {
            "DROP INDEX background_jobs_subtitle_operation;
                DROP INDEX live_subtitle_translation_operations;
                PRAGMA user_version=162;"
        }
        163 => "DROP INDEX live_subtitle_translation_operations; PRAGMA user_version=162;",
        _ => return,
    };
    conn.execute_batch(plan)
        .expect("rewind the subtitle scheduling indexes");
}

/// Remove the empty native identity extension from a historical Store
/// fixture, after the newer Plex tables, unconfirmed binding columns and
/// subtitle indexes.
pub(super) fn rewind_empty_native_identity_to_v161(conn: &rusqlite::Connection) {
    within_fixture_savepoint(conn, || {
        rewind_watch_signals_to_v168(conn);
        rewind_maintenance_indexes_to_v167(conn);
        rewind_confirmed_bindings_to_v166(conn);
        rewind_empty_dv_active_area_to_v165(conn);
        rewind_subtitle_indexes_to_v162(conn);
    });
    let version = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("native identity ordinal");
    if version != 162 {
        return;
    }
    within_fixture_savepoint(conn, || {
        let identities: i64 = conn
            .query_row("SELECT count(*) FROM storage_identity", [], |r| r.get(0))
            .expect("native identity row count");
        assert_eq!(
            identities, 0,
            "historical fixture must not discard a native identity"
        );
        conn.execute_batch("DROP TABLE storage_identity; PRAGMA user_version=161;")
            .expect("rewind the unused native identity extension");
    });
}

/// Restore the published v136 views and managed marker without discarding
/// queued work or reservations.
fn rewind_file_root_scope_to_v136(conn: &rusqlite::Connection) {
    // Rewind appended extensions in reverse order: the Plex tables
    // (v189–v183), the lost Dolby Vision conversions (v182), the answered
    // request trigger (v181), queue upkeep (v180), reader turns (v179), speech
    // engine receipts (v178), device sign-ins and their nearby opt-ins
    // (v177, v176), terminal history sweep version 3 (v175), binge and watch
    // signals (v174 through v169), the queue maintenance indexes (v168),
    // unconfirmed bindings (v167), the DV
    // active-area table (v166), the waiter consumer index (v165), the subtitle
    // scheduling indexes (v164, v163), native identity (v162), then DVR paging
    // (v161) and dispatch (v160), the Activity
    // later-run indexes (v159), then terminal history sweep version 2 (v158),
    // then provisional subtitle source proofs (v157), then F+ retention by key
    // (v156), then the terminal history sweep (v155), then the apply-path
    // indexes (v154), then per-job required resources (v153), then access
    // tokens (v152), then the title Prepare request (v151), then the AI
    // authority overlay and older ones. Keep the lease rewind inside the same
    // savepoint.
    // The v152 ordinal with the per-job view exists only inside this
    // transaction, so a refused later step leaves the fixture unchanged.
    within_fixture_savepoint(conn, || {
        rewind_empty_native_identity_to_v161(conn);
        rewind_dispatch_to_v159(conn);
        rewind_later_run_indexes_to_v158(conn);
        rewind_history_sweep_v2_to_v157(conn);
        rewind_empty_provisional_proof_to_v156(conn);
        rewind_dv_refit_v2_to_v155(conn);
        rewind_history_sweep_to_v154(conn);
        rewind_apply_indexes_to_v153(conn);
        rewind_job_resources_to_v152(conn);
        rewind_empty_access_tokens_to_v151(conn);
        rewind_title_v4_to_v150(conn);
        // The lease rewind also removes the v148 AI overlay. Keep the
        // intermediate ordinals inside this transaction.
        rewind_ai_authority_to_v144(conn);
        rewind_empty_m7_to_v141(conn);
        rewind_empty_source_leases_to_v139(conn);
    });
    rewind_title_v3_to_v138(conn);
    let ordinal = |conn: &rusqlite::Connection| {
        conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .expect("file-root scope ordinal")
    };
    let version = ordinal(conn);
    if version <= 136 {
        return;
    }
    assert!(
        version <= 138,
        "only the published file-root tail can rewind"
    );
    let shape = |db: &rusqlite::Connection, query: &str| {
        db.prepare(query)
            .expect("shape query")
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .expect("shape rows")
            .collect::<Result<Vec<_>, _>>()
            .expect("complete shape")
    };
    let original_analysis = include_str!("../../src/store/background_jobs_viewer_analysis.sql")
        .split("-- next statement")
        .find(|sql| sql.contains("CREATE VIEW IF NOT EXISTS analysis_required_resources AS"))
        .expect("published analysis resource view")
        .trim()
        .to_owned();
    let mut plan = vec!["SAVEPOINT rewind_file_root_scope;".to_owned()];
    if version == 138 {
        let fixture = rusqlite::Connection::open_in_memory().expect("analysis scope witness");
        fixture
            .execute_batch(&original_analysis)
            .expect("published analysis view");
        fixture
            .execute_batch(include_str!("../../src/store/analysis_source_scope.sql"))
            .expect("published analysis scope");
        assert_eq!(
            shape(conn, ANALYSIS_SCOPE_SHAPE_SQL),
            shape(&fixture, ANALYSIS_SCOPE_SHAPE_SQL),
            "exact analysis source scope required"
        );
        let marker: i64 = conn
            .query_row(
                "SELECT count(*) FROM analysis_source_scope_schema WHERE singleton=1 AND version=1",
                [],
                |r| r.get(0),
            )
            .expect("analysis scope marker");
        assert_eq!(marker, 1, "published analysis scope marker required");
        plan.push("DROP VIEW analysis_required_resources;".to_owned());
        plan.push(original_analysis);
        plan.push("DROP TABLE analysis_source_scope_schema;".to_owned());
    }
    assert_eq!(
        managed_fixture_rows(conn),
        managed_fixture_rows(&managed_fixture_connection(7)),
        "exact published managed v7 required"
    );
    let marker: i64 = conn
        .query_row(
            "SELECT count(*) FROM subtitle_managed_schema WHERE singleton=1 AND version=7",
            [],
            |r| r.get(0),
        )
        .expect("managed v7 marker");
    assert_eq!(marker, 1, "published managed v7 marker required");
    plan.push(include_str!("../../src/store/subtitle_managed_resources_v6.sql").to_owned());
    plan.push("PRAGMA user_version=136; RELEASE rewind_file_root_scope;".to_owned());
    conn.execute_batch(&plan.join("\n"))
        .expect("published file-root scope rewind");
}

/// Remove only the exact, entirely empty v135 curation extension (custom
/// tags, rows, Home layouts, grants) before older tails. Validates the whole
/// shape, the marker and that every table is empty before dropping anything.
#[allow(dead_code)]
pub(crate) fn rewind_empty_curation_to_v134(conn: &rusqlite::Connection) {
    rewind_file_root_scope_to_v136(conn);
    if conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
        .expect("dispatch ordinal")
        == 136
    {
        let fixture = rusqlite::Connection::open_in_memory().expect("dispatch fixture");
        fixture.execute_batch("CREATE TABLE background_jobs(id); CREATE TABLE analysis_requests(request_id); CREATE TABLE background_source_custody(custody_id);").expect("dispatch subjects");
        let original = include_str!("../../src/store/background_job_turns.sql");
        fixture
            .execute_batch(original)
            .expect("original dispatch catalog");
        fixture
            .execute_batch(include_str!("../../src/store/background_job_turns_v2.sql"))
            .expect("current dispatch catalog");
        let catalog = |db: &rusqlite::Connection| {
            db.prepare("SELECT name,sql FROM sqlite_master WHERE name GLOB 'dispatch_turn_*' ORDER BY name")
                .expect("dispatch objects").query_map([], |r| Ok((r.get::<_,String>(0)?, r.get::<_,String>(1)?)))
                .expect("dispatch rows").collect::<Result<Vec<_>,_>>().expect("complete dispatch catalog")
        };
        assert_eq!(catalog(conn), catalog(&fixture));
        let restore: Vec<_> = original
            .split("-- next statement")
            .filter(|sql| {
                sql.contains("CREATE TRIGGER dispatch_turn_job ")
                    || sql.contains("CREATE VIEW dispatch_turn_protected_jobs ")
            })
            .collect();
        assert_eq!(restore.len(), 2);
        conn.execute_batch(&format!("SAVEPOINT restore_turns; DROP TRIGGER dispatch_turn_job; DROP VIEW dispatch_turn_protected_jobs; {} PRAGMA user_version=135; RELEASE restore_turns;",restore.join("\n"))).expect("restore original dispatch objects without deleting data");
    }
    let ordinal: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .expect("curation ordinal");
    if ordinal < 135 {
        return;
    };
    assert_eq!(ordinal, 135, "only published curation tail can rewind");
    const QUERY: &str = "SELECT name,sql FROM sqlite_master WHERE (name GLOB 'library_curation*' OR tbl_name GLOB 'library_curation*') AND sql IS NOT NULL ORDER BY name";
    let shape = |db: &rusqlite::Connection| {
        db.prepare(QUERY)
            .expect("shape query")
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .expect("shape rows")
            .collect::<Result<Vec<_>, _>>()
            .expect("complete shape")
    };
    let fixture = rusqlite::Connection::open_in_memory().expect("canonical shape");
    fixture
        .execute_batch("CREATE TABLE users(id INTEGER PRIMARY KEY); CREATE TABLE items(id INTEGER PRIMARY KEY);")
        .expect("dependency");
    fixture
        .execute_batch(include_str!("../../src/store/library_curation.sql"))
        .expect("published curation");
    assert_eq!(
        shape(conn),
        shape(&fixture),
        "exact curation shape required"
    );
    let marker: i64 = conn
        .query_row(
            "SELECT count(*) FROM library_curation_schema WHERE singleton=1 AND version=1",
            [],
            |r| r.get(0),
        )
        .expect("marker");
    assert_eq!(marker, 1, "published marker required");
    for table in [
        "library_curation_grants",
        "library_curation_tags",
        "library_curation_item_tags",
        "library_curation_rejections",
        "library_curation_rows",
        "library_curation_home",
    ] {
        let count: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .expect("data inventory");
        assert_eq!(count, 0, "cannot discard curation user data");
    }
    conn.execute_batch(
        "DROP TABLE library_curation_home;DROP TABLE library_curation_rows;\
         DROP TABLE library_curation_rejections;DROP TABLE library_curation_item_tags;\
         DROP TABLE library_curation_tags;DROP TABLE library_curation_grants;\
         DROP TABLE library_curation_schema;PRAGMA user_version=134;",
    )
    .expect("empty curation rewind");
}

/// Remove only the exact, entirely empty v133 extension before older tails.
/// Read and validate the complete removal plan before changing any object.
#[allow(dead_code)]
pub(crate) fn rewind_empty_delegation_to_v132(conn: &rusqlite::Connection) {
    rewind_dv_refit_to_v133(conn);
    let ordinal: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .expect("delegation ordinal");
    if ordinal < 133 {
        return;
    };
    assert_eq!(ordinal, 133, "only published delegation tail can rewind");
    const QUERY: &str = "SELECT name,sql FROM sqlite_master WHERE (name GLOB 'delegation*' OR tbl_name GLOB 'delegation*') AND sql IS NOT NULL ORDER BY name";
    let shape = |db: &rusqlite::Connection| {
        db.prepare(QUERY)
            .expect("shape query")
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .expect("shape rows")
            .collect::<Result<Vec<_>, _>>()
            .expect("complete shape")
    };
    let fixture = rusqlite::Connection::open_in_memory().expect("canonical shape");
    fixture
        .execute_batch("CREATE TABLE users(id INTEGER PRIMARY KEY);")
        .expect("dependency");
    fixture
        .execute_batch(include_str!("../../src/store/delegation.sql"))
        .expect("published delegation");
    assert_eq!(
        shape(conn),
        shape(&fixture),
        "exact delegation shape required"
    );
    let marker: i64 = conn
        .query_row(
            "SELECT count(*) FROM delegation_schema WHERE singleton=1 AND version=1",
            [],
            |r| r.get(0),
        )
        .expect("marker");
    assert_eq!(marker, 1, "published marker required");
    for table in [
        "delegation_schema",
        "delegation_clients",
        "delegation_codes",
        "delegation_grants",
    ] {
        let count: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .expect("data inventory");
        assert_eq!(
            count,
            if table == "delegation_schema" { 1 } else { 0 },
            "cannot discard delegation user data"
        )
    }
    conn.execute_batch("DROP TABLE delegation_grants;DROP TABLE delegation_codes;DROP TABLE delegation_clients;DROP TABLE delegation_schema;PRAGMA user_version=132;").expect("empty delegation rewind");
}

#[cfg(test)]
mod delegation_rewind_tests {
    use super::*;
    fn snapshot(c: &rusqlite::Connection) -> Vec<String> {
        let mut out = vec![];
        for query in [
            "SELECT json_array(name,sql) FROM sqlite_master ORDER BY name",
            "SELECT json_array(id,name,secret_hash,redirect,generation,active) FROM delegation_clients ORDER BY id",
            "SELECT json_array(code_hash,client_id,client_generation,user_id,subject,source_hash,challenge,redirect,expires_at,claim) FROM delegation_codes ORDER BY code_hash",
            "SELECT json_array(grant_hash,code_hash,client_id,client_generation,user_id,subject,source_hash,expires_at) FROM delegation_grants ORDER BY grant_hash",
            "SELECT json_array(singleton,version) FROM delegation_schema",
        ] {
            out.extend(
                c.prepare(query)
                    .expect("snapshot query")
                    .query_map([], |r| r.get::<_, String>(0))
                    .expect("snapshot rows")
                    .collect::<Result<Vec<_>, _>>()
                    .expect("snapshot"),
            )
        }
        out
    }
    fn fixture() -> rusqlite::Connection {
        let c = rusqlite::Connection::open_in_memory().expect("fixture");
        c.execute_batch("CREATE TABLE users(id INTEGER PRIMARY KEY);")
            .expect("dependency");
        c.execute_batch(include_str!("../../src/store/delegation.sql"))
            .expect("delegation");
        c.pragma_update(None, "user_version", 133).expect("ordinal");
        c
    }
    #[test]
    fn empty_delegation_rewind_is_strict_and_preserves_user_data() {
        let empty = fixture();
        rewind_empty_delegation_to_v132(&empty);
        let ordinal: i64 = empty
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .expect("ordinal");
        assert_eq!(ordinal, 132);
        for mutation in [
            "INSERT INTO delegation_clients(id,name,secret_hash,redirect) VALUES('keep','keep','hash','https://keep')",
            "INSERT INTO delegation_codes VALUES('keep','client',1,1,'subject','source','challenge','redirect',9999999999,'')",
            "INSERT INTO delegation_grants VALUES('keep','code','client',1,1,'subject','source',9999999999)",
            "DELETE FROM delegation_schema",
            "DROP INDEX delegation_codes_expiry",
            "CREATE INDEX alien ON delegation_clients(name)",
        ] {
            let c = fixture();
            if mutation.starts_with("INSERT INTO delegation_codes")||mutation.starts_with("INSERT INTO delegation_grants") {
                c.execute_batch("INSERT INTO users(id) VALUES(1);INSERT INTO delegation_clients(id,name,secret_hash,redirect) VALUES('client','Curator','hash','https://curator.example/api/v1/auth/cinema/callback');").expect("valid populated fixture parents");
            }
            c.execute_batch(mutation).expect("refusal fixture");
            let before = snapshot(&c);
            let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                within_fixture_savepoint(&c, || rewind_empty_delegation_to_v132(&c))
            }));
            assert!(refused.is_err());
            let after = snapshot(&c);
            assert_eq!(before, after, "refusal must not mutate fixture");
        }
    }
}
