//! SQL predicates that compare the live catalog with a known object set.
//!
//! An authority guard runs inside the write it protects, so every voter
//! evaluates it on every apply. `sqlite_master` has no index: one `EXISTS`
//! per object reads the whole catalog once per object, and the cost grows with
//! objects times catalog size. These predicates state the same requirement,
//! "each expected object exists with exactly this text", as one set
//! difference that reads the catalog once.
//!
//! Nothing here limits what else the catalog may hold. A guard that refuses
//! unexpected objects says so with its own count or `NOT EXISTS`.

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Every `(name, sql)` is in the catalog, whatever its type.
pub(crate) fn named_objects(objects: &[(String, String)]) -> String {
    holds(
        "name,sql",
        objects.iter().map(|(name, sql)| (name, vec![name, sql])),
    )
}

/// Every `(type, name, sql)` is in the catalog.
pub(crate) fn typed_objects(objects: &[(String, String, String)]) -> String {
    holds(
        "type,name,sql",
        objects
            .iter()
            .map(|(kind, name, sql)| (name, vec![kind, name, sql])),
    )
}

fn holds<'a>(
    columns: &str,
    objects: impl Iterator<Item = (&'a String, Vec<&'a String>)>,
) -> String {
    let (names, rows): (Vec<_>, Vec<_>) = objects
        .map(|(name, row)| {
            let row = row.into_iter().map(|value| quote(value));
            (
                quote(name),
                format!("({})", row.collect::<Vec<_>>().join(",")),
            )
        })
        .unzip();
    if rows.is_empty() {
        // Nothing is required, and `VALUES` cannot be empty.
        return "1".into();
    }
    format!(
        "NOT EXISTS(SELECT * FROM (VALUES {}) EXCEPT SELECT {columns} FROM sqlite_master WHERE name IN({}))",
        rows.join(","),
        names.join(",")
    )
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;

    const OBJECTS: [(&str, &str, &str); 3] = [
        (
            "table",
            "a",
            "CREATE TABLE a (v TEXT CHECK(v IN('x','it''s')))",
        ),
        ("index", "a_v", "CREATE INDEX a_v ON a(v)"),
        (
            "trigger",
            "a_insert",
            "CREATE TRIGGER a_insert BEFORE INSERT ON a BEGIN SELECT 1; END",
        ),
    ];

    fn typed() -> Vec<(String, String, String)> {
        OBJECTS
            .iter()
            .map(|(kind, name, sql)| ((*kind).into(), (*name).into(), (*sql).into()))
            .collect()
    }

    fn named() -> Vec<(String, String)> {
        typed()
            .into_iter()
            .map(|(_, name, sql)| (name, sql))
            .collect()
    }

    fn installed() -> Connection {
        let conn = Connection::open_in_memory().expect("memory database");
        for (_, _, sql) in OBJECTS {
            conn.execute(sql, []).expect("install object");
        }
        conn
    }

    fn holds_on(conn: &Connection, predicate: &str) -> bool {
        conn.query_row(&format!("SELECT {predicate}"), [], |row| row.get(0))
            .expect("evaluate guard")
    }

    #[test]
    fn exact_objects_hold_beside_unrelated_ones() {
        let conn = installed();
        conn.execute("CREATE TABLE unrelated (v)", [])
            .expect("unrelated object");
        assert!(holds_on(&conn, &typed_objects(&typed())));
        assert!(holds_on(&conn, &named_objects(&named())));
        assert!(holds_on(&conn, &typed_objects(&[])));
        assert!(holds_on(&conn, &named_objects(&[])));
    }

    #[test]
    fn each_missing_or_changed_object_is_refused() {
        for index in 0..OBJECTS.len() {
            let conn = installed();
            let mut changed = typed();
            changed[index].2.push(' ');
            assert!(!holds_on(&conn, &typed_objects(&changed)));
            let mut changed = named();
            changed[index].1.push(' ');
            assert!(!holds_on(&conn, &named_objects(&changed)));

            // Dropping the table also drops what hangs off it.
            let (kind, name, _) = OBJECTS[index];
            conn.execute(&format!("DROP {kind} {name}"), [])
                .expect("drop object");
            assert!(!holds_on(&conn, &typed_objects(&typed())));
            assert!(!holds_on(&conn, &named_objects(&named())));
        }
    }

    #[test]
    fn a_typed_guard_also_compares_the_type() {
        let conn = installed();
        let mut objects = typed();
        objects[1].0 = "trigger".into();
        assert!(!holds_on(&conn, &typed_objects(&objects)));
        assert!(holds_on(&conn, &named_objects(&named())));
    }

    #[test]
    fn the_catalog_is_read_once_for_any_number_of_objects() {
        let conn = installed();
        for guard in [typed_objects(&typed()), named_objects(&named())] {
            assert_eq!(catalog_scans(&conn, &guard), 1, "{guard}");
        }
    }

    fn catalog_scans(conn: &Connection, predicate: &str) -> usize {
        let mut plan = conn
            .prepare(&format!("EXPLAIN QUERY PLAN SELECT {predicate}"))
            .expect("plan guard");
        let details = plan
            .query_map([], |row| row.get::<_, String>(3))
            .expect("read plan")
            .collect::<Result<Vec<_>, _>>()
            .expect("plan rows");
        details
            .iter()
            .filter(|detail| detail.contains("SCAN sqlite_master"))
            .count()
    }
}
